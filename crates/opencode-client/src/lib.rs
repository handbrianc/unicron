//! Typed client for the OpenCode server HTTP API: session creation, prompts,
//! agent and model switching, transcripts, active sessions, and the event
//! stream.
//!
//! See `openspec/changes/establish-factory-baseline/design.md` (D5)
//! and `openspec/changes/establish-factory-baseline/specs/session-linkage/`.
//!
//! # Endpoint surface (verified against the live server's `/openapi.json`)
//!
//! | Method | Path | Client method |
//! |---|---|---|
//! | POST | `/api/session` | [`OpenCodeClient::create_session`] |
//! | GET | `/api/session` | [`OpenCodeClient::list_sessions`] |
//! | GET | `/api/session/active` | [`OpenCodeClient::list_active_sessions`] |
//! | GET | `/api/session/{id}` | [`OpenCodeClient::get_session`] |
//! | PATCH | `/api/session/{id}` | [`OpenCodeClient::update_session_permissions`] |
//! | DELETE | `/api/session/{id}` | [`OpenCodeClient::delete_session`] |
//! | POST | `/api/session/{id}/prompt` | [`OpenCodeClient::prompt`] |
//! | POST | `/api/session/{id}/command` | [`OpenCodeClient::run_command`] |
//! | POST | `/api/session/{id}/agent` | [`OpenCodeClient::switch_agent`] |
//! | POST | `/api/session/{id}/model` | [`OpenCodeClient::switch_model`] |
//! | GET | `/api/session/{id}/message` | [`OpenCodeClient::list_messages`] |
//! | GET | `/api/session/{id}/message/{mid}` | [`OpenCodeClient::get_message`] |
//! | GET | `/api/event` | [`OpenCodeClient::subscribe`] |
//!
//! The default base URL is `http://localhost:4096` (overridable via
//! [`OpenCodeClient::new`] or the `OPENCODE_BASE_URL` environment variable).
//! No authentication is applied unless [`OpenCodeClient::with_basic_auth`] is
//! used (OpenCode servers started with a password accept HTTP basic auth).

use std::pin::Pin;
use std::time::Duration;

use eventsource_stream::Eventsource;
use futures_util::{Stream, StreamExt};
use reqwest::Method;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use types::session::{SwitchModelRequest, UpdateSessionPermissionsRequest};

pub mod error;
pub mod types;

pub use error::ClientError;
pub use types::*;

/// Default OpenCode server base URL.
pub const DEFAULT_BASE_URL: &str = "http://localhost:4096";

/// Environment variable overriding the base URL in [`OpenCodeClient::from_env`].
pub const BASE_URL_ENV: &str = "OPENCODE_BASE_URL";

/// Stream of typed OpenCode events.
///
/// Long-lived: yields items until the server closes the connection or the
/// consumer drops the stream (which closes the HTTP connection — clean
/// shutdown). Heartbeat comment frames produce no items.
pub type EventStream = Pin<Box<dyn Stream<Item = Result<Event, ClientError>> + Send>>;

/// Typed HTTP client for the OpenCode server.
#[derive(Debug, Clone)]
pub struct OpenCodeClient {
    base_url: String,
    auth: Option<BasicAuth>,
    http: reqwest::Client,
}

#[derive(Debug, Clone)]
struct BasicAuth {
    username: String,
    password: String,
}

/// Envelope used by most OpenCode responses: `{ "data": … }`.
#[derive(Debug, Deserialize)]
struct DataEnvelope<T> {
    data: T,
}

impl OpenCodeClient {
    /// Create a client for `base_url` (e.g. `http://localhost:4096`).
    pub fn new(base_url: &str) -> Result<Self, ClientError> {
        let parsed = reqwest::Url::parse(base_url)
            .map_err(|_| ClientError::InvalidBaseUrl(base_url.into()))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(ClientError::InvalidBaseUrl(base_url.into()));
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(ClientError::Transport)?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            auth: None,
            http,
        })
    }

    /// Create a client from the environment: `OPENCODE_BASE_URL` if set,
    /// otherwise [`DEFAULT_BASE_URL`]. An empty value means unset — the same
    /// rule every config layer applies, so `OPENCODE_BASE_URL=""` falls
    /// through to the default instead of failing URL parsing.
    pub fn from_env() -> Result<Self, ClientError> {
        let base_url = std::env::var(BASE_URL_ENV)
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        Self::new(&base_url)
    }

    /// Send HTTP basic auth with every request (for servers started with a
    /// password). Default is no authentication.
    pub fn with_basic_auth(
        mut self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.auth = Some(BasicAuth {
            username: username.into(),
            password: password.into(),
        });
        self
    }

    /// The base URL this client talks to.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The basic-auth credentials this client sends, if any. The OpenCode
    /// reverse proxy reuses them so browser-facing URLs authenticate the
    /// same way the API calls do (spec: the proxy authenticates with the
    /// OpenCode server).
    pub fn credentials(&self) -> Option<(String, String)> {
        self.auth
            .as_ref()
            .map(|auth| (auth.username.clone(), auth.password.clone()))
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let mut builder = self
            .http
            .request(method, format!("{}{}", self.base_url, path));
        if let Some(auth) = &self.auth {
            builder = builder.basic_auth(&auth.username, Some(&auth.password));
        }
        builder
    }

    /// Sends the request and maps non-success statuses to
    /// [`ClientError::Status`] with the response body attached — the shared
    /// error path under the three decoders. The success body is returned as
    /// text for the caller to decode.
    async fn send(&self, builder: reqwest::RequestBuilder) -> Result<String, ClientError> {
        let response = builder.send().await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(ClientError::Status {
                status: status.as_u16(),
                body,
            });
        }
        Ok(response.text().await?)
    }

    async fn send_json<T: DeserializeOwned>(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<T, ClientError> {
        let body = self.send(builder).await?;
        let envelope: DataEnvelope<T> =
            serde_json::from_str(&body).map_err(|source| ClientError::Decode {
                source,
                body: error::truncate_body(&body),
            })?;
        Ok(envelope.data)
    }

    /// Decode the whole body as `T` (for endpoints whose response is the
    /// paginated envelope itself: `GET /api/session`, `GET …/message`).
    async fn send_raw<T: DeserializeOwned>(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<T, ClientError> {
        let body = self.send(builder).await?;
        serde_json::from_str(&body).map_err(|source| ClientError::Decode {
            source,
            body: error::truncate_body(&body),
        })
    }

    async fn send_empty(&self, builder: reqwest::RequestBuilder) -> Result<(), ClientError> {
        self.send(builder).await.map(|_| ())
    }

    /// Create a session (`POST /api/session`).
    ///
    /// Retries are safe: passing the same `id` returns the existing session.
    pub async fn create_session(
        &self,
        request: &CreateSessionRequest,
    ) -> Result<SessionInfo, ClientError> {
        self.send_json(self.request(Method::POST, "/api/session").json(request))
            .await
    }

    /// List sessions (`GET /api/session`), newest-first by default.
    pub async fn list_sessions(
        &self,
        query: &SessionListQuery,
    ) -> Result<SessionsResponse, ClientError> {
        self.send_raw(self.request(Method::GET, "/api/session").query(query))
            .await
    }

    /// List currently active (running) sessions (`GET /api/session/active`),
    /// keyed by session ID.
    pub async fn list_active_sessions(&self) -> Result<ActiveSessions, ClientError> {
        self.send_json(self.request(Method::GET, "/api/session/active"))
            .await
    }

    /// Fetch one session (`GET /api/session/{id}`).
    pub async fn get_session(&self, session_id: &str) -> Result<SessionInfo, ClientError> {
        self.send_json(self.request(Method::GET, &format!("/api/session/{session_id}")))
            .await
    }

    /// Replace the session's permission rules (`PATCH /api/session/{id}`).
    pub async fn update_session_permissions(
        &self,
        session_id: &str,
        permissions: Vec<PermissionRule>,
    ) -> Result<(), ClientError> {
        self.send_empty(
            self.request(Method::PATCH, &format!("/api/session/{session_id}"))
                .json(&UpdateSessionPermissionsRequest { permissions }),
        )
        .await
    }

    /// Delete a session (`DELETE /api/session/{id}`).
    pub async fn delete_session(&self, session_id: &str) -> Result<(), ClientError> {
        self.send_empty(self.request(Method::DELETE, &format!("/api/session/{session_id}")))
            .await
    }

    /// Send a prompt to a session (`POST /api/session/{id}/prompt`).
    ///
    /// Returns the recorded user message; generation progress arrives on the
    /// [`OpenCodeClient::subscribe`] event stream.
    pub async fn prompt(
        &self,
        session_id: &str,
        request: &PromptRequest,
    ) -> Result<InboxUser, ClientError> {
        self.send_json(
            self.request(Method::POST, &format!("/api/session/{session_id}/prompt"))
                .json(request),
        )
        .await
    }

    /// Run a named OpenCode command in a session
    /// (`POST /api/session/{id}/command`). The server answers 204 with no
    /// body; run progress arrives on the session detail and event stream.
    pub async fn run_command(
        &self,
        session_id: &str,
        request: &RunCommandRequest,
    ) -> Result<(), ClientError> {
        self.send_empty(
            self.request(Method::POST, &format!("/api/session/{session_id}/command"))
                .json(request),
        )
        .await
    }

    /// Switch the agent (role) driving a session
    /// (`POST /api/session/{id}/agent`).
    pub async fn switch_agent(&self, session_id: &str, agent: &str) -> Result<(), ClientError> {
        self.send_empty(
            self.request(Method::POST, &format!("/api/session/{session_id}/agent"))
                .json(&SwitchAgentRequest {
                    agent: agent.to_string(),
                }),
        )
        .await
    }

    /// Switch the model used by the session's next model call
    /// (`POST /api/session/{id}/model`). The server answers 204 with no body;
    /// an optional variant travels inside [`ModelRef`].
    pub async fn switch_model(
        &self,
        session_id: &str,
        model: &ModelRef,
    ) -> Result<(), ClientError> {
        self.send_empty(
            self.request(Method::POST, &format!("/api/session/{session_id}/model"))
                .json(&SwitchModelRequest {
                    model: model.clone(),
                }),
        )
        .await
    }

    /// Fetch a page of the session transcript
    /// (`GET /api/session/{id}/message`).
    pub async fn list_messages(
        &self,
        session_id: &str,
        query: &MessageListQuery,
    ) -> Result<MessagesResponse, ClientError> {
        self.send_raw(
            self.request(Method::GET, &format!("/api/session/{session_id}/message"))
                .query(query),
        )
        .await
    }

    /// Fetch a single transcript message
    /// (`GET /api/session/{id}/message/{message_id}`).
    pub async fn get_message(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<SessionMessage, ClientError> {
        self.send_json(self.request(
            Method::GET,
            &format!("/api/session/{session_id}/message/{message_id}"),
        ))
        .await
    }

    /// Read captured shell output (`GET /api/shell/{id}/output`), paging by
    /// absolute byte cursor. The endpoint is location-scoped: when
    /// `directory` is given it is sent percent-encoded in
    /// `x-opencode-directory`, matching what the OpenCode API client does.
    pub async fn get_shell_output(
        &self,
        shell_id: &str,
        cursor: u64,
        limit: u64,
        directory: Option<&str>,
    ) -> Result<ShellOutput, ClientError> {
        let mut builder = self
            .request(Method::GET, &format!("/api/shell/{shell_id}/output"))
            .query(&[("cursor", cursor.to_string()), ("limit", limit.to_string())]);
        if let Some(directory) = directory {
            builder = builder.header("x-opencode-directory", encode_uri_component(directory));
        }
        self.send_json(builder).await
    }

    /// Subscribe to the OpenCode event stream (`GET /api/event`, SSE).
    ///
    /// The returned stream yields typed events; event kinds the client does
    /// not know are passed through as [`Event::Unknown`]. Malformed frames
    /// yield an [`ClientError::Decode`]/[`ClientError::Stream`] item without
    /// ending the stream; transport failures surface as
    /// [`ClientError::Transport`] and typically end it. Dropping the stream
    /// closes the connection.
    pub async fn subscribe(&self) -> Result<EventStream, ClientError> {
        let response = self.request(Method::GET, "/api/event").send().await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(ClientError::Status {
                status: status.as_u16(),
                body,
            });
        }
        let stream = response
            .bytes_stream()
            .eventsource()
            .map(|frame| match frame {
                Ok(frame) => Event::decode(&frame.data),
                Err(err) => Err(ClientError::from(err)),
            });
        Ok(Box::pin(stream))
    }
}

/// Percent-encode a header value the way JavaScript's `encodeURIComponent`
/// does: only unreserved characters survive; everything else becomes `%XX`.
fn encode_uri_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            _ => {
                encoded.push('%');
                encoded.push_str(&format!("{byte:02X}"));
            }
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_env_reads_override_or_defaults() {
        // Env vars are process-global; keep this single-threaded within the test.
        unsafe { std::env::remove_var(BASE_URL_ENV) };
        let client = OpenCodeClient::from_env().unwrap();
        assert_eq!(client.base_url(), DEFAULT_BASE_URL);

        unsafe { std::env::set_var(BASE_URL_ENV, "http://127.0.0.1:1234") };
        let client = OpenCodeClient::from_env().unwrap();
        assert_eq!(client.base_url(), "http://127.0.0.1:1234");

        // An empty value means unset, matching the config layer: it falls
        // through to the default instead of failing URL parsing.
        unsafe { std::env::set_var(BASE_URL_ENV, "") };
        let client = OpenCodeClient::from_env().unwrap();
        assert_eq!(client.base_url(), DEFAULT_BASE_URL);
        unsafe { std::env::remove_var(BASE_URL_ENV) };
    }

    #[test]
    fn rejects_non_http_schemes() {
        assert!(OpenCodeClient::new("ftp://example.com").is_err());
        assert!(OpenCodeClient::new("not a url").is_err());
    }

    #[test]
    fn trailing_slash_is_trimmed() {
        let client = OpenCodeClient::new("http://127.0.0.1:4096/").unwrap();
        assert_eq!(client.base_url(), "http://127.0.0.1:4096");
    }
}
