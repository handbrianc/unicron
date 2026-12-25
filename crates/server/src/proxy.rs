//! The OpenCode reverse proxy: the dashboard's router fallback.
//!
//! Every request the dashboard does not claim for itself (its pages, its
//! `/api/…` routes, its static assets) is forwarded to the OpenCode server
//! with method, path, query, and end-to-end headers preserved, and the
//! upstream response streams back — OpenCode's SSE event feed therefore
//! works through the proxy. WebSocket upgrades are tunnelled end-to-end (the
//! upstream handshake completes before the browser's), which carries
//! OpenCode's terminal (pty) traffic. The dashboard authenticates proxied
//! requests with the OpenCode credentials it holds (a server it spawned, or
//! `OPENCODE_PASSWORD` for a reused one), so board deep links work from any
//! browser without the browser knowing the password.
//!
//! Why a root-level fallback rather than a subpath mount: OpenCode's web UI
//! emits absolute origin-root URLs (`/_assets/*`, `/api/*`, `/session/*`)
//! and `opencode serve` has no base-path flag (checked against v2.4.6), so a
//! prefix-stripping mount breaks the UI. The dashboard's own routes shadow
//! only paths OpenCode does not use.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::extract::FromRequestParts;
use axum::extract::ws::{
    CloseFrame as AxumCloseFrame, Message as AxumMessage, WebSocket, WebSocketUpgrade,
};
use axum::http::{HeaderMap, HeaderValue, Request, Response, StatusCode, header};
use axum::response::IntoResponse;
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame as TsCloseFrame, Message as TsMessage};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tower::Service;

use crate::state::AppServices;

/// How long a proxied request may take to connect. No total timeout: SSE
/// event feeds live as long as the page showing them.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Bound the time spent completing both WebSocket close handshakes.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// The largest request body the proxy buffers before forwarding. Browser
/// generated proxied requests are small JSON/forms; a cap bounds memory.
const MAX_PROXY_BODY: usize = 8 * 1024 * 1024;

/// Hop-by-hop headers: meaningful only on one HTTP connection, so they are
/// never forwarded in either direction.
fn hop_by_hop() -> &'static [header::HeaderName] {
    static HOP_BY_HOP: std::sync::LazyLock<Vec<header::HeaderName>> =
        std::sync::LazyLock::new(|| {
            vec![
                header::CONNECTION,
                header::HeaderName::from_static("keep-alive"),
                header::PROXY_AUTHENTICATE,
                header::PROXY_AUTHORIZATION,
                header::TE,
                header::TRAILER,
                header::TRANSFER_ENCODING,
                header::UPGRADE,
                header::HeaderName::from_static("proxy-connection"),
            ]
        });
    &HOP_BY_HOP
}

fn remove_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<header::HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .flat_map(|value| value.as_bytes().split(|byte| *byte == b','))
        .filter_map(|name| {
            let name = name.trim_ascii();
            header::HeaderName::from_bytes(name).ok()
        })
        .collect();
    for name in named.iter().chain(hop_by_hop()) {
        headers.remove(name);
    }
}

fn header_contains_token(headers: &HeaderMap, name: &str, token: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(token))
}

fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    header_contains_token(headers, "connection", "upgrade")
        && header_contains_token(headers, "upgrade", "websocket")
}

/// Converts the upstream's HTTP base URL to the matching WebSocket scheme.
fn websocket_base(base: &str) -> String {
    if base
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        format!("wss://{}", &base[8..])
    } else if base
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        format!("ws://{}", &base[7..])
    } else {
        base.to_string()
    }
}

/// The configured upstream origin (`scheme://authority`) derived from the
/// OpenCode base URL, used to rewrite same-origin browser `Origin` headers on
/// proxied HTTP requests and WebSocket upgrades.
fn upstream_origin(base: &str) -> Option<String> {
    let base = reqwest::Url::parse(base).ok()?;
    Some(base.origin().ascii_serialization())
}

/// True when a browser `Origin` is same-origin with the request's `Host`
/// authority. Both are normalized through the Origin's scheme so default
/// ports compare equal and host casing is ignored. Shared with the host
/// terminal endpoint's same-origin WebSocket gate.
pub(crate) fn origin_matches_host(origin: &str, host: &str) -> bool {
    let Ok(origin_url) = reqwest::Url::parse(origin) else {
        return false;
    };
    let Ok(host_url) = reqwest::Url::parse(&format!("{}://{host}", origin_url.scheme())) else {
        return false;
    };
    origin_url.host_str() == host_url.host_str()
        && origin_url.port_or_known_default() == host_url.port_or_known_default()
}

/// Rewrites a browser `Origin` that is same-origin with the dashboard request
/// (`host` is the stripped `Host` header) to the configured OpenCode upstream
/// origin. OpenCode validates `Origin` against its own origin on sensitive
/// endpoints and WebSocket handshakes; a dashboard-reached browser has the
/// dashboard's Host/Origin pair, which differs from the upstream authority.
/// Cross-origin Origins stay untouched for the upstream to reject.
fn translate_same_origin_origin(headers: &mut HeaderMap, host: Option<&HeaderValue>, base: &str) {
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
    else {
        return;
    };
    let Some(host) = host.and_then(|value| value.to_str().ok()) else {
        return;
    };
    if !origin_matches_host(&origin, host) {
        return;
    }
    let Some(upstream) = upstream_origin(base) else {
        return;
    };
    if let Ok(value) = HeaderValue::from_str(&upstream) {
        headers.insert(header::ORIGIN, value);
    }
}

/// The OpenCode reverse proxy as a tower service — the router's fallback
/// behind the static-file service.
#[derive(Clone)]
pub struct OpenCodeProxy {
    /// The app services; only the OpenCode client (base URL + credentials)
    /// is read.
    services: AppServices,
    /// The upstream-facing HTTP client (connect timeout only — see
    /// [`CONNECT_TIMEOUT`]).
    http: reqwest::Client,
    /// The OpenCode base URL, without a trailing slash.
    base: String,
}

impl OpenCodeProxy {
    pub fn new(services: AppServices) -> Self {
        let base = services.client.base_url().trim_end_matches('/').to_string();
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("the proxy's HTTP client builds (rustls is always available)");
        Self {
            services,
            http,
            base,
        }
    }

    async fn proxy(self, request: Request<Body>) -> Response<Body> {
        // The dashboard itself serves no WebSocket routes, so an upgrade
        // request reaching the fallback is always a proxied one. Tunnel
        // WebSocket upgrades; refuse any other upgrade explicitly instead of
        // forwarding a handshake the proxy cannot carry.
        if request.headers().contains_key(header::UPGRADE) {
            if is_websocket_upgrade(request.headers()) {
                return self.proxy_websocket(request).await;
            }
            return non_websocket_upgrade_refused();
        }

        // The `/opencode` UI mount is the one prefix the proxy strips: the
        // OpenCode web UI emits asset URLs relative to its page, so the
        // board's deep link mounts it under a trailing-slash path and the
        // proxy removes that mount prefix before forwarding. All other
        // unclaimed paths are preserved exactly (root-level fallback).
        let upstream_path = strip_opencode_mount(request.uri().path());
        let url = match request.uri().query() {
            Some(query) => format!("{}{}?{}", self.base, upstream_path, query),
            None => format!("{}{}", self.base, upstream_path),
        };

        let mut headers = request.headers().clone();
        remove_hop_by_hop(&mut headers);
        // The upstream authority is reqwest's to set; the browser's Host is
        // forwarded as the standard proxy hint instead.
        let forwarded_host = headers.remove(header::HOST);
        headers.remove(header::CONTENT_LENGTH);
        translate_same_origin_origin(&mut headers, forwarded_host.as_ref(), &self.base);
        if let Some(host) = forwarded_host {
            headers.insert(header::HeaderName::from_static("x-forwarded-host"), host);
        }
        // The browser's own credentials win; otherwise authenticate with the
        // credentials the dashboard holds (spec: the proxy authenticates
        // with the OpenCode server).
        let inject_auth = !headers.contains_key(header::AUTHORIZATION);
        let method = request.method().clone();
        let body = match axum::body::to_bytes(request.into_body(), MAX_PROXY_BODY).await {
            Ok(body) => body,
            Err(_) => return payload_too_large(),
        };

        let mut builder = self.http.request(method, &url).headers(headers);
        if inject_auth && let Some((user, password)) = self.services.client.credentials() {
            builder = builder.basic_auth(user, Some(password));
        }

        let upstream = match builder.body(body).send().await {
            Ok(upstream) => upstream,
            Err(error) => return bad_gateway(&self.base, &error),
        };

        let mut response_headers = upstream.headers().clone();
        remove_hop_by_hop(&mut response_headers);
        let mut builder = Response::builder().status(upstream.status());
        for (name, value) in &response_headers {
            builder = builder.header(name, value);
        }
        // Streamed, not buffered: an SSE feed must reach the browser while
        // the upstream is still producing it (spec: event feed streams
        // through the proxy).
        match builder.body(Body::from_stream(upstream.bytes_stream())) {
            Ok(response) => response,
            Err(_) => bad_gateway(&self.base, "the upstream response could not be forwarded"),
        }
    }

    async fn proxy_websocket(self, request: Request<Body>) -> Response<Body> {
        let (mut parts, _body) = request.into_parts();
        let mut upgrade = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(upgrade) => upgrade,
            Err(rejection) => return rejection.into_response(),
        };
        let upstream_path = strip_opencode_mount(parts.uri.path());
        let base = websocket_base(&self.base);
        let url = match parts.uri.query() {
            Some(query) => format!("{}{}?{}", base, upstream_path, query),
            None => format!("{}{}", base, upstream_path),
        };
        let mut upstream_request = match url.as_str().into_client_request() {
            Ok(request) => request,
            Err(error) => return bad_gateway(&self.base, error),
        };

        let mut headers = parts.headers.clone();
        let requested_protocols: Vec<HeaderValue> = headers
            .get_all(header::SEC_WEBSOCKET_PROTOCOL)
            .iter()
            .cloned()
            .collect();

        remove_hop_by_hop(&mut headers);
        // The upstream authority is tungstenite's to set; the browser's Host
        // is forwarded as the standard proxy hint instead.
        let forwarded_host = headers.remove(header::HOST);
        headers.remove(header::CONTENT_LENGTH);
        translate_same_origin_origin(&mut headers, forwarded_host.as_ref(), &self.base);
        // Tungstenite generates its own handshake headers; strip the
        // browser's copies so they are never replayed on the upstream leg.
        for name in [
            header::SEC_WEBSOCKET_KEY,
            header::SEC_WEBSOCKET_VERSION,
            header::SEC_WEBSOCKET_EXTENSIONS,
            header::SEC_WEBSOCKET_ACCEPT,
            header::SEC_WEBSOCKET_PROTOCOL,
        ] {
            headers.remove(name);
        }
        if let Some(host) = forwarded_host {
            headers.insert(header::HeaderName::from_static("x-forwarded-host"), host);
        }
        // The browser's own credentials win; otherwise authenticate with the
        // credentials the dashboard holds.
        if !headers.contains_key(header::AUTHORIZATION)
            && let Some((user, password)) = self.services.client.credentials()
        {
            let encoded =
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
            if let Ok(value) = HeaderValue::from_str(&format!("Basic {encoded}")) {
                headers.insert(header::AUTHORIZATION, value);
            }
        }

        let upstream_headers = upstream_request.headers_mut();
        for (name, value) in &headers {
            upstream_headers.append(name.clone(), value.clone());
        }
        for protocol in &requested_protocols {
            upstream_headers.append(header::SEC_WEBSOCKET_PROTOCOL, protocol.clone());
        }

        let upstream = match tokio::time::timeout(
            CONNECT_TIMEOUT,
            tokio_tungstenite::connect_async(upstream_request),
        )
        .await
        {
            Ok(Ok(upstream)) => upstream,
            Ok(Err(error)) => return bad_gateway(&self.base, error),
            Err(_) => {
                return bad_gateway(
                    &self.base,
                    format!("WebSocket handshake timed out after {CONNECT_TIMEOUT:?}"),
                );
            }
        };
        let (upstream_socket, upstream_response) = upstream;

        if let Some(protocol) = upstream_response
            .headers()
            .get(header::SEC_WEBSOCKET_PROTOCOL)
        {
            upgrade.set_selected_protocol(protocol.clone());
        }

        upgrade.on_upgrade(move |client_socket| async move {
            relay(client_socket, upstream_socket).await;
        })
    }
}

async fn relay(
    client: WebSocket,
    upstream: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
) {
    enum Closing {
        Client(Option<AxumCloseFrame>),
        Upstream(Option<TsCloseFrame>),
        Disconnected,
    }

    let (mut client_tx, mut client_rx) = client.split();
    let (mut upstream_tx, mut upstream_rx) = upstream.split();

    let closing = tokio::select! {
        result = async {
            while let Some(Ok(message)) = client_rx.next().await {
                let forward = match message {
                    AxumMessage::Text(text) => Some(TsMessage::Text(text.to_string().into())),
                    AxumMessage::Binary(bytes) => Some(TsMessage::Binary(bytes)),
                    AxumMessage::Close(frame) => return Closing::Client(frame),
                    AxumMessage::Ping(_) | AxumMessage::Pong(_) => None,
                };
                if let Some(forward) = forward
                    && upstream_tx.send(forward).await.is_err()
                {
                    break;
                }
            }
            Closing::Disconnected
        } => result,
        result = async {
            while let Some(Ok(message)) = upstream_rx.next().await {
                let forward = match message {
                    TsMessage::Text(text) => Some(AxumMessage::Text(text.to_string().into())),
                    TsMessage::Binary(bytes) => Some(AxumMessage::Binary(bytes)),
                    TsMessage::Close(frame) => return Closing::Upstream(frame),
                    TsMessage::Ping(_) | TsMessage::Pong(_) | TsMessage::Frame(_) => None,
                };
                if let Some(forward) = forward
                    && client_tx.send(forward).await.is_err()
                {
                    break;
                }
            }
            Closing::Disconnected
        } => result,
    };

    let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
        match closing {
            Closing::Client(frame) => {
                let frame = frame.map(|frame| TsCloseFrame {
                    code: CloseCode::from(frame.code),
                    reason: frame.reason.to_string().into(),
                });
                tokio::join!(
                    async {
                        let _ = client_tx.flush().await;
                        while let Some(Ok(_)) = client_rx.next().await {}
                    },
                    async {
                        if upstream_tx.send(TsMessage::Close(frame)).await.is_ok() {
                            while let Some(Ok(_)) = upstream_rx.next().await {}
                        }
                    },
                );
            }
            Closing::Upstream(frame) => {
                let frame = frame.map(|frame| AxumCloseFrame {
                    code: u16::from(frame.code),
                    reason: frame.reason.to_string().into(),
                });
                tokio::join!(
                    async {
                        let _ = upstream_tx.flush().await;
                        while let Some(Ok(_)) = upstream_rx.next().await {}
                    },
                    async {
                        if client_tx.send(AxumMessage::Close(frame)).await.is_ok() {
                            while let Some(Ok(_)) = client_rx.next().await {}
                        }
                    },
                );
            }
            Closing::Disconnected => {}
        }
    })
    .await;
}

impl Service<Request<Body>> for OpenCodeProxy {
    type Response = Response<Body>;
    type Error = std::convert::Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request<Body>) -> Self::Future {
        let this = self.clone();
        Box::pin(async move { Ok(this.proxy(request).await) })
    }
}

/// Strips the same-origin OpenCode UI mount prefix (`/opencode` or
/// `/opencode/...`) from a request path, leaving every other path unchanged.
fn strip_opencode_mount(path: &str) -> String {
    if path == crate::OPENCODE_MOUNT {
        return "/".to_string();
    }
    match path
        .strip_prefix(crate::OPENCODE_MOUNT)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        Some(rest) => format!("/{rest}"),
        None => path.to_string(),
    }
}

fn non_websocket_upgrade_refused() -> Response<Body> {
    (
        StatusCode::NOT_IMPLEMENTED,
        "opencode proxy: only WebSocket upgrades are supported — this upgrade \
         cannot be tunneled through the dashboard",
    )
        .into_response()
}

fn payload_too_large() -> Response<Body> {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        format!("opencode proxy: request body exceeds the {MAX_PROXY_BODY}-byte cap"),
    )
        .into_response()
}

fn bad_gateway(base: &str, detail: impl std::fmt::Display) -> Response<Body> {
    tracing::warn!(base, %detail, "opencode proxy: upstream unreachable");
    (
        StatusCode::BAD_GATEWAY,
        format!("opencode proxy: the OpenCode server at {base} is unreachable: {detail}"),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::{origin_matches_host, upstream_origin};

    #[test]
    fn upstream_origin_is_scheme_and_authority() {
        assert_eq!(
            upstream_origin("http://0.0.0.0:4096/ignored/path").as_deref(),
            Some("http://0.0.0.0:4096")
        );
        assert_eq!(
            upstream_origin("https://opencode.example.com:8443").as_deref(),
            Some("https://opencode.example.com:8443")
        );
        assert_eq!(upstream_origin("not a url"), None);
    }

    #[test]
    fn same_origin_authority_matches_host_with_default_port_normalization() {
        assert!(origin_matches_host(
            "http://192.168.0.26:8080",
            "192.168.0.26:8080"
        ));
        assert!(origin_matches_host("http://example.com", "example.com:80"));
        assert!(origin_matches_host("https://EXAMPLE.com", "example.com"));
        assert!(origin_matches_host("http://[::1]:8080", "[::1]:8080"));
        assert!(!origin_matches_host(
            "http://evil.example",
            "192.168.0.26:8080"
        ));
        assert!(!origin_matches_host(
            "http://192.168.0.26:8081",
            "192.168.0.26:8080"
        ));
        assert!(!origin_matches_host("null", "192.168.0.26:8080"));
    }
}
