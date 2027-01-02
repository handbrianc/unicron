//! Integration tests for the OpenCode reverse proxy (spec: service-proxy).
//!
//! The suite builds the real router (same wiring as `serve`) against a stub
//! upstream bound on an ephemeral port: every request the dashboard does not
//! claim is forwarded to the stub, which records what it received. The
//! board's own routes must keep answering for themselves.

#![cfg(feature = "ssr")]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message as TsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;
use unicron_core::memory::{
    InMemoryEscalationStore, InMemoryFactoryStateStore, InMemorySessionGateway,
    InMemorySessionStore, InMemoryTicketRepository, InMemoryTranscriptStore,
};
use unicron_opencode_client::OpenCodeClient;

use futures_util::future::BoxFuture;
use unicron_server::bootstrap::{BootstrapError, BootstrapReport, ProjectBootstrapper};
use unicron_server::state::{AppServices, ProjectHandle, SessionRegistry};
use unicron_server::{events::InMemoryFanout, serve::build_router};

struct ReadyBootstrapper;

impl ProjectBootstrapper for ReadyBootstrapper {
    fn ensure<'a>(
        &'a self,
        _project: &'a std::path::Path,
    ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
        Box::pin(async { Ok(BootstrapReport::default()) })
    }
}

/// What the stub upstream saw: enough of the forwarded request to assert
/// method, path, query, credentials, and body round-trips.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Seen {
    method: String,
    path: String,
    query: String,
    authorization: Option<String>,
    content_type: Option<String>,
    origin: Option<String>,
    body: String,
}

type SeenLog = Arc<Mutex<Vec<Seen>>>;

fn seen_log() -> (SeenLog, impl Fn() -> Seen) {
    let log: SeenLog = Arc::new(Mutex::new(Vec::new()));
    let reader = {
        let log = log.clone();
        move || {
            log.lock()
                .unwrap()
                .last()
                .cloned()
                .expect("a request was forwarded")
        }
    };
    (log, reader)
}

/// The stub OpenCode upstream: a catch-all that records every request and
/// answers with what it saw, plus `/stream`, a two-chunk body whose second
/// chunk is delayed — the streaming assertion reads the first chunk before
/// the delay ends.
async fn spawn_upstream() -> (SocketAddr, SeenLog) {
    let (log, _) = seen_log();
    let stream_log = log.clone();
    let app = Router::new()
        .route(
            "/stream",
            axum::routing::get(move || {
                let log = stream_log.clone();
                async move {
                    log.lock().unwrap().push(Seen {
                        method: "GET".into(),
                        path: "/stream".into(),
                        query: String::new(),
                        authorization: None,
                        content_type: None,
                        origin: None,
                        body: String::new(),
                    });
                    stream_two_chunks()
                }
            }),
        )
        .route(
            "/redirect",
            axum::routing::get(|| async {
                Response::builder()
                    .status(StatusCode::FOUND)
                    .header("location", "/redirect-target")
                    .header("set-cookie", "first=1")
                    .header("set-cookie", "second=2")
                    .body(Body::empty())
                    .unwrap()
            }),
        )
        .route(
            "/headers",
            axum::routing::get(|headers: HeaderMap| async move {
                Response::builder()
                    .header("connection", "X-Response-One, x-response-two")
                    .header("connection", "X-Response-Three")
                    .header("x-response-one", "private")
                    .header("x-response-two", "private")
                    .header("x-response-three", "private")
                    .header("x-response-end-to-end", "preserved")
                    .body(Body::from(format!(
                        "{} {} {} {}",
                        headers.contains_key("x-request-one"),
                        headers.contains_key("x-request-two"),
                        headers.contains_key("x-request-three"),
                        headers.contains_key("x-request-end-to-end")
                    )))
                    .unwrap()
            }),
        )
        .route("/pty/echo", axum::routing::get(pty_echo))
        .fallback(record)
        .with_state(log.clone())
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, log)
}

/// The stub terminal endpoint: records the upgrade request before completing
/// the handshake, greets with an upstream-initiated message, then echoes
/// received text and binary messages.
async fn pty_echo(
    ws: WebSocketUpgrade,
    uri: Uri,
    headers: HeaderMap,
    State(log): State<SeenLog>,
) -> Response {
    let seen = Seen {
        method: "GET".into(),
        path: uri.path().to_string(),
        query: uri.query().unwrap_or_default().to_string(),
        authorization: headers
            .get("authorization")
            .map(|v| v.to_str().unwrap().to_string()),
        content_type: headers
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_string()),
        origin: headers
            .get("origin")
            .map(|v| v.to_str().unwrap().to_string()),
        body: String::new(),
    };
    log.lock().unwrap().push(seen);
    ws.on_upgrade(echo_socket)
}

async fn echo_socket(mut socket: WebSocket) {
    if socket.send(WsMessage::Text("ready".into())).await.is_err() {
        return;
    }
    while let Some(message) = socket.recv().await {
        let Ok(message) = message else {
            break;
        };
        match message {
            WsMessage::Text(text) => {
                if socket.send(WsMessage::Text(text)).await.is_err() {
                    break;
                }
            }
            WsMessage::Binary(bytes) => {
                if socket.send(WsMessage::Binary(bytes)).await.is_err() {
                    break;
                }
            }
            WsMessage::Close(_) => break,
            _ => {}
        }
    }
}

/// The body the streaming assertion reads chunk-by-chunk: chunk "one"
/// immediately, chunk "two" after a delay the test can observe.
fn stream_two_chunks() -> Response {
    use futures_util::stream;
    let body = stream::unfold(0u8, |state| async move {
        match state {
            0 => Some((Ok::<_, std::convert::Infallible>("one"), 1u8)),
            1 => {
                tokio::time::sleep(Duration::from_millis(400)).await;
                Some((Ok("two"), 2u8))
            }
            _ => None,
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(body))
        .unwrap()
}

async fn record(
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    State(log): State<SeenLog>,
    body: Bytes,
) -> Json<Seen> {
    let seen = Seen {
        method: method.to_string(),
        path: uri.path().to_string(),
        query: uri.query().unwrap_or_default().to_string(),
        authorization: headers
            .get("authorization")
            .map(|v| v.to_str().unwrap().to_string()),
        content_type: headers
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_string()),
        origin: headers
            .get("origin")
            .map(|v| v.to_str().unwrap().to_string()),
        body: String::from_utf8_lossy(&body).into_owned(),
    };
    log.lock().unwrap().push(seen.clone());
    Json(seen)
}

/// The dashboard router pointed at `base_url`, with OpenCode basic-auth
/// credentials when `password` says so.
fn app_with_client(base_url: &str, password: Option<&str>) -> axum::Router {
    let client = OpenCodeClient::new(base_url).expect("client with a usable base URL");
    let client = match password {
        Some(password) => client.with_basic_auth("opencode", password),
        None => client,
    };
    let services = AppServices {
        tickets: Arc::new(InMemoryTicketRepository::new()),
        human_actions: Default::default(),
        sessions: Arc::new(InMemorySessionGateway::new()),
        session_store: Arc::new(InMemorySessionStore::new()),
        transcripts: Arc::new(InMemoryTranscriptStore::new()),
        escalations: Arc::new(InMemoryEscalationStore::new()),
        factory_state: Arc::new(InMemoryFactoryStateStore::new()),
        fanout: InMemoryFanout::shared(64),
        client: Arc::new(client),
        registry: SessionRegistry::new(),
        project: ProjectHandle::new(Some(PathBuf::from("/nonexistent-project"))),
        boot_binding: Some(PathBuf::from("/nonexistent-project")),
        binding_lock: Default::default(),
        projects_root: None,
        triggers: None,
        project_bootstrapper: Arc::new(ReadyBootstrapper),
        bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        prd_proof_verifier: Some(Arc::new(unicron_server::prd::StructuralPrdProofVerifier)),
        best_practices_library: None,
        active_ticket_limit: 3,
        terminal_env_override: Some(false),
        terminal_allowed_hosts: Vec::new(),
        host_tools: Arc::new(unicron_server::hosttools::DirectHostToolBackend::new()),
    };
    build_router(services)
}

/// Serves the dashboard router on an ephemeral loopback listener so a real
/// WebSocket client can dial through the proxy's fallback.
async fn spawn_dashboard(router: axum::Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    addr
}

/// Sends a raw HTTP/1.1 WebSocket upgrade request and reads the full
/// response, so a non-101 error response (like the proxy's 502) can be
/// inspected without a WebSocket client hiding its body.
async fn raw_websocket_upgrade(addr: SocketAddr, target: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET {target} HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Connection: Upgrade\r\n\
         Upgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         \r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();

    let mut response = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut chunk))
            .await
            .expect("the upgrade response arrives")
            .unwrap();
        if read == 0 {
            break;
        }
        response.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&response);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let content_length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.trim().eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            });
            if content_length.is_some_and(|length| body.len() >= length) {
                break;
            }
        }
    }
    String::from_utf8(response).unwrap()
}

async fn send(router: &axum::Router, request: Request<Body>) -> (StatusCode, Vec<u8>) {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, body)
}

async fn get(router: &axum::Router, uri: &str) -> (StatusCode, Vec<u8>) {
    send(
        router,
        Request::builder().uri(uri).body(Body::empty()).unwrap(),
    )
    .await
}

/// The trunk build output, found by walking up from the test's working
/// directory (the same rule `serve` uses for `dist/`).
fn dist_pkg_file() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let candidate = dir.join("dist/pkg/board_hydrate.js");
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = dir.parent()?.to_owned();
    }
}

#[tokio::test]
async fn unclaimed_paths_are_forwarded_with_path_and_query() {
    let (addr, _seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);

    let (status, body) = get(&router, "/session/abc123?view=full").await;

    assert_eq!(status, StatusCode::OK);
    let seen: Seen = serde_json::from_slice(&body).unwrap();
    assert_eq!(seen.path, "/session/abc123");
    assert_eq!(seen.query, "view=full");
    assert_eq!(seen.method, "GET");
}

#[tokio::test]
async fn opencode_ui_mount_strips_the_mount_prefix_before_forwarding() {
    let (addr, _seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);

    for (uri, expected_path, expected_query) in [
        ("/opencode/?session=ses_123", "/", "session=ses_123"),
        ("/opencode/boot.js?v=abc", "/boot.js", "v=abc"),
        ("/opencode", "/", ""),
        ("/opencode-other", "/opencode-other", ""),
    ] {
        let (status, body) = get(&router, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        let seen: Seen = serde_json::from_slice(&body).unwrap();
        assert_eq!(seen.path, expected_path, "{uri}");
        assert_eq!(seen.query, expected_query, "{uri}");
    }
}

#[tokio::test]
async fn post_bodies_are_forwarded() {
    let (addr, _seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);

    let (status, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/api/session")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"title":"unicron planner for ticket t1"}"#))
            .unwrap(),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let seen: Seen = serde_json::from_slice(&body).unwrap();
    assert_eq!(seen.method, "POST");
    assert_eq!(seen.path, "/api/session");
    assert_eq!(
        seen.content_type.as_deref(),
        Some("application/json"),
        "end-to-end headers are forwarded"
    );
    assert!(seen.body.contains("unicron planner"));
}

#[tokio::test]
async fn http_same_origin_browser_origin_translates_to_upstream_origin() {
    let (addr, _seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), Some("pw"));

    let (status, body) = send(
        &router,
        Request::builder()
            .method(Method::POST)
            .uri("/opencode/api/pty/pty_x/connect-token")
            .header("host", "192.168.0.26:8080")
            .header("origin", "http://192.168.0.26:8080")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap(),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let seen: Seen = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        seen.origin.as_deref(),
        Some(format!("http://{addr}").as_str()),
        "a same-origin dashboard Origin becomes the configured upstream origin"
    );
}

#[tokio::test]
async fn http_cross_origin_browser_origin_is_left_untouched() {
    let (addr, _seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), Some("pw"));

    let (status, body) = send(
        &router,
        Request::builder()
            .uri("/api/session")
            .header("host", "192.168.0.26:8080")
            .header("origin", "http://evil.example")
            .body(Body::empty())
            .unwrap(),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let seen: Seen = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        seen.origin.as_deref(),
        Some("http://evil.example"),
        "a cross-origin browser Origin is not translated"
    );
}

#[tokio::test]
async fn redirects_are_returned_without_following_them() {
    let (addr, seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);
    let response = router
        .oneshot(
            Request::builder()
                .uri("/redirect")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()["location"], "/redirect-target");
    let cookies: Vec<_> = response.headers().get_all("set-cookie").iter().collect();
    assert_eq!(cookies, ["first=1", "second=2"]);
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn connection_named_headers_are_removed_in_both_directions() {
    let (addr, _) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);
    let response = router
        .oneshot(
            Request::builder()
                .uri("/headers")
                .header("connection", "X-Request-One, x-request-two")
                .header("connection", "X-Request-Three")
                .header("x-request-one", "private")
                .header("x-request-two", "private")
                .header("x-request-three", "private")
                .header("x-request-end-to-end", "preserved")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    for name in [
        "connection",
        "x-response-one",
        "x-response-two",
        "x-response-three",
    ] {
        assert!(!response.headers().contains_key(name), "{name}");
    }
    assert_eq!(response.headers()["x-response-end-to-end"], "preserved");
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"false false false true");
}

#[tokio::test]
async fn board_routes_answer_for_themselves() {
    let (addr, seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);

    let (status, body) = get(&router, "/api/health").await;

    assert_eq!(status, StatusCode::OK);
    // The dashboard's own health payload (plain "ok"), not the stub's echo.
    assert_eq!(body, b"ok");
    assert!(
        seen.lock().unwrap().is_empty(),
        "a claimed route must not reach the upstream"
    );
}

#[tokio::test]
async fn event_feeds_stream_through_the_proxy() {
    let (addr, _seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);

    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();

    let started = std::time::Instant::now();
    let first = tokio::time::timeout(Duration::from_millis(250), body.frame())
        .await
        .expect("the first chunk arrives before the upstream's 400 ms delay")
        .expect("the stream is still open")
        .expect("the frame is not an error")
        .into_data()
        .expect("the frame is data");
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "the first chunk must not wait for the stream to end"
    );
    assert_eq!(&first[..], b"one");

    let second = tokio::time::timeout(Duration::from_secs(2), body.frame())
        .await
        .expect("the second chunk arrives after the delay")
        .expect("the stream is still open")
        .expect("the frame is not an error")
        .into_data()
        .expect("the frame is data");
    assert!(started.elapsed() >= Duration::from_millis(350));
    assert_eq!(&second[..], b"two");
}

#[tokio::test]
async fn held_credentials_are_injected() {
    let (addr, _seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), Some("pw"));

    let (status, body) = get(&router, "/api/session").await;

    assert_eq!(status, StatusCode::OK);
    let seen: Seen = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        seen.authorization.as_deref(),
        // base64("opencode:pw") — the client's username/password pair.
        Some("Basic b3BlbmNvZGU6cHc="),
        "the proxy authenticates with the credentials the dashboard holds"
    );
}

#[tokio::test]
async fn the_browsers_own_credentials_win() {
    let (addr, _seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), Some("pw"));

    let (status, body) = send(
        &router,
        Request::builder()
            .uri("/api/session")
            .header("authorization", "Basic dXNlcjpwYXNz")
            .body(Body::empty())
            .unwrap(),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let seen: Seen = serde_json::from_slice(&body).unwrap();
    assert_eq!(seen.authorization.as_deref(), Some("Basic dXNlcjpwYXNz"));
}

#[tokio::test]
async fn without_credentials_requests_pass_through() {
    let (addr, _seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);

    let (_status, body) = get(&router, "/api/session").await;
    let seen: Seen = serde_json::from_slice(&body).unwrap();
    assert!(
        seen.authorization.is_none(),
        "no credentials held means no header injected"
    );
}

#[tokio::test]
async fn unreachable_upstream_is_a_502_naming_the_endpoint() {
    // Port 1 on loopback: nothing listens there.
    let router = app_with_client("http://127.0.0.1:1", None);

    let (status, body) = get(&router, "/session/abc").await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let message = String::from_utf8_lossy(&body).into_owned();
    assert!(
        message.contains("http://127.0.0.1:1"),
        "names the upstream: {message}"
    );
    assert!(message.contains("unreachable"), "{message}");
}

#[tokio::test]
async fn websocket_terminal_tunnels_through_proxy() {
    let (addr, seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), Some("pw"));
    let dashboard = spawn_dashboard(router).await;

    let (mut socket, _response) =
        tokio_tungstenite::connect_async(format!("ws://{dashboard}/opencode/pty/echo?session=abc"))
            .await
            .expect("the proxy tunnels the WebSocket upgrade");

    {
        let log = seen.lock().unwrap();
        let entry = log
            .last()
            .expect("the WebSocket upgrade reached the upstream");
        assert_eq!(entry.path, "/pty/echo");
        assert_eq!(entry.query, "session=abc");
        assert_eq!(
            entry.authorization.as_deref(),
            Some("Basic b3BlbmNvZGU6cHc="),
            "the proxy authenticates the WebSocket upgrade with held credentials"
        );
    }

    // The upstream's greeting proves the upstream-to-browser direction.
    let ready = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("the upstream greeting arrives")
        .expect("the stream is still open")
        .expect("no WebSocket error");
    assert_eq!(ready, TsMessage::Text("ready".into()));

    socket
        .send(TsMessage::Text("hello terminal".into()))
        .await
        .unwrap();
    let echoed_text = socket.next().await.unwrap().unwrap();
    assert_eq!(echoed_text, TsMessage::Text("hello terminal".into()));

    socket
        .send(TsMessage::Binary(vec![1u8, 2, 3].into()))
        .await
        .unwrap();
    let echoed_binary = socket.next().await.unwrap().unwrap();
    assert_eq!(echoed_binary, TsMessage::Binary(vec![1u8, 2, 3].into()));

    socket.close(None).await.unwrap();
}

#[tokio::test]
async fn websocket_same_origin_browser_origin_translates_to_upstream_origin() {
    let (addr, seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), Some("pw"));
    let dashboard = spawn_dashboard(router).await;
    let browser_origin = format!("http://{dashboard}");

    let mut request = format!("ws://{dashboard}/opencode/pty/echo")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "origin",
        browser_origin.parse().expect("a valid Origin header"),
    );
    let (mut socket, _response) = tokio_tungstenite::connect_async(request)
        .await
        .expect("the proxy translates the dashboard Origin and tunnels the upgrade");

    {
        let log = seen.lock().unwrap();
        let entry = log
            .last()
            .expect("the WebSocket upgrade reached the upstream");
        assert_eq!(
            entry.origin.as_deref(),
            Some(format!("http://{addr}").as_str()),
            "a same-origin dashboard Origin becomes the configured upstream origin"
        );
    }

    let _ = socket.next().await;
    socket.close(None).await.unwrap();
}

#[tokio::test]
async fn websocket_cross_origin_browser_origin_is_left_untouched() {
    let (addr, seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), Some("pw"));
    let dashboard = spawn_dashboard(router).await;

    let mut request = format!("ws://{dashboard}/opencode/pty/echo")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", "http://evil.example".parse().unwrap());
    let (mut socket, _response) = tokio_tungstenite::connect_async(request)
        .await
        .expect("the stub accepts the upgrade");

    {
        let log = seen.lock().unwrap();
        let entry = log
            .last()
            .expect("the WebSocket upgrade reached the upstream");
        assert_eq!(
            entry.origin.as_deref(),
            Some("http://evil.example"),
            "a cross-origin browser Origin is not translated"
        );
    }

    let _ = socket.next().await;
    socket.close(None).await.unwrap();
}

#[tokio::test]
async fn websocket_browser_credentials_win_over_held_credentials() {
    let (addr, seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), Some("pw"));
    let dashboard = spawn_dashboard(router).await;

    let mut request = format!("ws://{dashboard}/opencode/pty/echo")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", "Basic dXNlcjpwYXNz".parse().unwrap());
    let (mut socket, _response) = tokio_tungstenite::connect_async(request)
        .await
        .expect("the proxy tunnels the WebSocket upgrade");

    {
        let log = seen.lock().unwrap();
        let entry = log
            .last()
            .expect("the WebSocket upgrade reached the upstream");
        assert_eq!(
            entry.authorization.as_deref(),
            Some("Basic dXNlcjpwYXNz"),
            "the browser's own credentials win over the dashboard's"
        );
    }

    let _ = socket.next().await;
    socket.close(None).await.unwrap();
}

async fn assert_close_handshake<S>(
    mut socket: tokio_tungstenite::WebSocketStream<S>,
    initiate: bool,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};

    let frame = Some(CloseFrame {
        code: CloseCode::Normal,
        reason: "finished".into(),
    });
    if initiate {
        socket.send(TsMessage::Close(frame.clone())).await.unwrap();
    }
    assert_eq!(
        socket.next().await.unwrap().unwrap(),
        TsMessage::Close(frame)
    );
    if !initiate {
        let _ = socket.flush().await;
    }
    assert!(socket.next().await.is_none(), "close must complete cleanly");
}

async fn websocket_close_handshake(upstream_initiates: bool) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        assert_close_handshake(socket, upstream_initiates).await;
    });
    let dashboard = spawn_dashboard(app_with_client(&format!("http://{addr}"), None)).await;
    let (client, _) = tokio_tungstenite::connect_async(format!("ws://{dashboard}/pty/close"))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(assert_close_handshake(client, !upstream_initiates), async {
            upstream.await.unwrap()
        },);
    })
    .await
    .expect("both close handshakes complete");
}

#[tokio::test]
async fn websocket_client_initiated_close_completes_both_handshakes() {
    websocket_close_handshake(false).await;
}

#[tokio::test]
async fn websocket_upstream_initiated_close_completes_both_handshakes() {
    websocket_close_handshake(true).await;
}

#[tokio::test]
async fn websocket_close_is_bounded_when_upstream_does_not_reply() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (close_seen, wait_for_close) = tokio::sync::oneshot::channel();
    let upstream = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        assert!(matches!(socket.next().await, Some(Ok(TsMessage::Close(_)))));
        close_seen.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    let dashboard = spawn_dashboard(app_with_client(&format!("http://{addr}"), None)).await;
    let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{dashboard}/pty/close"))
        .await
        .unwrap();
    client.send(TsMessage::Close(None)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), wait_for_close)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(client.next().await, Some(Ok(TsMessage::Close(_)))));
    assert!(
        tokio::time::timeout(Duration::from_secs(7), client.next())
            .await
            .expect("the proxy releases the connection after the close timeout")
            .is_none()
    );
    upstream.abort();
}

#[tokio::test]
async fn non_websocket_upgrades_are_refused_not_forwarded() {
    let (addr, seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);

    let (status, body) = send(
        &router,
        Request::builder()
            .uri("/pty/abc")
            .header("connection", "Upgrade")
            .header("upgrade", "h2c")
            .body(Body::empty())
            .unwrap(),
    )
    .await;

    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    let message = String::from_utf8_lossy(&body).into_owned();
    assert!(message.contains("WebSocket"), "{message}");
    assert!(message.to_lowercase().contains("upgrade"), "{message}");
    assert!(
        seen.lock().unwrap().is_empty(),
        "a non-WebSocket upgrade must not reach the upstream"
    );
}

#[tokio::test]
async fn malformed_websocket_upgrade_does_not_reach_upstream() {
    let (addr, seen) = spawn_upstream().await;
    let dashboard = spawn_dashboard(app_with_client(&format!("http://{addr}"), Some("pw"))).await;
    let mut stream = tokio::net::TcpStream::connect(dashboard).await.unwrap();
    stream
        .write_all(
            format!(
                "GET /opencode/pty/echo HTTP/1.1\r\n\
                 Host: {dashboard}\r\n\
                 Connection: Upgrade\r\n\
                 Upgrade: websocket\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = [0; 1024];
    let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut response))
        .await
        .expect("the rejection arrives")
        .unwrap();
    assert!(String::from_utf8_lossy(&response[..n]).starts_with("HTTP/1.1 400"));
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn unreachable_websocket_upstream_is_502_naming_endpoint() {
    // Port 1 on loopback: nothing listens there.
    let router = app_with_client("http://127.0.0.1:1", None);
    let dashboard = spawn_dashboard(router).await;

    let response = raw_websocket_upgrade(dashboard, "/opencode/pty/echo").await;

    assert!(response.starts_with("HTTP/1.1 502"), "{response}");
    assert!(
        response.contains("http://127.0.0.1:1"),
        "names the upstream: {response}"
    );
    assert!(response.contains("unreachable"), "{response}");
}

#[tokio::test]
async fn pkg_assets_revalidate_and_proxied_responses_keep_their_headers() {
    let Some(_bundle) = dist_pkg_file() else {
        eprintln!("skipping: no trunk build output (dist/pkg) found");
        return;
    };
    let (addr, _seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);

    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/pkg/board_hydrate.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .map(|value| value.to_str().unwrap()),
        Some("no-cache"),
        "stable island filenames must revalidate on every use"
    );

    // The header layer is scoped to /pkg: a proxied response keeps whatever
    // the upstream sent (nothing here).
    let response = router
        .oneshot(
            Request::builder()
                .uri("/session/__probe")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response.headers().get("cache-control").is_none(),
        "the proxy must not rewrite upstream caching headers"
    );
}

#[tokio::test]
async fn static_files_still_serve_from_dist_not_from_the_upstream() {
    let Some(bundle) = dist_pkg_file() else {
        eprintln!("skipping: no trunk build output (dist/pkg) found");
        return;
    };
    let (addr, seen) = spawn_upstream().await;
    let router = app_with_client(&format!("http://{addr}"), None);

    let (status, body) = get(&router, "/pkg/board_hydrate.js").await;

    assert_eq!(status, StatusCode::OK);
    let on_disk = std::fs::read(&bundle).unwrap();
    assert_eq!(
        body, on_disk,
        "the trunk bundle is served from dist/, not proxied"
    );
    assert!(seen.lock().unwrap().is_empty());
}
