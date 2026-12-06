//! Typed errors surfaced by [`crate::OpenCodeClient`].

use eventsource_stream::EventStreamError;

/// Maximum characters of a response body kept in a decode error for diagnosis.
const DECODE_BODY_SNIPPET_LEN: usize = 1024;

/// Errors returned by the OpenCode HTTP client.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The configured base URL is not a usable http(s) URL.
    #[error("invalid OpenCode base URL: {0}")]
    InvalidBaseUrl(String),

    /// Connection, timeout, or other transport-level failure.
    #[error("OpenCode transport error: {0}")]
    Transport(#[from] reqwest::Error),

    /// The server answered with a non-success status; the raw body is preserved.
    #[error("OpenCode server returned HTTP {status}: {body}")]
    Status { status: u16, body: String },

    /// A success response could not be decoded as the expected JSON shape.
    #[error("failed to decode OpenCode response: {source}; body: {body}")]
    Decode {
        source: serde_json::Error,
        body: String,
    },

    /// The `/api/event` SSE stream produced a malformed frame.
    #[error("OpenCode event stream error: {0}")]
    Stream(String),
}

impl ClientError {
    /// Convenience accessor for the HTTP status of a [`ClientError::Status`].
    pub fn status(&self) -> Option<u16> {
        match self {
            ClientError::Status { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl From<EventStreamError<reqwest::Error>> for ClientError {
    fn from(err: EventStreamError<reqwest::Error>) -> Self {
        match err {
            EventStreamError::Transport(transport) => ClientError::Transport(transport),
            other => ClientError::Stream(other.to_string()),
        }
    }
}

/// Truncate a body for error reporting so huge transcripts don't flood logs.
pub(crate) fn truncate_body(body: &str) -> String {
    if body.len() <= DECODE_BODY_SNIPPET_LEN {
        return body.to_string();
    }
    let mut snippet = body
        .chars()
        .take(DECODE_BODY_SNIPPET_LEN)
        .collect::<String>();
    snippet.push_str("…[truncated]");
    snippet
}
