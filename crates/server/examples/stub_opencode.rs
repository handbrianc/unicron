//! A stub OpenCode server for the Playwright suite and local demos.
//!
//! Implements just enough of the OpenCode API for the unicron server:
//! - `GET  /api/event` — the SSE event feed (frames emitted via `/stub/emit`),
//! - `GET  /api/session/{id}/message` — the transcript (stored messages),
//! - `POST /stub/emit` — test hook: `{session_id, text?, status?}` stores an
//!   assistant message and/or emits a session status event.
//!
//! Run it and point the unicron server at it:
//!
//! ```sh
//! cargo run -p unicron-server --example stub_opencode
//! OPENCODE_BASE_URL=http://127.0.0.1:<port> unicron serve
//! ```

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::{Path, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_stream::StreamExt;

#[derive(Debug, Clone)]
struct StubState {
    /// session id -> stored messages (OpenCode message shapes)
    messages: Arc<Mutex<BTreeMap<String, Vec<Value>>>>,
    /// fan-out of emitted events (SSE subscribers each get a receiver)
    tx: broadcast::Sender<Value>,
}

#[derive(Debug, Deserialize)]
struct EmitRequest {
    session_id: String,
    /// Assistant text to append to the transcript (emits `session.text.delta`).
    #[serde(default)]
    text: Option<String>,
    /// Session status to emit (`busy` or `idle`), as `session.status`.
    #[serde(default)]
    status: Option<String>,
}

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    runtime.block_on(async_main());
}

async fn async_main() {
    let (tx, _) = broadcast::channel(64);
    let state = StubState {
        messages: Arc::new(Mutex::new(BTreeMap::new())),
        tx,
    };

    let app = axum::Router::new()
        .route("/api/event", axum::routing::get(events))
        .route(
            "/api/session/{session_id}/message",
            axum::routing::get(messages),
        )
        .route("/stub/emit", axum::routing::post(emit))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stub opencode");
    let addr = listener.local_addr().expect("local addr");
    println!("stub opencode listening on {addr}");
    axum::serve(listener, app)
        .await
        .expect("serve stub opencode");
}

async fn events(
    State(state): State<StubState>,
) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
    let rx = state.tx.subscribe();
    let stream = tokio_stream::wrappers::BroadcastStream::new(rx).filter_map(|item| match item {
        Ok(value) => Some(Ok(
            Event::default().data(serde_json::to_string(&value).expect("serialize event"))
        )),
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn messages(State(state): State<StubState>, Path(session_id): Path<String>) -> Json<Value> {
    let messages = state
        .messages
        .lock()
        .expect("stub messages poisoned")
        .get(&session_id)
        .cloned()
        .unwrap_or_default();
    Json(json!({ "data": messages }))
}

async fn emit(State(state): State<StubState>, Json(request): Json<EmitRequest>) -> Json<Value> {
    if let Some(text) = &request.text {
        let message = json!({
            "id": format!("msg_{}", nanos()),
            "type": "assistant",
            "time": { "created": now_ms() },
            "agent": "stub",
            "model": { "id": "stub-model", "providerID": "stub" },
            "content": [{ "type": "text", "text": text }],
        });
        state
            .messages
            .lock()
            .expect("stub messages poisoned")
            .entry(request.session_id.clone())
            .or_default()
            .push(message);
        let _ = state.tx.send(json!({
            "id": format!("evt_{}", nanos()),
            "type": "session.text.delta",
            "data": {
                "sessionID": request.session_id,
                "assistantMessageID": "msg_delta",
                "ordinal": 1,
                "delta": text,
            },
        }));
    }
    if let Some(status) = &request.status {
        let _ = state.tx.send(json!({
            "id": format!("evt_{}", nanos()),
            "type": "session.status",
            "data": {
                "sessionID": request.session_id,
                "status": { "type": status },
            },
        }));
    }
    Json(json!({ "ok": true }))
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or_default()
}

fn nanos() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or_default()
}
