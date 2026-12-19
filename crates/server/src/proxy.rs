//! The OpenCode reverse proxy: the dashboard's router fallback.
//!
//! Every request the dashboard does not claim for itself (its pages, its
//! `/api/…` routes, its static assets) is forwarded to the OpenCode server
//! with method, path, query, and end-to-end headers preserved, and the
//! upstream response streams back — OpenCode's SSE event feed therefore
//! works through the proxy. The dashboard authenticates proxied requests
//! with the OpenCode credentials it holds (a server it spawned, or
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
use axum::http::{HeaderMap, Request, Response, StatusCode, header};
use axum::response::IntoResponse;
use tower::Service;

use crate::state::AppServices;

/// How long a proxied request may take to connect. No total timeout: SSE
/// event feeds live as long as the page showing them.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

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
        // WebSocket upgrades cannot be tunneled: refuse explicitly instead
        // of forwarding an upgrade that would hang mid-handshake. The
        // dashboard itself serves no WebSocket routes, so an upgrade request
        // reaching the fallback is always a proxied one.
        if request.headers().contains_key(header::UPGRADE) {
            return websocket_refused();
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

fn websocket_refused() -> Response<Body> {
    (
        StatusCode::NOT_IMPLEMENTED,
        "opencode proxy: WebSocket tunneling is not supported — OpenCode's \
         interactive terminal (pty) does not work through the dashboard; use \
         the OpenCode server directly for terminal access",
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
