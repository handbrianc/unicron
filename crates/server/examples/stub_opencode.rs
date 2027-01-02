//! A stub OpenCode server for the Playwright suite and local demos.
//!
//! Implements just enough of the OpenCode API for the unicron server:
//! - `GET    /api/event` — the SSE event feed (frames emitted via `/stub/emit`
//!   and by the session lifecycle below),
//! - `POST   /api/session` — session creation (echoes a `SessionInfo`, emits
//!   `session.created` so the transcript mirror binds the session by title),
//! - `POST   /api/session/{id}/command` — runs the built-in `init` command by
//!   creating the project's `AGENTS.md` in the session location directory,
//! - `POST   /api/session/{id}/prompt` — stores a user message, answers
//!   synchronously with a verdict assistant message (see the policy below),
//!   and emits `session.text.ended` + `session.idle`,
//! - `GET    /api/session/{id}` — the session detail (`time.busy`/`time.idle`
//!   the runner's prompt completion poll reads),
//! - `PATCH  /api/session/{id}` — replace the session's permission rules,
//! - `POST   /api/session/{id}/agent` — switch the session's agent (updates
//!   the detail's `agent` and appends an `agent-switched` transcript message;
//!   unknown sessions answer 404),
//! - `POST   /api/session/{id}/model` — switch the session's model (updates
//!   the detail's `model`; unknown sessions answer 404),
//! - `DELETE /api/session/{id}` — closes a session (emits `session.deleted`),
//! - `GET    /api/session/{id}/message` — the transcript (stored messages),
//! - `POST   /stub/emit` — test hook: `{session_id, text?, status?, error?}`
//!   stores an assistant message and/or emits a session status event; `error`
//!   marks the run errored (failed idle marker + failed session detail).
//!
//! The step policy (the full-flow E2E, task 8.1): the **implementer** fails
//! its first `STUB_IMPLEMENTER_FAILURES` prompts (default 3) per
//! (ticket, role) — driving the repeatedly-failing-loop escalation — then
//! succeeds; every other role always succeeds. A session's ticket and role
//! come from the gateway's title convention (`unicron <role> for ticket <id>`).
//! The tool-free prompts that precede the task prompt answer without counting
//! as an attempt or running side effects. They are classified strictly by
//! fixed prompt openings, never by marker strings anywhere in the prompt
//! (which ticket artifacts or project context could contain): a needfulness
//! prompt (`You are acting as the `) answers `unicron-needfulness: needed`;
//! document and piece selection prompts (`You are selecting best practices
//! documents for the durable project memory of the ` / `You are selecting best
//! practices pieces for the durable project memory of the `, or the retained
//! selection prompt openings) answer `unicron-documents: none` and
//! `unicron-pieces: none`.
//!
//! The verifier records what it ran (record-test-results D1): it writes
//! `test-results.json` into the linked change directory of its session's
//! factory project (the change id comes from `OpenSpec change: <id>` in a
//! full-context prompt, or from the verifier's `openspec/changes/<id>/...`
//! path instructions when the task prompt reuses earlier selection context;
//! the location directory is the root), before answering `ok`. The recorded
//! suites declare `status: "executed"` with repository-relative evidence
//! paths and output_ref logs under the change's `evidence/` directory, which
//! the stub writes before answering. A ticket whose
//! title carries `(no recorded results)` exercises the failure path: the verifier
//! answers `ok` but records nothing, the Definition-of-done gate refuses,
//! and the refusal escalates as a failed step.
//!
//! Run it and point the unicron server at it:
//!
//! ```sh
//! cargo run -p unicron-server --example stub_opencode
//! OPENCODE_BASE_URL=http://127.0.0.1:<port> unicron serve
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_stream::StreamExt;
use unicron_opencode_client::PermissionRule;

/// A session's binding: (ticket, role, factory directory) — the ticket/role
/// parsed from the session title, the factory root from the creation
/// location.
type SessionBinding = (String, String, String);

#[derive(Debug, Clone)]
struct StubState {
    /// session id -> stored messages (OpenCode message shapes)
    messages: Arc<Mutex<BTreeMap<String, Vec<Value>>>>,
    /// session id -> the session's binding
    sessions: Arc<Mutex<BTreeMap<String, SessionBinding>>>,
    /// session id -> the session-detail JSON (`GET /api/session/{id}`)
    details: Arc<Mutex<BTreeMap<String, Value>>>,
    /// (ticket, role) -> prompts answered (the fail-then-succeed policy)
    attempts: Arc<Mutex<BTreeMap<(String, String), u32>>>,
    /// shell id -> captured output bytes (the shell-output endpoint's state)
    shells: Arc<Mutex<BTreeMap<String, String>>>,
    /// session ids currently busy (`GET /api/session/active`)
    active: Arc<Mutex<BTreeSet<String>>>,
    /// fan-out of emitted events (SSE subscribers each get a receiver)
    tx: broadcast::Sender<Value>,
}

/// Locks a stub mutex, recovering the map after a poison (design D2):
/// poisoning only happens after another panic already unwound through the
/// lock, and recovering beats killing a handler task.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Deserialize)]
struct EmitRequest {
    session_id: String,
    /// Assistant text to append to the transcript (emits `session.text.delta`).
    #[serde(default)]
    text: Option<String>,
    /// Model reference for the emitted assistant text; defaults to the
    /// session's recorded model, then the stub default model.
    #[serde(default)]
    model: Option<Value>,
    /// Append a `model-switched` transcript message for this session.
    #[serde(default)]
    model_switch: Option<ModelSwitchRequest>,
    /// Session status to emit (`busy` or `idle`), as `session.status`.
    #[serde(default)]
    status: Option<String>,
    /// Marks the run errored: appends the terminal idle message with
    /// `outcome: "failed"` and this error payload, marks the session detail
    /// failed + idle, and emits `session.idle` — the runner's verdict read
    /// then treats the step as failed whatever the transcript said
    /// (honest-step-completion D1).
    #[serde(default)]
    error: Option<String>,
    /// Start a running tool part (streaming simulation). `shell` tools get a
    /// shell id (explicit or generated) whose output the shell endpoint serves.
    #[serde(default)]
    tool_start: Option<ToolStartRequest>,
    /// Append bytes to a shell's captured output. Deliberately emits no SSE
    /// event: the transcript pane picks the growth up through passive polling.
    #[serde(default)]
    shell_append: Option<ShellAppendRequest>,
    /// Finish the latest (or identified) tool part as completed or errored.
    #[serde(default)]
    tool_finish: Option<ToolFinishRequest>,
    /// Start a simulated subagent: a child session plus the parent's
    /// `subagent` tool part and job/lineage events.
    #[serde(default)]
    subagent_start: Option<SubagentStartRequest>,
}

#[derive(Debug, Deserialize)]
struct ModelSwitchRequest {
    model: Value,
    #[serde(default)]
    previous: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct ToolStartRequest {
    #[serde(default = "default_tool_name")]
    name: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    tool_id: Option<String>,
    #[serde(default)]
    shell_id: Option<String>,
}

fn default_tool_name() -> String {
    "shell".to_string()
}

#[derive(Debug, Deserialize)]
struct ShellAppendRequest {
    shell_id: String,
    #[serde(default)]
    text: String,
}

#[derive(Debug, Deserialize)]
struct ToolFinishRequest {
    #[serde(default)]
    tool_id: Option<String>,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SubagentStartRequest {
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    child_session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateSessionBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    model: Option<Value>,
    #[serde(default)]
    location: Option<LocationBody>,
    #[serde(default)]
    permissions: Option<Vec<PermissionRule>>,
}

#[derive(Debug, Deserialize)]
struct UpdateSessionBody {
    #[serde(default)]
    permissions: Option<Vec<PermissionRule>>,
}

#[derive(Debug, Deserialize)]
struct SwitchModelBody {
    model: Value,
}

#[derive(Debug, Deserialize)]
struct SwitchAgentBody {
    agent: String,
}

#[derive(Debug, Deserialize)]
struct LocationBody {
    #[serde(default)]
    directory: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PromptBody {
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CommandBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    runtime.block_on(async_main());
}

async fn async_main() {
    let app = app(stub_state());

    let bind = std::env::var("STUB_BIND").unwrap_or_else(|_| "127.0.0.1:0".to_string());
    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .unwrap_or_else(|error| panic!("bind stub opencode on {bind}: {error}"));
    let addr = listener.local_addr().expect("local addr");
    println!("stub opencode listening on {addr}");
    axum::serve(listener, app)
        .await
        .expect("serve stub opencode");
}

fn stub_state() -> StubState {
    let (tx, _) = broadcast::channel(64);
    StubState {
        messages: Arc::new(Mutex::new(BTreeMap::new())),
        sessions: Arc::new(Mutex::new(BTreeMap::new())),
        details: Arc::new(Mutex::new(BTreeMap::new())),
        attempts: Arc::new(Mutex::new(BTreeMap::new())),
        shells: Arc::new(Mutex::new(BTreeMap::new())),
        active: Arc::new(Mutex::new(BTreeSet::new())),
        tx,
    }
}

fn app(state: StubState) -> axum::Router {
    axum::Router::new()
        .route("/api/event", axum::routing::get(events))
        .route("/api/session", axum::routing::post(create_session))
        .route(
            "/api/session/{session_id}/prompt",
            axum::routing::post(prompt),
        )
        .route(
            "/api/session/{session_id}/command",
            axum::routing::post(run_command),
        )
        .route(
            "/api/session/{session_id}/agent",
            axum::routing::post(switch_agent),
        )
        .route(
            "/api/session/{session_id}/model",
            axum::routing::post(switch_model),
        )
        .route(
            "/api/session/{session_id}",
            axum::routing::get(session_detail)
                .patch(update_session)
                .delete(close_session),
        )
        .route(
            "/api/session/{session_id}/message",
            axum::routing::get(messages),
        )
        .route("/api/session/active", axum::routing::get(active_sessions))
        .route(
            "/api/shell/{shell_id}/output",
            axum::routing::get(shell_output),
        )
        // A minimal session page: the board's deep links open
        // `/opencode/?session={id}` through the dashboard's proxy, which strips
        // `/opencode` and forwards to `/` with the `session` query; the E2E
        // follows one end-to-end. The real OpenCode web UI renders its own.
        .route("/", axum::routing::get(session_page))
        .route("/boot.js", axum::routing::get(session_script))
        .route("/app_bg.wasm", axum::routing::get(session_wasm))
        .route("/stub/emit", axum::routing::post(emit))
        .with_state(state)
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

async fn create_session(
    State(state): State<StubState>,
    Json(body): Json<CreateSessionBody>,
) -> Json<Value> {
    let id = format!("ses_{}", nanos());
    let directory = body
        .location
        .and_then(|location| location.directory)
        .unwrap_or_else(|| "/stub".to_string());
    // The gateway's title convention binds the session to its ticket/role.
    let binding = body
        .title
        .as_deref()
        .and_then(parse_session_title)
        .unwrap_or_default();
    lock(&state.sessions).insert(id.clone(), (binding.0, binding.1, directory.clone()));

    let mut info = json!({
        "id": id,
        "projectID": "stub",
        "cost": 0.0,
        "tokens": { "input": 0.0, "output": 0.0, "reasoning": 0.0, "cache": { "read": 0.0, "write": 0.0 } },
        "time": { "created": now_ms(), "updated": now_ms() },
        "location": { "directory": directory },
        "parentID": null,
        "title": body.title,
        "agent": body.agent,
        "model": body.model,
    });
    if let Some(permissions) = body.permissions {
        info["permissions"] = json!(permissions);
    }
    // `session.created`: the transcript mirror binds ticket sessions here.
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "session.created",
        "data": {
            "sessionID": id,
            "projectID": "stub",
            "location": { "directory": directory },
            "slug": "stub",
            "version": "0",
            "title": body.title,
            "agent": body.agent,
            "model": body.model,
        },
    }));
    lock(&state.details).insert(id.clone(), info.clone());

    // The client unwraps the `{ "data": … }` envelope (DataEnvelope).
    Json(json!({ "data": info }))
}

async fn prompt(
    State(state): State<StubState>,
    Path(session_id): Path<String>,
    Json(body): Json<PromptBody>,
) -> Json<Value> {
    let prompt_created = now_ms();
    let binding = lock(&state.sessions)
        .get(&session_id)
        .cloned()
        .unwrap_or_default();
    let text = body.text.unwrap_or_default();
    // The role step's tool-free needfulness and selection turns arrive before
    // the task prompt: answer them without consuming implementer attempts or
    // running verifier side effects. Classify strictly by fixed prompt
    // openings, never by marker strings anywhere in the prompt: ticket
    // artifacts and project context can contain markers, and a task prompt
    // (which starts with `## Verdict protocol`) must never be misclassified.
    let tool_free_reply = if text.starts_with("You are acting as the ") {
        Some("unicron-needfulness: needed".to_string())
    } else if text.starts_with(
        "You are selecting best practices documents for the durable project memory of the ",
    ) || text
        .starts_with("You are selecting best practices documents before acting as the ")
    {
        Some("unicron-documents: none".to_string())
    } else if text.starts_with(
        "You are selecting best practices pieces for the durable project memory of the ",
    ) || text.starts_with("You are pruning selected best practices documents for the ")
    {
        Some("unicron-pieces: none".to_string())
    } else {
        None
    };
    let is_tool_free = tool_free_reply.is_some();
    if !is_tool_free {
        // The verifier records what it ran BEFORE the answer lands: the runner
        // reads the transcript exactly once, right after the prompt, and
        // attaches the recorded results before the advance attempt
        // (record-test-results D2).
        let prior_transcript = lock(&state.messages)
            .get(&session_id)
            .cloned()
            .unwrap_or_default();
        verifier_records_results(&binding, &text, &prior_transcript);
    }
    let verdict = match tool_free_reply {
        Some(reply) => reply,
        None => verdict_for(&state, &binding).await,
    };

    let user_id = format!("msg_u_{}", nanos());
    let assistant_id = format!("msg_a_{}", nanos());
    let assistant_model = session_model(&state, &session_id);
    let mut messages = lock(&state.messages);
    let transcript = messages.entry(session_id.clone()).or_default();
    transcript.push(json!({
        "id": user_id,
        "type": "user",
        "time": { "created": prompt_created },
        "text": text,
    }));
    transcript.push(json!({
        "id": assistant_id,
        "type": "assistant",
        "time": { "created": now_ms() },
        "agent": "stub",
        "model": assistant_model,
        "content": [{ "type": "text", "text": verdict }],
    }));
    // The run's terminal marker, as real OpenCode serves it in the message
    // list: the runner's verdict read checks it for a failed run before it
    // looks at the verdict line (honest-step-completion D1).
    transcript.push(json!({
        "id": format!("msg_i_{}", nanos()),
        "type": "idle",
        "time": { "created": now_ms() },
        "outcome": "succeeded",
    }));
    drop(messages);

    // The runner's completion poll reads the session detail: the run is
    // busy from the prompt on and idle once the answer is in — both set
    // before the prompt response returns (the stub answers synchronously).
    if let Some(info) = lock(&state.details).get_mut(&session_id) {
        let now = now_ms();
        if let Some(time) = info.get_mut("time").and_then(Value::as_object_mut) {
            time.insert("updated".to_string(), json!(now));
            time.insert("busy".to_string(), json!(now));
            time.insert("idle".to_string(), json!(now));
        }
        info["outcome"] = json!("succeeded");
    }

    // The answer is in before the prompt response returns: the runner reads
    // the transcript exactly once, right after the prompt.
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "session.text.ended",
        "data": {
            "sessionID": session_id,
            "assistantMessageID": assistant_id,
            "ordinal": 1,
            "text": verdict,
        },
    }));
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "session.idle",
        "data": { "sessionID": session_id },
    }));

    // The client unwraps the `{ "data": … }` envelope (DataEnvelope).
    Json(json!({
        "data": {
            "id": user_id,
            "sessionID": session_id,
            "time": { "created": prompt_created },
            "type": "user",
            "payload": { "text": text },
            "delivery": "steer",
        }
    }))
}

async fn run_command(
    State(state): State<StubState>,
    Path(session_id): Path<String>,
    Json(body): Json<CommandBody>,
) -> Response {
    let info = lock(&state.details).get(&session_id).cloned();
    let Some(info) = info else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let directory = info
        .get("location")
        .and_then(|location| location.get("directory"))
        .and_then(Value::as_str)
        .unwrap_or("/stub")
        .to_string();
    let text = body.text.unwrap_or_default();
    let mut ok = true;
    if body.name.as_deref() == Some("init") {
        // Simulate OpenCode's built-in `/init` command: write project-specific
        // AGENTS.md guidance into the session's location directory. The
        // command arguments (`text`) are unused by init.
        let _ = text;
        let dir = std::path::Path::new(&directory);
        if dir.is_dir() {
            let agents = dir.join("AGENTS.md");
            if !agents.exists()
                && let Err(error) = std::fs::write(
                    &agents,
                    "# Project Agents\n\nProject-specific guidance generated by OpenCode `/init` for this project.\n",
                )
            {
                eprintln!(
                    "stub opencode: writing {} failed: {error}",
                    agents.display()
                );
                ok = false;
            }
        } else {
            ok = false;
        }
    }
    let now = now_ms();
    if let Some(info) = lock(&state.details).get_mut(&session_id) {
        if let Some(time) = info.get_mut("time").and_then(Value::as_object_mut) {
            time.insert("updated".to_string(), json!(now));
            time.insert("busy".to_string(), json!(now));
            time.insert("idle".to_string(), json!(now));
        }
        info["outcome"] = json!(if ok { "succeeded" } else { "failed" });
    }
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "session.idle",
        "data": { "sessionID": session_id },
    }));
    if ok {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::INTERNAL_SERVER_ERROR.into_response()
    }
}

async fn close_session(
    State(state): State<StubState>,
    Path(session_id): Path<String>,
) -> Json<Value> {
    lock(&state.sessions).remove(&session_id);
    lock(&state.details).remove(&session_id);
    lock(&state.messages).remove(&session_id);
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "session.deleted",
        "data": { "sessionID": session_id },
    }));
    Json(json!({ "ok": true }))
}

async fn session_detail(
    State(state): State<StubState>,
    Path(session_id): Path<String>,
) -> Response {
    match lock(&state.details).get(&session_id).cloned() {
        Some(info) => Json(json!({ "data": info })).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn update_session(
    State(state): State<StubState>,
    Path(session_id): Path<String>,
    Json(body): Json<UpdateSessionBody>,
) -> StatusCode {
    let mut details = lock(&state.details);
    let Some(info) = details.get_mut(&session_id) else {
        return StatusCode::NOT_FOUND;
    };
    if let Some(permissions) = body.permissions {
        info["permissions"] = json!(permissions);
    }
    StatusCode::NO_CONTENT
}

async fn switch_agent(
    State(state): State<StubState>,
    Path(session_id): Path<String>,
    Json(body): Json<SwitchAgentBody>,
) -> Response {
    let previous = {
        let mut details = lock(&state.details);
        let Some(info) = details.get_mut(&session_id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"error": format!("session {session_id} not found")})),
            )
                .into_response();
        };
        let previous = info
            .get("agent")
            .and_then(Value::as_str)
            .map(str::to_string);
        info["agent"] = json!(body.agent);
        previous
    };
    let mut message = json!({
        "id": format!("msg_switch_{}", nanos()),
        "type": "agent-switched",
        "time": { "created": now_ms() },
        "agent": body.agent,
    });
    if let Some(previous) = previous {
        message["previous"] = json!(previous);
    }
    lock(&state.messages)
        .entry(session_id)
        .or_default()
        .push(message);
    StatusCode::NO_CONTENT.into_response()
}

async fn switch_model(
    State(state): State<StubState>,
    Path(session_id): Path<String>,
    Json(body): Json<SwitchModelBody>,
) -> Response {
    let previous = {
        let mut details = lock(&state.details);
        let Some(info) = details.get_mut(&session_id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"error": format!("session {session_id} not found")})),
            )
                .into_response();
        };
        let previous = info.get("model").filter(|model| model.is_object()).cloned();
        info["model"] = body.model.clone();
        previous
    };
    let mut message = json!({
        "id": format!("msg_switch_{}", nanos()),
        "type": "model-switched",
        "time": { "created": now_ms() },
        "model": body.model,
    });
    if let Some(previous) = previous {
        message["previous"] = previous;
    }
    lock(&state.messages)
        .entry(session_id)
        .or_default()
        .push(message);
    StatusCode::NO_CONTENT.into_response()
}

async fn messages(State(state): State<StubState>, Path(session_id): Path<String>) -> Json<Value> {
    let messages = lock(&state.messages)
        .get(&session_id)
        .cloned()
        .unwrap_or_default();
    Json(json!({ "data": messages }))
}

#[derive(Deserialize)]
struct SessionPageQuery {
    session: Option<String>,
}

/// A minimal session page: after the proxy strips the `/opencode` mount, the
/// board's deep link arrives at `/` with the session id in the `session`
/// query parameter; the E2E follows one end-to-end. The real OpenCode web UI
/// renders its own.
async fn session_page(Query(query): Query<SessionPageQuery>) -> Html<String> {
    let session_id = escape_html(query.session.as_deref().unwrap_or_default());
    Html(format!(
        "<!doctype html><html><body><h1 id=\"stub-session-page\">session {session_id}</h1><script type=\"module\" src=\"boot.js\"></script></body></html>"
    ))
}

async fn session_script() -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "text/javascript")],
        r#"await WebAssembly.instantiateStreaming(fetch("app_bg.wasm"));
document.body.dataset.stubStarted = "true";"#,
    )
}

async fn session_wasm() -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "application/wasm")],
        &b"\0asm\x01\0\0\0"[..],
    )
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    use unicron_core::{ActorRole, SessionGateway, SessionRequest, Ticket};
    use unicron_opencode_client::OpenCodeClient;
    use unicron_orchestrator::OpenCodeSessionGateway;

    #[test]
    fn change_id_from_prompt_reads_ticket_line_or_verifier_paths() {
        assert_eq!(
            change_id_from_prompt("Title\nOpenSpec change: demo-change\n").as_deref(),
            Some("demo-change")
        );
        assert_eq!(
            change_id_from_prompt(
                "As the verifier, write `openspec/changes/demo-change-no-results/test-results.json`"
            )
            .as_deref(),
            Some("demo-change-no-results")
        );
        assert_eq!(change_id_from_prompt("no change id here"), None);
        assert_eq!(
            change_id_from_prompt("openspec/changes/bad id/test-results.json"),
            None
        );
    }

    #[tokio::test]
    async fn selection_restores_permissions_before_a_normal_task() {
        let state = stub_state();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = app(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = OpenCodeClient::new(&format!("http://{address}")).unwrap();
        let gateway = OpenCodeSessionGateway::new(client.clone(), "/stub");
        let handle = gateway
            .open(SessionRequest {
                ticket_id: Ticket::new("stub selection").id,
                role: ActorRole::Implementer,
                model: None,
                directory: None,
            })
            .await
            .unwrap();
        let original = vec![PermissionRule {
            action: "edit".into(),
            resource: "restricted/*".into(),
            effect: "deny".into(),
        }];
        client
            .update_session_permissions(&handle.session_id, original.clone())
            .await
            .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            gateway.send_prompt_without_tools(
                &handle.session_id,
                "You are selecting best practices documents before acting as the implementer.\n\
                 Reply unicron-documents: <ids> or unicron-documents: none."
                    .into(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(lock(&state.attempts).is_empty());
        assert_eq!(
            client
                .get_session(&handle.session_id)
                .await
                .unwrap()
                .permissions,
            Some(original)
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            gateway.send_prompt(&handle.session_id, "implement the task".into()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(lock(&state.attempts).values().copied().sum::<u32>(), 1);
        let transcript = gateway.transcript(&handle.session_id).await.unwrap();
        assert!(
            transcript
                .iter()
                .any(|entry| entry.content == "unicron-documents: none")
        );
        assert!(
            transcript
                .iter()
                .any(|entry| entry.content.contains("unicron-verdict:"))
        );
        server.abort();
    }

    #[tokio::test]
    async fn needfulness_turn_answers_needed_tool_free_before_a_normal_task() {
        let state = stub_state();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = app(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = OpenCodeClient::new(&format!("http://{address}")).unwrap();
        let gateway = OpenCodeSessionGateway::new(client.clone(), "/stub");
        let handle = gateway
            .open(SessionRequest {
                ticket_id: Ticket::new("stub needfulness").id,
                role: ActorRole::Implementer,
                model: None,
                directory: None,
            })
            .await
            .unwrap();
        let original = vec![PermissionRule {
            action: "edit".into(),
            resource: "restricted/*".into(),
            effect: "deny".into(),
        }];
        client
            .update_session_permissions(&handle.session_id, original.clone())
            .await
            .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            gateway.send_prompt_without_tools(
                &handle.session_id,
                "You are acting as the implementer for ticket stub needfulness.\n\
                 ## Needfulness determination\n\
                 Answer only unicron-needfulness: needed or \
                 unicron-needfulness: not-needed: <reason>."
                    .into(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(lock(&state.attempts).is_empty());
        assert_eq!(
            client
                .get_session(&handle.session_id)
                .await
                .unwrap()
                .permissions,
            Some(original)
        );
        let transcript = gateway.transcript(&handle.session_id).await.unwrap();
        assert!(
            transcript
                .iter()
                .any(|entry| entry.content == "unicron-needfulness: needed"),
            "{transcript:?}"
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            gateway.send_prompt(&handle.session_id, "implement the task".into()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(lock(&state.attempts).values().copied().sum::<u32>(), 1);
        let transcript = gateway.transcript(&handle.session_id).await.unwrap();
        assert!(
            transcript
                .iter()
                .any(|entry| entry.content.contains("unicron-verdict:"))
        );
        server.abort();
    }

    #[tokio::test]
    async fn task_prompt_with_markers_is_not_a_tool_free_turn() {
        let state = stub_state();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = app(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = OpenCodeClient::new(&format!("http://{address}")).unwrap();
        let gateway = OpenCodeSessionGateway::new(client, "/stub");
        let handle = gateway
            .open(SessionRequest {
                ticket_id: Ticket::new("stub markers").id,
                role: ActorRole::Implementer,
                model: None,
                directory: None,
            })
            .await
            .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            gateway.send_prompt(
                &handle.session_id,
                "## Verdict protocol\n\
                 Ticket artifacts mention unicron-needfulness:, unicron-documents: and \
                 unicron-pieces: in passing."
                    .into(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(lock(&state.attempts).values().copied().sum::<u32>(), 1);
        let transcript = gateway.transcript(&handle.session_id).await.unwrap();
        let assistant: Vec<_> = transcript
            .iter()
            .filter(|entry| entry.speaker == "assistant")
            .collect();
        assert!(
            assistant
                .iter()
                .any(|entry| entry.content.contains("unicron-verdict:")),
            "{transcript:?}"
        );
        assert!(
            !assistant.iter().any(|entry| {
                entry.content == "unicron-needfulness: needed"
                    || entry.content == "unicron-documents: none"
                    || entry.content == "unicron-pieces: none"
            }),
            "a task prompt carrying markers must not get a tool-free reply: {transcript:?}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn selection_opening_with_needfulness_marker_in_project_context_stays_selection() {
        let state = stub_state();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = app(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = OpenCodeClient::new(&format!("http://{address}")).unwrap();
        let gateway = OpenCodeSessionGateway::new(client, "/stub");
        let handle = gateway
            .open(SessionRequest {
                ticket_id: Ticket::new("stub selection context").id,
                role: ActorRole::Implementer,
                model: None,
                directory: None,
            })
            .await
            .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            gateway.send_prompt_without_tools(
                &handle.session_id,
                "You are selecting best practices documents for the durable project memory of the \
                 implementer.\n\n## Project context\n### AGENTS.md\n\
                 Never write unicron-needfulness: in project context.\n\n\
                 ## Best practices document selection\n\
                 Reply unicron-documents: <ids> or unicron-documents: none."
                    .into(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(lock(&state.attempts).is_empty());
        let transcript = gateway.transcript(&handle.session_id).await.unwrap();
        assert!(
            transcript
                .iter()
                .any(|entry| entry.content == "unicron-documents: none"),
            "{transcript:?}"
        );
        assert!(
            !transcript.iter().any(|entry| {
                entry.speaker == "assistant" && entry.content == "unicron-needfulness: needed"
            }),
            "{transcript:?}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn permission_patch_replaces_rules_and_missing_session_is_not_found() {
        let state = stub_state();
        let router = app(state.clone());
        let created = create_session(
            State(state),
            Json(CreateSessionBody {
                title: Some("example".into()),
                agent: None,
                model: None,
                location: None,
                permissions: Some(vec![PermissionRule {
                    action: "read".into(),
                    resource: "*".into(),
                    effect: "allow".into(),
                }]),
            }),
        )
        .await;
        let id = created.0["data"]["id"].as_str().unwrap();
        let path = format!("/api/session/{id}");
        let patch = |uri: &str, body: &str| {
            Request::builder()
                .method("PATCH")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let response = router
            .clone()
            .oneshot(patch(&path, r#"{"permissions":[]}"#))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let response = router
            .clone()
            .oneshot(Request::builder().uri(&path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let detail: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(detail["data"]["permissions"], json!([]));
        assert_eq!(detail["data"]["title"], "example");
        let missing = router
            .oneshot(patch("/api/session/ses_missing", r#"{"permissions":[]}"#))
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn model_switch_updates_session_detail_and_unknown_is_not_found() {
        let state = stub_state();
        let router = app(state.clone());
        let created = create_session(
            State(state),
            Json(CreateSessionBody {
                title: Some("model switch".into()),
                agent: None,
                model: None,
                location: None,
                permissions: None,
            }),
        )
        .await;
        let id = created.0["data"]["id"].as_str().unwrap().to_string();
        let model_path = format!("/api/session/{id}/model");
        let detail_path = format!("/api/session/{id}");
        let switch = |uri: &str, body: Value| {
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let switched = json!({
            "id": "deepseek-ai/DeepSeek-V4-Flash",
            "providerID": "litellm",
            "variant": "low"
        });
        let response = router
            .clone()
            .oneshot(switch(&model_path, json!({"model": switched})))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&detail_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let detail: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(detail["data"]["model"], switched);

        // The switch is recorded as a model-switched transcript message.
        let messages_path = format!("/api/session/{id}/message");
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&messages_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let messages: Value = serde_json::from_slice(&body).unwrap();
        let switched_message = &messages["data"][0];
        assert_eq!(switched_message["type"], "model-switched");
        assert_eq!(switched_message["model"], switched);
        assert!(switched_message.get("previous").is_none());

        let missing = router
            .oneshot(switch(
                "/api/session/ses_missing/model",
                json!({"model": {"id": "m", "providerID": "p"}}),
            ))
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        let body = missing.into_body().collect().await.unwrap().to_bytes();
        let error: Value = serde_json::from_slice(&body).unwrap();
        assert!(
            error.get("error").is_some(),
            "the 404 carries a JSON error body: {error}"
        );
    }

    #[tokio::test]
    async fn agent_switch_updates_session_detail_and_unknown_is_not_found() {
        let state = stub_state();
        let router = app(state.clone());
        let created = create_session(
            State(state),
            Json(CreateSessionBody {
                title: Some("agent switch".into()),
                agent: Some("planner".into()),
                model: None,
                location: None,
                permissions: None,
            }),
        )
        .await;
        let id = created.0["data"]["id"].as_str().unwrap().to_string();
        let agent_path = format!("/api/session/{id}/agent");
        let detail_path = format!("/api/session/{id}");
        let switch = |uri: &str, body: Value| {
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let response = router
            .clone()
            .oneshot(switch(&agent_path, json!({"agent": "implementer"})))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&detail_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let detail: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(detail["data"]["agent"], "implementer");

        let messages_path = format!("/api/session/{id}/message");
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&messages_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let messages: Value = serde_json::from_slice(&body).unwrap();
        let switched_message = &messages["data"][0];
        assert_eq!(switched_message["type"], "agent-switched");
        assert_eq!(switched_message["agent"], "implementer");
        assert_eq!(switched_message["previous"], "planner");

        let missing = router
            .oneshot(switch(
                "/api/session/ses_missing/agent",
                json!({"agent": "implementer"}),
            ))
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn session_page_escapes_decoded_query_values() {
        let app = axum::Router::new().route("/", axum::routing::get(session_page));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/?session=%3Cimg%20src=x%20onerror=alert(1)%3E%26%22%27")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("session &lt;img src=x onerror=alert(1)&gt;&amp;&quot;&#39;"));
    }

    #[test]
    fn idle_job_update_uses_child_parent_and_omits_root_sessions() {
        let mut details = BTreeMap::new();
        details.insert("ses_child".to_string(), json!({"parentID": "ses_parent"}));
        details.insert("ses_root".to_string(), json!({"parentID": null}));

        let update = child_idle_job_update(&details, "ses_child").expect("child update");
        let info = &update["data"]["info"];
        assert_eq!(info["kind"], "subagent");
        assert_eq!(info["id"], "ses_child");
        assert_eq!(info["sessionID"], "ses_parent");
        assert_eq!(info["childSessionID"], "ses_child");
        assert_eq!(info["status"], "completed");

        assert!(child_idle_job_update(&details, "ses_root").is_none());
        assert!(child_idle_job_update(&details, "ses_missing").is_none());
    }
}

fn child_idle_job_update(details: &BTreeMap<String, Value>, session_id: &str) -> Option<Value> {
    let parent_id = details
        .get(session_id)?
        .get("parentID")
        .and_then(Value::as_str)?;

    Some(json!({
        "id": format!("evt_{}", nanos()),
        "type": "experimental.job.updated",
        "data": {
            "info": {
                "kind": "subagent",
                "id": session_id,
                "sessionID": parent_id,
                "status": "completed",
                "childSessionID": session_id,
            }
        },
    }))
}

fn default_stub_model() -> Value {
    json!({ "id": "stub-model", "providerID": "stub" })
}

fn session_model(state: &StubState, session_id: &str) -> Value {
    lock(&state.details)
        .get(session_id)
        .and_then(|info| info.get("model"))
        .filter(|model| model.is_object())
        .cloned()
        .unwrap_or_else(default_stub_model)
}

async fn emit(State(state): State<StubState>, Json(request): Json<EmitRequest>) -> Json<Value> {
    if let Some(spec) = &request.model_switch {
        let mut message = json!({
            "id": format!("msg_switch_{}", nanos()),
            "type": "model-switched",
            "time": { "created": now_ms() },
            "model": spec.model,
        });
        if let Some(previous) = spec.previous.as_ref().filter(|value| value.is_object()) {
            message["previous"] = previous.clone();
        }
        lock(&state.messages)
            .entry(request.session_id.clone())
            .or_default()
            .push(message);
    }
    if let Some(text) = &request.text {
        let model = request
            .model
            .clone()
            .unwrap_or_else(|| session_model(&state, &request.session_id));
        let message = json!({
            "id": format!("msg_{}", nanos()),
            "type": "assistant",
            "time": { "created": now_ms() },
            "agent": "stub",
            "model": model,
            "content": [{ "type": "text", "text": text }],
        });
        lock(&state.messages)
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
        update_active(&state, &request.session_id, status);
        if let Some(info) = lock(&state.details).get_mut(&request.session_id) {
            let now = now_ms();
            if let Some(time) = info.get_mut("time").and_then(Value::as_object_mut) {
                time.insert("updated".to_string(), json!(now));
                if status == "idle" {
                    time.insert("idle".to_string(), json!(now));
                } else {
                    time.insert("busy".to_string(), json!(now));
                }
            }
        }
        let _ = state.tx.send(json!({
            "id": format!("evt_{}", nanos()),
            "type": "session.status",
            "data": {
                "sessionID": request.session_id,
                "status": { "type": status },
            },
        }));
        if status == "idle"
            && let Some(update) = child_idle_job_update(&lock(&state.details), &request.session_id)
        {
            let _ = state.tx.send(update);
        }
    }
    if let Some(append) = &request.shell_append {
        lock(&state.shells)
            .entry(append.shell_id.clone())
            .or_default()
            .push_str(&append.text);
    }
    if let Some(spec) = &request.tool_start {
        start_tool(&state, &request.session_id, spec);
    }
    if let Some(finish) = &request.tool_finish {
        finish_tool(&state, &request.session_id, finish);
    }
    if let Some(subagent) = &request.subagent_start {
        start_subagent(&state, &request.session_id, subagent);
    }
    if let Some(error) = &request.error {
        let marker = json!({
            "id": format!("msg_i_{}", nanos()),
            "type": "idle",
            "time": { "created": now_ms() },
            "outcome": "failed",
            "error": {
                "type": "provider_error",
                "message": error,
            },
        });
        lock(&state.messages)
            .entry(request.session_id.clone())
            .or_default()
            .push(marker.clone());
        if let Some(info) = lock(&state.details).get_mut(&request.session_id) {
            let now = now_ms();
            if let Some(time) = info.get_mut("time").and_then(Value::as_object_mut) {
                time.insert("updated".to_string(), json!(now));
                time.insert("idle".to_string(), json!(now));
            }
            info["outcome"] = json!("failed");
        }
        let _ = state.tx.send(json!({
            "id": format!("evt_{}", nanos()),
            "type": "session.idle",
            "data": { "sessionID": request.session_id },
        }));
    }
    Json(json!({ "ok": true }))
}

fn update_active(state: &StubState, session_id: &str, status: &str) {
    if status == "idle" {
        lock(&state.active).remove(session_id);
    } else {
        lock(&state.active).insert(session_id.to_string());
    }
}

fn start_tool(state: &StubState, session_id: &str, spec: &ToolStartRequest) {
    let tool_id = spec
        .tool_id
        .clone()
        .unwrap_or_else(|| format!("call_{}", nanos()));
    let message_id = format!("msg_tool_{}", nanos());
    let input = if spec.input.is_null() {
        json!({})
    } else {
        spec.input.clone()
    };
    let shell_id = spec
        .shell_id
        .clone()
        .or_else(|| (spec.name == "shell").then(|| format!("sh_{}", nanos())));
    let metadata = match &shell_id {
        Some(shell_id) => {
            lock(&state.shells).entry(shell_id.clone()).or_default();
            json!({ "shellID": shell_id })
        }
        None => json!({}),
    };
    let content = json!([{
        "type": "tool",
        "id": tool_id,
        "name": spec.name,
        "executed": true,
        "state": { "status": "running", "input": input, "metadata": metadata },
        "time": { "created": now_ms() },
    }]);
    let message = json!({
        "id": message_id,
        "type": "assistant",
        "time": { "created": now_ms() },
        "agent": "stub",
        "model": { "id": "stub-model", "providerID": "stub" },
        "content": content,
    });
    lock(&state.messages)
        .entry(session_id.to_string())
        .or_default()
        .push(message);
    lock(&state.active).insert(session_id.to_string());
    let base = |kind: &str, extra: Value| {
        let mut data = json!({
            "sessionID": session_id,
            "assistantMessageID": message_id,
            "id": tool_id,
        });
        if let (Some(map), Some(extra)) = (data.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                map.insert(key.clone(), value.clone());
            }
        }
        json!({ "id": format!("evt_{}", nanos()), "type": kind, "data": data })
    };
    let _ = state.tx.send(base(
        "session.tool.input.started",
        json!({ "name": spec.name }),
    ));
    let _ = state.tx.send(base(
        "session.tool.called",
        json!({ "input": input, "executed": true }),
    ));
    if !metadata.as_object().is_some_and(|map| map.is_empty()) {
        let _ = state.tx.send(base(
            "session.tool.progress",
            json!({ "metadata": metadata }),
        ));
    }
    let _ = state.tx.send(base(
        "session.message.content.updated",
        json!({ "messageID": message_id, "content": content }),
    ));
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "session.status",
        "data": { "sessionID": session_id, "status": { "type": "busy" } },
    }));
}

fn finish_tool(state: &StubState, session_id: &str, finish: &ToolFinishRequest) {
    type Emitted = (String, String, Value, Vec<Value>, bool);
    let mut emitted: Option<Emitted> = None;
    {
        let mut all = lock(&state.messages);
        let Some(transcript) = all.get_mut(session_id) else {
            return;
        };
        for message in transcript.iter_mut().rev() {
            if message.get("type").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let message_id = message["id"].as_str().unwrap_or_default().to_string();
            let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) else {
                continue;
            };
            for part in content.iter_mut().rev() {
                if part.get("type").and_then(Value::as_str) != Some("tool") {
                    continue;
                }
                let tool_id = part["id"].as_str().unwrap_or_default().to_string();
                if finish
                    .tool_id
                    .as_deref()
                    .is_some_and(|wanted| wanted != tool_id)
                {
                    continue;
                }
                let input = part["state"]["input"].clone();
                let metadata = part["state"]["metadata"].clone();
                let (status, content_blocks, error) = if let Some(error) = &finish.error {
                    (
                        "error",
                        finish
                            .output
                            .clone()
                            .map(|text| vec![json!({"type": "text", "text": text})])
                            .unwrap_or_default(),
                        json!({ "type": "provider_error", "message": error }),
                    )
                } else {
                    (
                        "completed",
                        vec![json!({
                            "type": "text",
                            "text": finish.output.clone().unwrap_or_default(),
                        })],
                        Value::Null,
                    )
                };
                part["state"] = if status == "error" {
                    json!({
                        "status": "error",
                        "input": input,
                        "error": error,
                        "content": content_blocks,
                        "metadata": metadata,
                    })
                } else {
                    json!({
                        "status": "completed",
                        "input": input,
                        "content": content_blocks,
                        "metadata": metadata,
                    })
                };
                emitted = Some((
                    message_id,
                    tool_id,
                    metadata,
                    content_blocks,
                    status == "completed",
                ));
                break;
            }
            if emitted.is_some() {
                break;
            }
        }
    }
    let Some((message_id, tool_id, metadata, content_blocks, ok)) = emitted else {
        return;
    };
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": if ok { "session.tool.success" } else { "session.tool.failed" },
        "data": if ok {
            json!({
                "sessionID": session_id,
                "assistantMessageID": message_id,
                "id": tool_id,
                "content": content_blocks,
                "executed": true,
                "metadata": metadata,
            })
        } else {
            json!({
                "sessionID": session_id,
                "assistantMessageID": message_id,
                "id": tool_id,
                "error": { "type": "provider_error", "message": finish.error.clone().unwrap_or_default() },
                "executed": true,
                "content": content_blocks,
                "metadata": metadata,
            })
        },
    }));
    let content = lock(&state.messages)
        .get(session_id)
        .and_then(|transcript| {
            transcript
                .iter()
                .find(|message| message["id"].as_str() == Some(message_id.as_str()))
        })
        .map(|message| message["content"].clone())
        .unwrap_or(Value::Null);
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "session.message.content.updated",
        "data": { "sessionID": session_id, "messageID": message_id, "content": content },
    }));
    update_active(state, session_id, "idle");
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "session.status",
        "data": { "sessionID": session_id, "status": { "type": "idle" } },
    }));
}

fn start_subagent(state: &StubState, parent_id: &str, spec: &SubagentStartRequest) {
    let child_id = spec
        .child_session_id
        .clone()
        .unwrap_or_else(|| format!("ses_child_{}", nanos()));
    let directory = lock(&state.sessions)
        .get(parent_id)
        .map(|binding| binding.2.clone())
        .unwrap_or_else(|| "/stub".to_string());
    lock(&state.sessions).insert(
        child_id.clone(),
        (String::new(), "subagent".to_string(), directory.clone()),
    );
    let now = now_ms();
    let child_info = json!({
        "id": child_id,
        "projectID": "stub",
        "cost": 0.0,
        "tokens": { "input": 0.0, "output": 0.0, "reasoning": 0.0, "cache": { "read": 0.0, "write": 0.0 } },
        "time": { "created": now, "updated": now },
        "location": { "directory": directory },
        "parentID": parent_id,
        "title": spec.description,
        "agent": spec.agent,
        "model": null,
    });
    lock(&state.details).insert(child_id.clone(), child_info);
    lock(&state.messages).entry(child_id.clone()).or_default();
    lock(&state.active).insert(child_id.clone());

    let tool_id = format!("call_{}", nanos());
    let message_id = format!("msg_tool_{}", nanos());
    let boilerplate = format!("The subagent is working in the background (sessionID: {child_id})");
    let input = json!({
        "agent": spec.agent,
        "description": spec.description,
        "prompt": spec.prompt,
    });
    let metadata = json!({
        "sessionID": child_id,
        "status": "running",
        "truncated": false,
    });
    let content = json!([{
        "type": "tool",
        "id": tool_id,
        "name": "subagent",
        "executed": true,
        "state": {
            "status": "completed",
            "input": input,
            "content": [{ "type": "text", "text": boilerplate }],
            "metadata": metadata,
        },
        "time": { "created": now },
    }]);
    let message = json!({
        "id": message_id,
        "type": "assistant",
        "time": { "created": now },
        "agent": "stub",
        "model": { "id": "stub-model", "providerID": "stub" },
        "content": content,
    });
    lock(&state.messages)
        .entry(parent_id.to_string())
        .or_default()
        .push(message);
    lock(&state.active).insert(parent_id.to_string());

    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "session.created",
        "data": {
            "sessionID": child_id,
            "projectID": "stub",
            "location": { "directory": directory },
            "slug": "stub",
            "version": "0",
            "parentID": parent_id,
            "title": spec.description,
            "agent": spec.agent,
        },
    }));
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "experimental.job.updated",
        "data": {
            "info": {
                "kind": "subagent",
                "id": child_id,
                "sessionID": parent_id,
                "status": "running",
                "childSessionID": child_id,
                "title": spec.description,
                "agent": spec.agent,
                "description": spec.description,
                "time": { "started": now },
            }
        },
    }));
    let _ = state.tx.send(json!({
        "id": format!("evt_{}", nanos()),
        "type": "session.message.content.updated",
        "data": { "sessionID": parent_id, "messageID": message_id, "content": content },
    }));
}

async fn active_sessions(State(state): State<StubState>) -> Json<Value> {
    let active = lock(&state.active);
    let mut data = serde_json::Map::new();
    for session_id in active.iter() {
        data.insert(session_id.clone(), json!({ "type": "running" }));
    }
    Json(json!({ "data": Value::Object(data) }))
}

async fn shell_output(
    State(state): State<StubState>,
    Path(shell_id): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let output = lock(&state.shells)
        .get(&shell_id)
        .cloned()
        .unwrap_or_default();
    let size = output.len();
    let cursor = query
        .get("cursor")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0)
        .min(size);
    let limit = query
        .get("limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(usize::MAX);
    let end = (cursor + limit).min(size);
    let slice = &output.as_bytes()[cursor..end];
    let text = String::from_utf8_lossy(slice);
    Json(json!({
        "location": { "directory": "/stub" },
        "data": { "output": text, "cursor": end, "size": size, "truncated": false }
    }))
}

/// `unicron <role> for ticket <id>` → `(ticket, role)`; empty for sessions
/// that were not started for a ticket.
fn parse_session_title(title: &str) -> Option<(String, String)> {
    let rest = title.strip_prefix("unicron ")?;
    let (role, ticket) = rest.split_once(" for ticket ")?;
    Some((ticket.to_string(), role.to_string()))
}

/// The verifier records the suite results it observed into the linked change
/// directory (record-test-results D1) and formalizes the change's intent proof
/// (validate-intent-with-lean-proofs): `openspec/changes/<id>/test-results.json`
/// in the ticket's `TestResults` shape, `intent-proof.json` naming the
/// proposal/built-code/test-code evidence and required suites, and
/// `proofs/IntentProofs.lean` proving the generated claim by `by decide`. The
/// runner reads all three back and verifies the proof with Lean before the
/// advance attempt. The change id comes from the prompt (`OpenSpec change:
/// <id>` in full-context prompts, or the verifier path instructions
/// `openspec/changes/<id>/...` when a selection-turn task prompt reuses the
/// earlier ticket context), the factory root from the session's location
/// directory. A ticket titled `(no recorded results)` skips every write: the
/// verifier's `ok` then cannot clear the gate, and the refusal escalates.
///
/// Best-effort: a failed write leaves no file, which is exactly the failure
/// path the runner must handle.
fn change_id_from_prompt(prompt: &str) -> Option<String> {
    if let Some(id) = prompt
        .lines()
        .find_map(|line| line.strip_prefix("OpenSpec change: "))
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        return Some(id.to_string());
    }
    const MARKER: &str = "openspec/changes/";
    let start = prompt.find(MARKER)? + MARKER.len();
    let id = prompt[start..].split('/').next()?.trim();
    let valid = !id.is_empty()
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
    valid.then(|| id.to_string())
}

fn verifier_records_results(binding: &SessionBinding, prompt: &str, prior_transcript: &[Value]) {
    let (ticket, role, directory) = binding;
    if role != "verifier" || ticket.is_empty() {
        return;
    }
    let no_recorded_results = prompt.contains("(no recorded results)")
        || prior_transcript.iter().any(|message| {
            message
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains("(no recorded results)"))
        });
    if no_recorded_results {
        return;
    }
    let Some(change_id) = change_id_from_prompt(prompt) else {
        return;
    };
    let change_dir = std::path::Path::new(directory)
        .join("openspec")
        .join("changes")
        .join(&change_id);
    if std::fs::create_dir_all(&change_dir).is_err() {
        return;
    }
    // Browser e2e when the ticket is browser-facing (the prompt carries the
    // parenthetical only then); the gate requires it then. Accept the legacy
    // dashboard-facing marker too for older prompts.
    let dashboard_facing = prompt.contains("(this ticket is browser-facing)")
        || prompt.contains("(this ticket is dashboard-facing)");
    let evidence_dir_rel = format!("openspec/changes/{change_id}/evidence");
    let evidence_dir = change_dir.join("evidence");
    if std::fs::create_dir_all(&evidence_dir).is_err() {
        return;
    }
    let unit_log_rel = format!("{evidence_dir_rel}/unit.log");
    let integration_log_rel = format!("{evidence_dir_rel}/integration.log");
    let test_code_rel = format!("{evidence_dir_rel}/test_code.rs");
    let built_code_rel = format!("{evidence_dir_rel}/built_code.rs");
    let _ = std::fs::write(
        evidence_dir.join("unit.log"),
        format!("stub unit suite for {ticket}: 42 passed\n"),
    );
    let _ = std::fs::write(
        evidence_dir.join("integration.log"),
        "stub integration suite: 7 passed\n",
    );
    let e2e = dashboard_facing.then(|| {
        let e2e_log_rel = format!("{evidence_dir_rel}/e2e.log");
        let runner_evidence_rel = format!("{evidence_dir_rel}/browser-runner.log");
        let _ = std::fs::write(evidence_dir.join("e2e.log"), "stub browser e2e: 6 passed\n");
        let _ = std::fs::write(
            evidence_dir.join("browser-runner.log"),
            "stub browser runner: chromium\n",
        );
        json!({
            "passed": true,
            "summary": "stub browser e2e: 6 passed",
            "status": "executed",
            "evidence": [e2e_log_rel, test_code_rel],
            "output_ref": format!("{evidence_dir_rel}/e2e.log"),
            "browser_engine": "chromium",
            "browser_runner_evidence": runner_evidence_rel,
        })
    });
    let results = json!({
        "unit": {
            "passed": true,
            "summary": format!("stub unit suite for {ticket}: 42 passed"),
            "status": "executed",
            "evidence": [unit_log_rel, test_code_rel],
            "output_ref": format!("{evidence_dir_rel}/unit.log"),
        },
        "integration": {
            "passed": true,
            "summary": "stub integration suite: 7 passed",
            "status": "executed",
            "evidence": [integration_log_rel, built_code_rel],
            "output_ref": format!("{evidence_dir_rel}/integration.log"),
        },
        "e2e": e2e,
        "residual_risk": null,
    });
    let _ = std::fs::write(
        change_dir.join("test-results.json"),
        serde_json::to_vec_pretty(&results).unwrap_or_default(),
    );

    let claim_id = "demo-outcome";
    let outcome_id = "outcome-1";
    let statement = "The demo change's built code and test code satisfy the proposal's outcomes.";
    let theorem = "demo_outcome_holds";
    let proposal_path = format!("openspec/changes/{change_id}/proposal.md");
    let built_path = format!("openspec/changes/{change_id}/evidence/built_code.rs");
    let test_path = format!("openspec/changes/{change_id}/evidence/test_code.rs");
    let mut required_suites = vec!["unit", "integration"];
    if dashboard_facing {
        required_suites.push("e2e");
    }
    let manifest = json!({
        "change_id": change_id,
        "claims": [{
            "id": claim_id,
            "outcome_id": outcome_id,
            "statement": statement,
            "theorem": theorem,
            "artifacts": [
                { "path": proposal_path, "kind": "proposal" },
                { "path": built_path, "kind": "built_code" },
                { "path": test_path, "kind": "test_code" },
            ],
            "required_suites": required_suites,
        }],
    });
    let _ = std::fs::write(
        change_dir.join("intent-proof.json"),
        serde_json::to_vec_pretty(&manifest).unwrap_or_default(),
    );
    let proof_dir = change_dir.join("proofs");
    if std::fs::create_dir_all(&proof_dir).is_err() {
        return;
    }
    let proof = format!(
        r#"import Unicron.Intent
import UnicronGenerated
set_option maxRecDepth 100000
namespace UnicronProofs
open Unicron.Intent
theorem {theorem} :
  (UnicronGenerated.claim_demo_outcome).id = "{claim_id}" ∧
  (UnicronGenerated.claim_demo_outcome).outcomeId = "{outcome_id}" ∧
  (UnicronGenerated.claim_demo_outcome).statement = "{statement}" ∧
  (UnicronGenerated.claim_demo_outcome).holds UnicronGenerated.evidence := by decide
end UnicronProofs
"#
    );
    let _ = std::fs::write(proof_dir.join("IntentProofs.lean"), proof);
}

/// Optional pause before a successful verdict (`STUB_OK_DELAY_MS`): the
/// stub otherwise answers in milliseconds, so E2E assertions cannot observe
/// the transient pre-advance column (e.g. `ready` right after a resume).
/// The delay widens that window deterministically; failures stay fast so
/// escalation paths are not slowed.
async fn ok_delay() {
    let ms = std::env::var("STUB_OK_DELAY_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(0);
    if ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

/// The step policy: the implementer fails its first `n` prompts per
/// (ticket, role), then succeeds; every other role always succeeds.
async fn verdict_for(state: &StubState, (ticket, role, _): &SessionBinding) -> String {
    if role != "implementer" {
        ok_delay().await;
        return "unicron-verdict: ok".to_string();
    }
    let failures = std::env::var("STUB_IMPLEMENTER_FAILURES")
        .ok()
        .and_then(|raw| raw.parse::<u32>().ok())
        .unwrap_or(3);
    // The lock guard must drop before the `ok_delay` await so the handler
    // future stays Send.
    let (attempt, succeeded) = {
        let mut attempts = lock(&state.attempts);
        let counter = attempts.entry((ticket.clone(), role.clone())).or_insert(0);
        *counter += 1;
        (*counter, *counter > failures)
    };
    if succeeded {
        ok_delay().await;
        "unicron-verdict: ok".to_string()
    } else {
        format!("unicron-verdict: failed: implementer step {attempt} failed (stub)")
    }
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
