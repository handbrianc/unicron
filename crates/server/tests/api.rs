//! Integration tests for the JSON API: endpoint inventory, refusal payloads,
//! drill-down docs, session lifecycle, and the SSE stream (task 7.1), plus
//! the creation flow's guided intake and derived change ids (tasks 2.1-2.3),
//! including the create server function's form-urlencoded path.
//!
//! The suite builds the router against the in-memory ports directly (the same
//! wiring `serve` uses), with a temp directory as the factory project.

#![cfg(feature = "ssr")]

use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use unicron_core::memory::{
    InMemoryEscalationStore, InMemoryFactoryStateStore, InMemorySessionGateway,
    InMemorySessionStore, InMemoryTicketRepository, InMemoryTranscriptStore,
};
use unicron_core::ports::FactoryStateStore;
use unicron_core::{ActorRole, SessionHandle, TicketRepository, TranscriptStore};
use unicron_opencode_client::OpenCodeClient;

use futures_util::future::BoxFuture;
use unicron_orchestrator::{TranscriptMirror, WorkAdmission, WorkGate};
use unicron_server::bootstrap::{
    BootstrapError, BootstrapReport, BootstrapStep, ProjectBootstrapper,
};
use unicron_server::dto::{BoardEvent, ConsumerMetrics, QueueMetrics};
use unicron_server::real::{RECONCILE_ROLE_PENDING_LIMIT, reconcile_once};
use unicron_server::state::{AppServices, ProjectHandle, SessionRegistry, TriggerSink};
use unicron_server::{events::InMemoryFanout, serve::build_router};

/// Test double for project bootstrap: records every call and can be told to
/// fail the next call(s) with a chosen step/message.
#[derive(Default)]
struct TestBootstrap {
    calls: Mutex<Vec<PathBuf>>,
    failing: Mutex<Option<BootstrapError>>,
}

impl TestBootstrap {
    fn calls(&self) -> Vec<PathBuf> {
        self.calls.lock().unwrap().clone()
    }

    fn fail(&self, step: BootstrapStep, message: &str) {
        *self.failing.lock().unwrap() = Some(BootstrapError::new(step, message));
    }

    fn clear_failure(&self) {
        *self.failing.lock().unwrap() = None;
    }
}

impl ProjectBootstrapper for TestBootstrap {
    fn ensure<'a>(
        &'a self,
        project: &'a Path,
    ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(project.to_path_buf());
            if let Some(error) = self.failing.lock().unwrap().clone() {
                return Err(error);
            }
            Ok(BootstrapReport::default())
        })
    }
}

/// Records every published work trigger so tests can assert what reconcile
/// delegated to the orchestrator lane. Its optional queue metrics model a live
/// broker consumer backlog; default is `None` (guard disabled).
#[derive(Default)]
struct RecordingTriggerSink {
    triggers: Mutex<Vec<unicron_core::WorkTrigger>>,
    metrics: Mutex<Option<QueueMetrics>>,
}

impl RecordingTriggerSink {
    fn triggers(&self) -> Vec<unicron_core::WorkTrigger> {
        self.triggers.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.triggers.lock().unwrap().clear();
    }

    fn with_queue_metrics(metrics: QueueMetrics) -> Self {
        Self {
            triggers: Mutex::new(Vec::new()),
            metrics: Mutex::new(Some(metrics)),
        }
    }
}

impl TriggerSink for RecordingTriggerSink {
    fn publish_trigger(&self, trigger: unicron_core::WorkTrigger) {
        self.triggers.lock().unwrap().push(trigger);
    }

    fn queue_metrics(&self) -> BoxFuture<'_, Result<Option<QueueMetrics>, String>> {
        Box::pin(async move { Ok(self.metrics.lock().unwrap().clone()) })
    }
}

/// A bootstrap double that blocks only for one named project (inside the
/// server's bootstrap lock) and records every project it was asked to
/// bootstrap, so tests can stage a deterministic interleaving with project
/// activation.
struct BetaBlockingBootstrap {
    blocked_name: &'static str,
    started: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
    calls: Mutex<Vec<PathBuf>>,
}

impl BetaBlockingBootstrap {
    fn new(blocked_name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            blocked_name,
            started: tokio::sync::Semaphore::new(0),
            release: tokio::sync::Semaphore::new(0),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<PathBuf> {
        self.calls.lock().unwrap().clone()
    }
}

impl ProjectBootstrapper for BetaBlockingBootstrap {
    fn ensure<'a>(
        &'a self,
        project: &'a Path,
    ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(project.to_path_buf());
            if project.file_name().and_then(|name| name.to_str()) == Some(self.blocked_name) {
                self.started.add_permits(1);
                self.release.acquire().await.unwrap().forget();
            }
            Ok(BootstrapReport::default())
        })
    }
}

/// Wraps the board ticket port so `list` can pause mid-pass, letting a test
/// activate another project while reconcile is loading tickets.
struct BlockingListTickets {
    inner: Arc<dyn unicron_server::state::BoardTickets>,
    entered: Arc<tokio::sync::Semaphore>,
    release: Arc<tokio::sync::Semaphore>,
}

impl unicron_server::state::BoardTickets for BlockingListTickets {
    fn save<'a>(
        &'a self,
        ticket: &'a mut unicron_core::Ticket,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        self.inner.save(ticket)
    }

    fn get(
        &self,
        id: unicron_core::TicketId,
    ) -> BoxFuture<'_, Result<Option<unicron_core::Ticket>, unicron_core::StorageError>> {
        self.inner.get(id)
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<unicron_core::Ticket>, unicron_core::StorageError>> {
        Box::pin(async move {
            self.entered.add_permits(1);
            self.release.acquire().await.unwrap().forget();
            self.inner.list().await
        })
    }

    fn earliest_unfinished_ticket_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<Option<unicron_core::Ticket>, unicron_core::StorageError>> {
        self.inner
            .earliest_unfinished_ticket_in_project(project, include_unstamped)
    }

    fn active_unfinished_ticket_ids_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<unicron_core::TicketId>, unicron_core::StorageError>> {
        Box::pin(async move {
            // Block the scoped active-window read so activation can race the
            // reconcile pass while it is loading candidates.
            self.entered.add_permits(1);
            self.release.acquire().await.unwrap().forget();
            self.inner
                .active_unfinished_ticket_ids_in_project(project, include_unstamped, limit)
                .await
        })
    }

    fn blocked_proposal_approval_ticket_ids_in_project<'a>(
        &'a self,
        project: &'a str,
        include_unstamped: bool,
    ) -> BoxFuture<'a, Result<Vec<unicron_core::TicketId>, unicron_core::StorageError>> {
        self.inner
            .blocked_proposal_approval_ticket_ids_in_project(project, include_unstamped)
    }
}

#[derive(Clone)]
struct FinalizationSessionStore {
    inner: Arc<InMemorySessionStore>,
    fail_record_closed: Arc<AtomicBool>,
}

impl unicron_server::state::SessionLedger for FinalizationSessionStore {
    fn record_opened<'a>(
        &'a self,
        handle: &'a SessionHandle,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::SessionStore::record_opened(
            &*self.inner,
            handle,
        ))
    }

    fn record_closed<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        let fail = self.fail_record_closed.swap(false, Ordering::SeqCst);
        Box::pin(async move {
            if fail {
                Err(unicron_core::StorageError::Backend(
                    "injected closure write failure".to_string(),
                ))
            } else {
                unicron_core::SessionStore::record_closed(&*self.inner, session_id).await
            }
        })
    }

    fn mark_closing<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::SessionStore::mark_closing(
            &*self.inner,
            session_id,
        ))
    }

    fn mark_remote_closed<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::SessionStore::mark_remote_closed(
            &*self.inner,
            session_id,
        ))
    }

    fn mark_step_started<'a>(
        &'a self,
        session_id: &'a str,
        at: chrono::DateTime<chrono::Utc>,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::SessionStore::mark_step_started(
            &*self.inner,
            session_id,
            at,
        ))
    }

    fn latest_open_for_ticket_role(
        &self,
        ticket_id: unicron_core::TicketId,
        role: ActorRole,
    ) -> BoxFuture<'_, Result<Option<unicron_core::ports::StoredSession>, unicron_core::StorageError>>
    {
        Box::pin(unicron_core::SessionStore::latest_open_for_ticket_role(
            &*self.inner,
            ticket_id,
            role,
        ))
    }

    fn list_for_ticket(
        &self,
        ticket_id: unicron_core::TicketId,
    ) -> BoxFuture<'_, Result<Vec<SessionHandle>, unicron_core::StorageError>> {
        Box::pin(unicron_core::SessionStore::list_for_ticket(
            &*self.inner,
            ticket_id,
        ))
    }

    fn list_session_records_for_ticket(
        &self,
        ticket_id: unicron_core::TicketId,
    ) -> BoxFuture<'_, Result<Vec<unicron_core::ports::StoredSession>, unicron_core::StorageError>>
    {
        Box::pin(unicron_core::SessionStore::list_session_records_for_ticket(
            &*self.inner,
            ticket_id,
        ))
    }
}

#[derive(Clone)]
struct FinalizationGateway {
    inner: Arc<InMemorySessionGateway>,
    close_failures: Arc<AtomicUsize>,
    close_calls: Arc<AtomicUsize>,
}

impl unicron_server::state::AgentSessions for FinalizationGateway {
    fn open(
        &self,
        request: unicron_core::SessionRequest,
    ) -> BoxFuture<'_, Result<SessionHandle, unicron_core::GatewayError>> {
        Box::pin(unicron_core::SessionGateway::open(&*self.inner, request))
    }

    fn send_prompt<'a>(
        &'a self,
        session_id: &'a str,
        prompt: String,
    ) -> BoxFuture<'a, Result<(), unicron_core::GatewayError>> {
        Box::pin(unicron_core::SessionGateway::send_prompt(
            &*self.inner,
            session_id,
            prompt,
        ))
    }

    fn close<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), unicron_core::GatewayError>> {
        let call = self.close_calls.fetch_add(1, Ordering::SeqCst);
        let failures = self.close_failures.load(Ordering::SeqCst);
        if call < failures {
            return Box::pin(async {
                Err(unicron_core::GatewayError::Backend(
                    "injected DELETE failure".to_string(),
                ))
            });
        }
        Box::pin(unicron_core::SessionGateway::close(
            &*self.inner,
            session_id,
        ))
    }
}

/// A router + the typed stores the tests need to seed/inspect.
struct TestApp {
    router: axum::Router,
    services: AppServices,
    transcripts: Arc<InMemoryTranscriptStore>,
    bootstrap: Arc<TestBootstrap>,
}

fn test_app(project: &Path) -> TestApp {
    test_app_with_client(project, "http://127.0.0.1:1")
}

fn test_app_with_client(project: &Path, base_url: &str) -> TestApp {
    project_app(Some(project.to_path_buf()), None, base_url).0
}

/// The harness with explicit project wiring (create-projects-on-volume):
/// `binding` is the live project handle's initial value (`None` = unbound,
/// the create-project flow's starting state), `projects_root` where
/// `create_project` builds. Returns the factory-state store so tests can
/// assert the persisted binding.
fn project_app(
    binding: Option<PathBuf>,
    projects_root: Option<PathBuf>,
    base_url: &str,
) -> (TestApp, Arc<InMemoryFactoryStateStore>) {
    project_app_with_host_tools(
        binding,
        projects_root,
        base_url,
        Arc::new(unicron_server::hosttools::DirectHostToolBackend::new()),
    )
}

fn project_app_with_host_tools(
    binding: Option<PathBuf>,
    projects_root: Option<PathBuf>,
    base_url: &str,
    host_tools: Arc<dyn unicron_server::hosttools::HostToolBackend>,
) -> (TestApp, Arc<InMemoryFactoryStateStore>) {
    let transcripts = Arc::new(InMemoryTranscriptStore::new());
    let factory_state = Arc::new(InMemoryFactoryStateStore::new());
    let bootstrap = Arc::new(TestBootstrap::default());
    let project_bootstrapper: unicron_server::bootstrap::SharedProjectBootstrapper =
        bootstrap.clone();
    let services = AppServices {
        tickets: Arc::new(InMemoryTicketRepository::new()),
        human_actions: Default::default(),
        sessions: Arc::new(InMemorySessionGateway::new()),
        session_store: Arc::new(InMemorySessionStore::new()),
        transcripts: transcripts.clone(),
        escalations: Arc::new(InMemoryEscalationStore::new()),
        factory_state: factory_state.clone(),
        fanout: InMemoryFanout::shared(64),
        client: Arc::new(OpenCodeClient::new(base_url).expect("client with unreachable endpoint")),
        registry: unicron_server::state::SessionRegistry::new(),
        project: ProjectHandle::new(binding.clone()),
        // The boot binding is the same resolved value: the harness boots
        // bound exactly as `real::start` would (design D4).
        boot_binding: binding.clone(),
        binding_lock: Default::default(),
        projects_root,
        triggers: None,
        project_bootstrapper,
        bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        prd_proof_verifier: Some(Arc::new(unicron_server::prd::StructuralPrdProofVerifier)),
        best_practices_library: None,
        active_ticket_limit: 3,
        terminal_env_override: Some(false),
        terminal_allowed_hosts: Vec::new(),
        host_tools,
    };
    let router = build_router(services.clone());
    (
        TestApp {
            router,
            services,
            transcripts,
            bootstrap,
        },
        factory_state,
    )
}

/// A factory project fixture: one OpenSpec change with a proposal and a
/// supplemental doc, one change with no proposal.
fn write_project(dir: &Path) {
    let prepared = dir.join("openspec/changes/add-dashboard");
    std::fs::create_dir_all(&prepared).unwrap();
    std::fs::write(
        prepared.join("proposal.md"),
        "# Proposal\n\nINVEST-format proposal body\n",
    )
    .unwrap();
    std::fs::write(prepared.join("design.md"), "## Design\n\nthe design\n").unwrap();
    std::fs::write(
        prepared.join("verification-plan.json"),
        r#"{
            "unit": {
                "command": "cargo test --lib",
                "runnable": true,
                "evidence": "unit tests run in the execution environment",
                "test_paths": ["tests/unit.rs"]
            },
            "integration": {
                "command": "cargo test --test api",
                "runnable": true,
                "evidence": "integration tests run in the execution environment",
                "test_paths": ["tests/api.rs"]
            },
            "environment": "execution environment probed: toolchain available"
        }"#,
    )
    .unwrap();
    std::fs::write(
        prepared.join("environment-preflight.json"),
        r#"{
            "schema": 1,
            "environment": "execution environment probed: rust toolchain runnable",
            "tools": [
                {"name": "cargo", "available": true, "path": "/usr/bin/cargo",
                 "version": "1.97.0", "probe_command": "cargo --version",
                 "exit_code": 0, "probe_output": "cargo 1.97.0"}
            ],
            "missing_required": []
        }"#,
    )
    .unwrap();

    let empty = dir.join("openspec/changes/empty-change");
    std::fs::create_dir_all(&empty).unwrap();
}

async fn get(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let response = app
        .router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body)
            .unwrap_or(Value::String(String::from_utf8_lossy(&body).into_owned()))
    };
    (status, value)
}

async fn post(app: &TestApp, uri: &str, body: Value) -> (StatusCode, Value) {
    post_with_bearer(app, uri, body, None).await
}

async fn post_with_bearer(
    app: &TestApp,
    uri: &str,
    body: Value,
    bearer: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(bearer) = bearer {
        builder = builder.header("authorization", format!("Bearer {bearer}"));
    }
    let response = app
        .router
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, value)
}

fn tmp_project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    write_project(dir.path());
    let path = dir.path().to_path_buf();
    (dir, path)
}

/// A raw GET for non-JSON endpoints (the served OpenSpec files): status,
/// content type, and body bytes.
async fn get_raw(app: &TestApp, uri: &str) -> (StatusCode, Option<String>, Vec<u8>) {
    let response = app
        .router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let content_type = response
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_string());
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, content_type, bytes.to_vec())
}

#[tokio::test]
async fn the_factory_rule_document_is_served_over_http() {
    let (_dir, project) = tmp_project();
    std::fs::write(
        project.join("openspec/config.yaml"),
        "context: |\n  The factory requires an approved proposal.\n",
    )
    .unwrap();
    let app = test_app(&project);

    let (status, content_type, body) = get_raw(&app, "/api/files/openspec/config.yaml").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type.as_deref(), Some("application/yaml"));
    assert!(String::from_utf8_lossy(&body).contains("approved proposal"));
}

#[tokio::test]
async fn nested_openspec_documents_are_served() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (status, content_type, body) = get_raw(
        &app,
        "/api/files/openspec/changes/add-dashboard/proposal.md",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        content_type.as_deref(),
        Some("text/markdown; charset=utf-8")
    );
    assert!(String::from_utf8_lossy(&body).contains("INVEST-format"));
}

#[tokio::test]
async fn paths_outside_openspec_are_refused() {
    let (_dir, project) = tmp_project();
    std::fs::write(project.join("secret.txt"), "not for the board").unwrap();
    let app = test_app(&project);

    for uri in [
        // Raw traversal segments…
        "/api/files/openspec/../secret.txt",
        // …percent-encoded traversal…
        "/api/files/openspec/%2e%2e/secret.txt",
        // …and a path that only looks like it stays inside.
        "/api/files/openspec/changes/../config.yaml",
    ] {
        let (status, _content_type, body) = get_raw(&app, uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(
            !String::from_utf8_lossy(&body).contains("not for the board"),
            "{uri} must not leak file content"
        );
    }
}

#[tokio::test]
async fn missing_openspec_files_are_404() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (status, _content_type, _body) = get_raw(&app, "/api/files/openspec/nope.yaml").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[cfg(unix)]
#[tokio::test]
async fn openspec_symlinks_outside_the_project_are_refused() {
    let (_dir, project) = tmp_project();
    std::fs::write(project.join("secret.txt"), "not for the board").unwrap();
    std::os::unix::fs::symlink(
        project.join("secret.txt"),
        project.join("openspec/link.txt"),
    )
    .unwrap();
    let app = test_app(&project);

    let (status, _, body) = get_raw(&app, "/api/files/openspec/link.txt").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!String::from_utf8_lossy(&body).contains("not for the board"));
}

#[tokio::test]
async fn health_and_empty_board() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (status, body) = get(&app, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!("ok"));

    let (status, body) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["tickets"], json!([]));
}

#[tokio::test]
async fn create_raw_idea_and_gate_refusal_payload() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    // A raw idea starts in `idea` with no proposal.
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "  shiny idea  "})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["status"], "idea");
    assert_eq!(ticket["title"], "shiny idea");
    assert_eq!(ticket["has_proposal"], false);
    let id = ticket["id"].as_str().unwrap().to_string();

    // Advancing a raw idea to its lifecycle successor `ux_researcher` is
    // refused by the proposal gate — the refusal payload is the API contract
    // (gate + unmet criteria).
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/advance"),
        json!({"to": "ux_researcher"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "gate_refused");
    assert_eq!(refusal["gate"], "proposal");
    assert!(
        refusal["unmet_criteria"]
            .as_array()
            .is_some_and(|c| !c.is_empty()),
        "{refusal}"
    );

    // Illegal transitions name from/to and the allowed targets.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/advance"),
        json!({"to": "done"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "illegal_transition");
    assert_eq!(refusal["from"], "idea");
    assert_eq!(refusal["to"], "done");
    assert_eq!(refusal["allowed"], json!(["ux_researcher"]));

    // Unknown statuses are a 400.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/advance"),
        json!({"to": "sideways"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "invalid_status");

    // The refusal did not move the ticket.
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(board["tickets"][0]["status"], "idea");
}

#[tokio::test]
async fn board_marks_ticket_active_while_server_side_work_runs() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "lifecycle work"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id = ticket["id"].as_str().unwrap().to_string();
    let ticket_id = id.parse().expect("ticket uuid");

    // No generating session exists, but the ticket has server-side lifecycle
    // work in progress (the final-status window where it looks stuck).
    assert!(app.services.registry.set_ticket_working(ticket_id, true));
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(board["tickets"][0]["id"], id);
    assert_eq!(
        board["tickets"][0]["active"], true,
        "working ticket must carry the active-work indicator: {board}"
    );

    assert!(app.services.registry.set_ticket_working(ticket_id, false));
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(board["tickets"][0]["active"], false, "{board}");
}

#[tokio::test]
async fn create_from_openspec_change_with_docs() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    // The change's proposal is on disk: the ticket starts `proposed`.
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "add dashboard", "change_id": "add-dashboard"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["status"], "proposed");
    assert_eq!(ticket["has_proposal"], true);
    assert_eq!(ticket["change_id"], "add-dashboard");
    let id = ticket["id"].as_str().unwrap().to_string();

    // Drill-down: proposal read from disk + supplemental docs.
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["proposal"]["name"], "proposal.md");
    assert!(
        detail["proposal"]["content"]
            .as_str()
            .is_some_and(|c| c.contains("INVEST-format proposal body")),
        "{detail}"
    );
    assert_eq!(detail["proposal_missing"], false);
    let docs = detail["supplemental_docs"].as_array().unwrap();
    assert_eq!(docs.len(), 1, "{detail}");
    assert_eq!(docs[0]["name"], "design.md");
    assert_eq!(
        detail["verification_plan"]["unit"]["command"], "cargo test --lib",
        "{detail}"
    );
    assert_eq!(detail["verification_plan"]["unit"]["runnable"], true);
    assert_eq!(
        detail["verification_plan"]["integration"]["test_paths"],
        json!(["tests/api.rs"])
    );
    assert!(
        detail["verification_plan"]["environment"]
            .as_str()
            .is_some_and(|environment| !environment.is_empty()),
        "{detail}"
    );

    // A change without a proposal on disk starts `idea` with the
    // missing-proposal state.
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "empty change", "change_id": "empty-change"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["status"], "idea");
    let id = ticket["id"].as_str().unwrap().to_string();
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["proposal_missing"], true, "{detail}");
    assert!(detail["proposal"].is_null(), "{detail}");

    // Path traversal in the change id is rejected.
    let (status, refusal) = post(
        &app,
        "/api/tickets",
        json!({"title": "evil", "change_id": "../evil"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "invalid_input");
}

/// The JSON API takes the guided intake as arrays (the form path sends raw
/// text and the server splits it); normalization — trim, empty-drop,
/// all-empty ⇒ no intake — happens server-side (design D1). The drill-down
/// exposes the intake (task 2.3).
#[tokio::test]
async fn create_with_intake_persists_it_and_the_detail_exposes_it() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({
            "title": "guided idea",
            "intake": {
                "goal": "  ship the cookie login  ",
                "constraints": ["keep the old URL working", "   "],
                "acceptance": ["login survives a restart"]
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    // No change id given: the server derives and reserves one from the title.
    assert_eq!(ticket["change_id"], "guided-idea", "{ticket}");
    assert_eq!(ticket["status"], "idea");
    let id = ticket["id"].as_str().unwrap().to_string();

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["intake"]["goal"], "ship the cookie login");
    assert_eq!(
        detail["intake"]["constraints"],
        json!(["keep the old URL working"]),
        "entries are trimmed and empties dropped"
    );
    assert_eq!(
        detail["intake"]["acceptance"],
        json!(["login survives a restart"])
    );
}

/// No change id: the title slugifies into a reserved change — the ticket
/// stays in `idea` with the link present and no proposal anywhere (design
/// D2), and the id de-collides with `-2` suffixes against the changes
/// directory and the ids other tickets already link.
#[tokio::test]
async fn empty_change_id_derives_a_reserved_change_link() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "  Ship the Cookie Login! "}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["status"], "idea");
    assert_eq!(ticket["change_id"], "ship-the-cookie-login");
    assert_eq!(ticket["has_proposal"], false);
    let id = ticket["id"].as_str().unwrap().to_string();

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["change_id"], "ship-the-cookie-login");
    assert_eq!(detail["proposal_missing"], true, "{detail}");
    assert!(detail["proposal"].is_null(), "{detail}");

    // Directory collision: the fixture's `add-dashboard` change exists on
    // disk, so the derived id moves aside instead of adopting its proposal.
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "Add Dashboard"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["change_id"], "add-dashboard-2", "{ticket}");
    assert_eq!(
        ticket["status"], "idea",
        "the reserved link carries no proposal"
    );

    // Linked-ticket collision: the first ticket links ship-the-cookie-login.
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "ship the cookie login"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["change_id"], "ship-the-cookie-login-2", "{ticket}");

    // No intake given: the detail carries none.
    let id = ticket["id"].as_str().unwrap();
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert!(detail["intake"].is_null(), "{detail}");
}

/// An explicit change id skips derivation entirely and keeps today's
/// behavior byte-for-byte: no de-collision, unchanged validation, and the
/// proposal-on-disk → `proposed` path.
#[tokio::test]
async fn explicit_change_ids_skip_derivation() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    // The title would derive `add-dashboard-2` (the directory is taken); the
    // explicit id wins and is kept verbatim.
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "add dashboard", "change_id": "explicit-id"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["change_id"], "explicit-id", "{ticket}");
    assert_eq!(
        ticket["status"], "idea",
        "no directory: reserved link, no proposal"
    );

    // An explicit id whose change has its proposal on disk still starts
    // `proposed` — no de-collision, no derivation.
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "add dashboard", "change_id": "add-dashboard"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["change_id"], "add-dashboard");
    assert_eq!(ticket["status"], "proposed");

    // Explicit ids are still validated.
    let (status, refusal) = post(
        &app,
        "/api/tickets",
        json!({"title": "evil", "change_id": "../evil"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "invalid_input");
}

/// The dashboard island posts the create server function's args
/// form-urlencoded (leptos' `PostUrl` default): the intake textareas arrive
/// as raw multi-line text and the server splits them one entry per line.
///
/// The leptos route handler runs on tokio's multi-threaded runtime (the
/// shell's context closure `block_in_place`s — serve.rs); the test mirrors
/// that flavor so the server-function path can be exercised in-process.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn the_create_server_function_parses_the_form_path_with_intake() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    // serde_qs (the server-function form codec) percent-decodes; no
    // `+`-as-space shortcuts.
    let body = "title=Form%20Idea&goal=ship%20the%20cookie%20login\
                &constraints=keep%20the%20old%20URL%20working%0A%0Aone%20deliverable%0A\
                &acceptance=login%20survives%20a%20restart";
    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/fn/create_ticket")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let summary: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    // No change id field: the id derives from the title.
    assert_eq!(summary["change_id"], "form-idea", "{summary}");
    assert_eq!(summary["status"], "idea", "{summary}");

    // The raw text was split on newlines server-side; empty lines dropped.
    let id = summary["id"].as_str().unwrap();
    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["intake"]["goal"], "ship the cookie login");
    assert_eq!(
        detail["intake"]["constraints"],
        json!(["keep the old URL working", "one deliverable"]),
        "{detail}"
    );
    assert_eq!(
        detail["intake"]["acceptance"],
        json!(["login survives a restart"])
    );
}

#[tokio::test]
async fn ticket_not_found_is_404() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (status, body) = get(&app, "/api/tickets/00000000-0000-0000-0000-000000000000").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "ticket_not_found");
}

#[tokio::test]
async fn escalate_and_resume_move_the_ticket() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "stuck work"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();

    // Escalate: the ticket moves to blocked with the case + reason.
    let (status, blocked) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({"case": "failing_tests", "reason": "suite red on main", "evidence": ["test.log"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");
    assert_eq!(blocked["status"], "blocked");
    assert_eq!(blocked["blocked"]["case"], "failing_tests");
    assert_eq!(blocked["blocked"]["case_label"], "failing tests");
    assert_eq!(blocked["blocked"]["prior_status"], "idea");
    assert_eq!(blocked["blocked"]["reason"], "suite red on main");

    // Escalating again is refused (already blocked).
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({"case": "failing_tests", "reason": "again"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "invalid_state");

    // Unknown case is a 400.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({"case": "vibes", "reason": "off"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "invalid_case");

    // Resume returns the ticket to its prior status.
    let (status, resumed) = post(&app, &format!("/api/tickets/{id}/resume"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["status"], "idea");
    assert!(resumed["blocked"].is_null(), "{resumed}");

    // Resuming a flowing ticket is refused.
    let (status, refusal) = post(&app, &format!("/api/tickets/{id}/resume"), json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "invalid_state");
}

/// Deterministic host-tool backend for approval endpoint tests: records
/// install requests and accepts only the configured password.
struct FakeHostTools {
    installs: Mutex<Vec<(String, Option<String>)>>,
    password: String,
}

impl FakeHostTools {
    fn new(password: &str) -> Arc<Self> {
        Arc::new(Self {
            installs: Mutex::new(Vec::new()),
            password: password.to_string(),
        })
    }

    fn installs(&self) -> Vec<(String, Option<String>)> {
        self.installs.lock().unwrap().clone()
    }
}

impl unicron_server::hosttools::HostToolBackend for FakeHostTools {
    fn probe<'a>(
        &'a self,
        tool: &'a str,
    ) -> BoxFuture<'a, Result<unicron_server::hosttools::HostProbe, String>> {
        Box::pin(async move {
            Ok(unicron_server::hosttools::HostProbe {
                tool: tool.to_string(),
                available: false,
                path: None,
                path_maps: None,
                plan: Some(unicron_core::HostToolInstallRequest {
                    tool: tool.to_string(),
                    package_manager: "apt-get".to_string(),
                    packages: vec![tool.to_string()],
                    install_command: format!(
                        "sudo apt-get install -y --no-install-recommends {tool}"
                    ),
                    requires_approval: true,
                    sudo_required: true,
                    reason: None,
                }),
            })
        })
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        _args: Vec<String>,
        _cwd: PathBuf,
    ) -> BoxFuture<'a, Result<unicron_server::hosttools::HostRunResult, String>> {
        Box::pin(async move { Err(format!("unexpected run of {tool} in approval test")) })
    }

    fn install<'a>(
        &'a self,
        tool: &'a str,
        password: Option<&'a str>,
    ) -> BoxFuture<'a, Result<unicron_server::hosttools::HostInstallResult, String>> {
        Box::pin(async move {
            self.installs
                .lock()
                .unwrap()
                .push((tool.to_string(), password.map(str::to_string)));
            let accepted = password == Some(self.password.as_str());
            Ok(unicron_server::hosttools::HostInstallResult {
                tool: tool.to_string(),
                success: accepted,
                output: if accepted {
                    "Setting up zip ...".to_string()
                } else {
                    "Sorry, try again.".to_string()
                },
                message: if accepted {
                    "installed host tool `zip`".to_string()
                } else if password.is_none() {
                    "sudo credentials are required".to_string()
                } else {
                    "sudo authentication failed".to_string()
                },
                available: accepted,
                plan: None,
                credentials_required: !accepted && password.is_none(),
            })
        })
    }
}

/// Scripted host-tool backend for multi-tool approval tests: records every
/// install call and returns a configured outcome per tool.
#[derive(Clone)]
enum ScriptedInstallOutcome {
    Success {
        message: String,
        output: String,
    },
    Failure {
        message: String,
        output: String,
        credentials_required: bool,
    },
    Error(String),
}

impl ScriptedInstallOutcome {
    fn success(message: &str, output: &str) -> Self {
        Self::Success {
            message: message.to_string(),
            output: output.to_string(),
        }
    }

    fn failure(message: &str, output: &str, credentials_required: bool) -> Self {
        Self::Failure {
            message: message.to_string(),
            output: output.to_string(),
            credentials_required,
        }
    }
}

struct ScriptedHostTools {
    installs: Mutex<Vec<(String, Option<String>)>>,
    outcomes: std::collections::HashMap<String, ScriptedInstallOutcome>,
}

impl ScriptedHostTools {
    fn new(outcomes: Vec<(&str, ScriptedInstallOutcome)>) -> Arc<Self> {
        Arc::new(Self {
            installs: Mutex::new(Vec::new()),
            outcomes: outcomes
                .into_iter()
                .map(|(tool, outcome)| (tool.to_string(), outcome))
                .collect(),
        })
    }

    fn installs(&self) -> Vec<(String, Option<String>)> {
        self.installs.lock().unwrap().clone()
    }
}

impl unicron_server::hosttools::HostToolBackend for ScriptedHostTools {
    fn probe<'a>(
        &'a self,
        tool: &'a str,
    ) -> BoxFuture<'a, Result<unicron_server::hosttools::HostProbe, String>> {
        Box::pin(async move { Err(format!("unexpected probe of {tool} in approval test")) })
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        _args: Vec<String>,
        _cwd: PathBuf,
    ) -> BoxFuture<'a, Result<unicron_server::hosttools::HostRunResult, String>> {
        Box::pin(async move { Err(format!("unexpected run of {tool} in approval test")) })
    }

    fn install<'a>(
        &'a self,
        tool: &'a str,
        password: Option<&'a str>,
    ) -> BoxFuture<'a, Result<unicron_server::hosttools::HostInstallResult, String>> {
        Box::pin(async move {
            self.installs
                .lock()
                .unwrap()
                .push((tool.to_string(), password.map(str::to_string)));
            let outcome = self.outcomes.get(tool).cloned().unwrap_or_else(|| {
                ScriptedInstallOutcome::Error(format!(
                    "unexpected install of `{tool}` in approval test"
                ))
            });
            match outcome {
                ScriptedInstallOutcome::Success { message, output } => {
                    Ok(unicron_server::hosttools::HostInstallResult {
                        tool: tool.to_string(),
                        success: true,
                        output,
                        message,
                        available: true,
                        plan: None,
                        credentials_required: false,
                    })
                }
                ScriptedInstallOutcome::Failure {
                    message,
                    output,
                    credentials_required,
                } => Ok(unicron_server::hosttools::HostInstallResult {
                    tool: tool.to_string(),
                    success: false,
                    output,
                    message,
                    available: false,
                    plan: None,
                    credentials_required,
                }),
                ScriptedInstallOutcome::Error(message) => Err(message),
            }
        })
    }
}

#[tokio::test]
async fn host_tool_installation_approval_uses_password_once_and_resumes() {
    let (_dir, project) = tmp_project();
    let backend = FakeHostTools::new("s3cr3t-pass");
    let (app, _) = project_app_with_host_tools(
        Some(project.clone()),
        None,
        "http://127.0.0.1:1",
        backend.clone(),
    );
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "needs zip"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let host_tool = json!({
        "tool": "zip",
        "package_manager": "apt-get",
        "packages": ["zip"],
        "install_command": "sudo apt-get install -y --no-install-recommends zip",
        "requires_approval": true,
        "sudo_required": true,
    });
    let (status, blocked) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({
            "case": "host_tool_installation",
            "reason": "host tool `zip` requires installation approval",
            "evidence": ["host-tool:zip"],
            "host_tool": host_tool,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");
    assert_eq!(blocked["status"], "blocked");
    assert_eq!(blocked["blocked"]["case"], "host_tool_installation");
    assert_eq!(blocked["blocked"]["host_tool"]["tool"], "zip");
    assert_eq!(
        blocked["blocked"]["host_tool"]["install_command"],
        "sudo apt-get install -y --no-install-recommends zip"
    );
    // The legacy request also appears as one planned item in the summarized
    // list so the board renders the list shape.
    assert_eq!(blocked["blocked"]["host_tools"][0]["tool"], "zip");
    assert_eq!(blocked["blocked"]["host_tools"][0]["plan"]["tool"], "zip");

    // A missing password fails (or asks for credentials) and leaves the
    // ticket blocked; the response never contains a password.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/host-tool/approve"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "sudo_credentials_required");
    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["status"], "blocked");
    assert_eq!(detail["blocked"]["host_tool"]["tool"], "zip");

    // A wrong password keeps the ticket blocked too.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/host-tool/approve"),
        json!({"sudo_password": "wrong-pass"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "host_tool_install_failed");
    assert!(!refusal.to_string().contains("wrong-pass"), "{refusal}");
    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["status"], "blocked");

    // The right password installs once and resumes the ticket to its prior
    // status; no persisted state or event contains the credential.
    let (status, resumed) = post(
        &app,
        &format!("/api/tickets/{id}/host-tool/approve"),
        json!({"sudo_password": "s3cr3t-pass", "approved_by": "operator"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["status"], "idea");
    assert!(resumed["blocked"].is_null(), "{resumed}");
    assert_eq!(
        backend.installs(),
        vec![
            ("zip".to_string(), None),
            ("zip".to_string(), Some("wrong-pass".to_string())),
            ("zip".to_string(), Some("s3cr3t-pass".to_string())),
        ]
    );
    let stored = app
        .services
        .tickets
        .get(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let serialized = serde_json::to_string(&stored).unwrap();
    assert!(!serialized.contains("s3cr3t-pass"), "{serialized}");
    assert!(!serialized.contains("wrong-pass"), "{serialized}");
    assert!(
        stored
            .events
            .iter()
            .any(|event| event.kind.name() == "escalation_resolved"),
        "resume event missing"
    );

    // Approving a ticket that is not blocked on host tool installation is
    // refused cleanly.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/host-tool/approve"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "invalid_state");
}

fn host_tool_plan(tool: &str, sudo_required: bool) -> Value {
    json!({
        "tool": tool,
        "package_manager": "apt-get",
        "packages": [tool],
        "install_command": format!(
            "{}apt-get install -y --no-install-recommends {tool}",
            if sudo_required { "sudo " } else { "" }
        ),
        "requires_approval": true,
        "sudo_required": sudo_required,
    })
}

#[tokio::test]
async fn host_tool_approval_installs_planned_tools_in_order_and_resumes() {
    let (_dir, project) = tmp_project();
    let backend = ScriptedHostTools::new(vec![
        (
            "zip",
            ScriptedInstallOutcome::success("installed host tool `zip`", "Setting up zip ..."),
        ),
        (
            "tar",
            ScriptedInstallOutcome::success("installed host tool `tar`", "Setting up tar ..."),
        ),
    ]);
    let (app, _) =
        project_app_with_host_tools(Some(project), None, "http://127.0.0.1:1", backend.clone());
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "needs zip and tar"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let host_tools = json!([
        {"tool": "zip", "plan": host_tool_plan("zip", true)},
        {"tool": "tar", "plan": host_tool_plan("tar", true)}
    ]);
    let (status, blocked) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({
            "case": "host_tool_installation",
            "reason": "missing host tools `zip` and `tar` request permission to install on the host",
            "evidence": ["host-tool:zip", "host-tool:tar"],
            "host_tools": host_tools,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");
    assert_eq!(blocked["status"], "blocked");
    let items = blocked["blocked"]["host_tools"]
        .as_array()
        .expect("host_tools list");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["tool"], "zip");
    assert_eq!(items[0]["plan"]["package_manager"], "apt-get");
    assert_eq!(
        items[0]["plan"]["install_command"],
        "sudo apt-get install -y --no-install-recommends zip"
    );
    assert_eq!(items[1]["tool"], "tar");
    assert!(blocked["blocked"]["host_tool"].is_null(), "{blocked}");

    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["blocked"]["host_tools"].as_array().unwrap().len(), 2);
    assert_eq!(detail["blocked"]["host_tools"][1]["tool"], "tar");

    let (status, resumed) = post(
        &app,
        &format!("/api/tickets/{id}/host-tool/approve"),
        json!({"sudo_password": "batch-secret", "approved_by": "operator"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["status"], "idea");
    assert!(resumed["blocked"].is_null(), "{resumed}");
    assert_eq!(
        backend.installs(),
        vec![
            ("zip".to_string(), Some("batch-secret".to_string())),
            ("tar".to_string(), Some("batch-secret".to_string())),
        ]
    );
    let stored = app
        .services
        .tickets
        .get(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let serialized = serde_json::to_string(&stored).unwrap();
    assert!(!serialized.contains("batch-secret"), "{serialized}");
    assert!(!resumed.to_string().contains("batch-secret"), "{resumed}");
}

#[tokio::test]
async fn host_tool_approval_collects_batch_failures_and_prefers_credentials_code() {
    let (_dir, project) = tmp_project();
    let backend = ScriptedHostTools::new(vec![
        (
            "zip",
            ScriptedInstallOutcome::success("installed host tool `zip`", ""),
        ),
        (
            "tar",
            ScriptedInstallOutcome::failure(
                "sudo credentials are required to install host tool `tar`",
                "sudo: a password is required",
                true,
            ),
        ),
        (
            "fd",
            ScriptedInstallOutcome::failure(
                "failed to install host tool `fd`",
                "package `fd` was not found",
                false,
            ),
        ),
    ]);
    let (app, _) =
        project_app_with_host_tools(Some(project), None, "http://127.0.0.1:1", backend.clone());
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "needs three tools"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let (status, blocked) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({
            "case": "host_tool_installation",
            "reason": "missing host tools request permission to install on the host",
            "host_tools": [
                {"tool": "zip", "plan": host_tool_plan("zip", true)},
                {"tool": "tar", "plan": host_tool_plan("tar", true)},
                {"tool": "fd", "plan": host_tool_plan("fd", true)}
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");

    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/host-tool/approve"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "sudo_credentials_required");
    let message = refusal["message"].as_str().unwrap();
    assert!(message.contains("`tar`"), "{refusal}");
    assert!(
        message.contains("sudo credentials are required"),
        "{refusal}"
    );
    assert!(message.contains("`fd`"), "{refusal}");
    assert!(message.contains("package `fd` was not found"), "{refusal}");
    assert_eq!(
        backend.installs(),
        vec![
            ("zip".to_string(), None),
            ("tar".to_string(), None),
            ("fd".to_string(), None),
        ]
    );
    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["status"], "blocked");
    assert_eq!(detail["blocked"]["host_tools"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn host_tool_approval_redacts_batch_password_and_never_persists_it() {
    let (_dir, project) = tmp_project();
    let secret = "batch-secret";
    let backend = ScriptedHostTools::new(vec![
        (
            "zip",
            ScriptedInstallOutcome::failure(
                &format!("installing `zip` failed because {secret} was rejected"),
                &format!("sudo: {secret} rejected"),
                false,
            ),
        ),
        (
            "tar",
            ScriptedInstallOutcome::success("installed host tool `tar`", "Setting up tar ..."),
        ),
    ]);
    let (app, _) =
        project_app_with_host_tools(Some(project), None, "http://127.0.0.1:1", backend.clone());
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "needs zip and tar"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let (status, blocked) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({
            "case": "host_tool_installation",
            "reason": "missing host tools request permission to install on the host",
            "host_tools": [
                {"tool": "zip", "plan": host_tool_plan("zip", true)},
                {"tool": "tar", "plan": host_tool_plan("tar", true)}
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");

    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/host-tool/approve"),
        json!({"sudo_password": secret}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "host_tool_install_failed");
    let message = refusal["message"].as_str().unwrap();
    assert!(message.contains("`zip`"), "{refusal}");
    assert!(message.contains("[redacted]"), "{refusal}");
    assert!(message.contains("sudo: [redacted] rejected"), "{refusal}");
    assert!(!refusal.to_string().contains(secret), "{refusal}");
    assert_eq!(
        backend.installs(),
        vec![
            ("zip".to_string(), Some(secret.to_string())),
            ("tar".to_string(), Some(secret.to_string())),
        ]
    );
    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["status"], "blocked");
    assert!(!detail.to_string().contains(secret));
    let stored = app
        .services
        .tickets
        .get(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let serialized = serde_json::to_string(&stored).unwrap();
    assert!(!serialized.contains(secret), "{serialized}");
}

#[tokio::test]
async fn host_tool_approval_manual_only_requires_manual_install_and_stays_blocked() {
    let (_dir, project) = tmp_project();
    let backend = ScriptedHostTools::new(Vec::new());
    let (app, _) =
        project_app_with_host_tools(Some(project), None, "http://127.0.0.1:1", backend.clone());
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "needs manual tools"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let guidance = "install `ripgrep` manually or provide it on the host PATH";
    let fd_guidance = "cargo install fd-find on the host";
    let (status, blocked) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({
            "case": "host_tool_installation",
            "reason": "missing host tools request permission to install on the host",
            "host_tools": [
                {"tool": "ripgrep", "manual_guidance": guidance},
                {"tool": "fd", "manual_guidance": fd_guidance}
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");
    assert_eq!(
        blocked["blocked"]["host_tools"].as_array().unwrap().len(),
        2
    );

    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/host-tool/approve"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "manual_install_required");
    let message = refusal["message"].as_str().unwrap();
    assert!(message.contains("ripgrep"), "{refusal}");
    assert!(message.contains(guidance), "{refusal}");
    assert!(message.contains("fd"), "{refusal}");
    assert!(message.contains(fd_guidance), "{refusal}");
    assert!(backend.installs().is_empty());

    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["status"], "blocked");
    let items = detail["blocked"]["host_tools"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["tool"], "ripgrep");
    assert_eq!(items[0]["manual_guidance"], guidance);
    assert!(items[0]["plan"].is_null(), "{detail}");
    assert_eq!(items[1]["tool"], "fd");
    assert_eq!(items[1]["manual_guidance"], fd_guidance);
}

#[tokio::test]
async fn host_tool_approval_mixed_list_installs_plans_and_keeps_remaining_manual_items() {
    let (_dir, project) = tmp_project();
    let secret = "mixed-secret";
    let backend = ScriptedHostTools::new(vec![(
        "zip",
        ScriptedInstallOutcome::success("installed host tool `zip`", "Setting up zip ..."),
    )]);
    let (app, _) =
        project_app_with_host_tools(Some(project), None, "http://127.0.0.1:1", backend.clone());
    let (_, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "needs zip and ripgrep"}),
    )
    .await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let guidance = "install `ripgrep` manually or provide it on the host PATH";
    let (status, blocked) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({
            "case": "host_tool_installation",
            "reason": "missing host tools `zip` and `ripgrep` request permission to install on the host",
            "host_tools": [
                {"tool": "zip", "plan": host_tool_plan("zip", true)},
                {"tool": "ripgrep", "manual_guidance": guidance}
            ],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");

    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/host-tool/approve"),
        json!({"sudo_password": secret}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "manual_install_required");
    let message = refusal["message"].as_str().unwrap();
    assert!(message.contains("ripgrep"), "{refusal}");
    assert!(message.contains(guidance), "{refusal}");
    assert!(!refusal.to_string().contains(secret), "{refusal}");
    assert_eq!(
        backend.installs(),
        vec![("zip".to_string(), Some(secret.to_string()))]
    );

    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["status"], "blocked");
    assert_eq!(detail["blocked"]["case"], "host_tool_installation");
    assert_eq!(detail["blocked"]["prior_status"], "idea");
    assert!(detail["blocked"]["host_tool"].is_null(), "{detail}");
    let items = detail["blocked"]["host_tools"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["tool"], "ripgrep");
    assert_eq!(items[0]["manual_guidance"], guidance);
    assert!(items[0]["plan"].is_null(), "{detail}");
    let reason = detail["blocked"]["reason"].as_str().unwrap();
    assert!(reason.contains("ripgrep"), "{detail}");
    assert!(reason.contains(guidance), "{detail}");
    assert!(!detail.to_string().contains(secret));

    let stored = app
        .services
        .tickets
        .get(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let serialized = serde_json::to_string(&stored).unwrap();
    assert!(!serialized.contains(secret), "{serialized}");
}

#[tokio::test]
async fn session_lifecycle_and_transcript_link_check() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "with sessions"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();

    // Open a session: the default role for `idea` is planner.
    let (status, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "{session}");
    assert_eq!(session["role"], "planner");
    assert_eq!(session["closed"], false);
    let session_id = session["session_id"].as_str().unwrap().to_string();

    // Unknown role is a 400.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/sessions"),
        json!({"role": "wizard"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");

    // Transcripts only exist for linked sessions.
    let (status, refusal) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/not-linked/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refusal}");
    assert_eq!(refusal["code"], "ticket_not_found");

    // A linked session's transcript: OpenCode is unreachable here, and the
    // mirrored store is empty, so the response carries the reason.
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert_eq!(transcript["session_id"], session_id);
    assert!(
        transcript["error"]
            .as_str()
            .is_some_and(|e| e.contains("unavailable")),
        "{transcript}"
    );

    // The fallback store mirrors entries when OpenCode is unreachable. Old
    // sessions may still carry pre-existing reasoning rows; the fallback
    // omits them while keeping prompts, assistant text, and run markers.
    for (speaker, content) in [
        ("user", "hello"),
        ("assistant", "working on it"),
        ("idle", "Run succeeded"),
        ("reasoning", "deep private thoughts"),
    ] {
        app.transcripts
            .append(
                &session_id,
                &unicron_core::TranscriptEntry {
                    speaker: speaker.to_string(),
                    content: content.to_string(),
                    at: unicron_core::time::now(),
                    model: None,
                    previous_model: None,
                    tools: Vec::new(),
                },
            )
            .await
            .unwrap();
    }
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert!(transcript["error"].is_null(), "{transcript}");
    let messages = transcript["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3, "{transcript}");
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["text"], "hello");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["text"], "working on it");
    assert_eq!(messages[2]["role"], "idle");
    assert_eq!(messages[2]["text"], "Run succeeded");
    assert!(
        messages
            .iter()
            .all(|message| message["role"] != "reasoning"),
        "{transcript}"
    );
    assert!(
        !transcript.to_string().contains("deep private thoughts"),
        "{transcript}"
    );

    // Stop attempts finalization, but OpenCode is unreachable here, so the
    // snapshot fails and the session stays open for a later retry (closing
    // after a failed snapshot would discard the only transcript). Nothing is
    // closed and a repeat call remains a no-op.
    let (status, stopped) = post(&app, &format!("/api/tickets/{id}/stop"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["closed"], 0);
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["sessions"][0]["closed"], false, "{detail}");
    let (status, stopped) = post(&app, &format!("/api/tickets/{id}/stop"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["closed"], 0);
}

#[tokio::test]
async fn ticket_scoped_manual_session_reuses_shared_session_and_tracks_role_history() {
    let (_dir, project) = tmp_project();
    let mut app = test_app(&project);
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "shared manual"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();

    // Opening the default planner session creates the shared ticket session.
    let (status, first) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    assert_eq!(first["role"], "planner");
    assert_eq!(first["role_history"], json!(["planner"]));
    let session_id = first["session_id"].as_str().unwrap().to_string();

    // A second manual open in ticket-scoped mode reuses the shared session,
    // switches agent/model, and records the role history.
    let (status, reused) = post(
        &app,
        &format!("/api/tickets/{id}/sessions"),
        json!({"role": "implementer", "model": "p/impl#low"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{reused}");
    assert_eq!(reused["session_id"], session_id, "{reused}");
    assert_eq!(reused["role"], "implementer");
    assert_eq!(reused["model"], "p/impl#low");
    assert_eq!(
        reused["role_history"],
        json!(["planner", "implementer"]),
        "{reused}"
    );

    // The drill-down lists the single shared session with its current role,
    // model, and role history.
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let sessions = detail["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1, "{detail}");
    assert_eq!(sessions[0]["session_id"], session_id);
    assert_eq!(sessions[0]["role"], "implementer");
    assert_eq!(sessions[0]["model"], "p/impl#low");
    assert_eq!(
        sessions[0]["role_history"],
        json!(["planner", "implementer"])
    );

    // An explicit fresh request opens an additional session.
    let (status, fresh) = post(
        &app,
        &format!("/api/tickets/{id}/sessions"),
        json!({"fresh": true}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{fresh}");
    assert_ne!(fresh["session_id"], session_id, "{fresh}");
    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["sessions"].as_array().unwrap().len(), 2, "{detail}");

    // Role-scoped fallback always opens a fresh session.
    app.services.registry = SessionRegistry::with_scope(unicron_config::SessionScope::Role);
    let ticket_id: unicron_core::TicketId = id.parse().unwrap();
    let role_scoped = app
        .services
        .open_session(ticket_id, None, None)
        .await
        .expect("role-scoped manual open");
    assert_ne!(role_scoped.session_id, session_id);
    assert_ne!(
        role_scoped.session_id,
        fresh["session_id"].as_str().unwrap()
    );
}

#[tokio::test]
async fn sse_stream_delivers_published_events() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    // Open the stream, then publish; the first matching frame is the event.
    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");

    let mut body = response.into_body();
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::TicketCreated {
            ticket_id: "t-1".to_string(),
            status: "idea".to_string(),
        });
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::Refresh);

    // Both published events must arrive as JSON data frames.
    let mut frames = Vec::new();
    for _ in 0..2 {
        let chunk = body
            .frame()
            .await
            .expect("sse frame")
            .unwrap()
            .into_data()
            .expect("data frame");
        frames.push(String::from_utf8_lossy(&chunk).into_owned());
    }
    let joined = frames.join("\n");
    assert!(joined.contains("\"type\":\"ticket_created\""), "{joined}");
    assert!(joined.contains("t-1"), "{joined}");
    assert!(joined.contains("\"type\":\"refresh\""), "{joined}");
}

#[tokio::test]
async fn sse_stream_filters_by_ticket() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events?ticket=t-2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    let mut body = response.into_body();
    // Not wanted (t-1), then wanted (t-2).
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::TicketUpdated {
            ticket_id: "t-1".to_string(),
            status: "idea".to_string(),
        });
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::TicketUpdated {
            ticket_id: "t-2".to_string(),
            status: "ready".to_string(),
        });
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::SessionActivity {
            ticket_id: "t-1".to_string(),
            session_id: "s-1".to_string(),
            generating: true,
        });

    let chunk = body
        .frame()
        .await
        .expect("sse frame")
        .unwrap()
        .into_data()
        .expect("data frame");
    let frame = String::from_utf8_lossy(&chunk);
    assert!(
        frame.contains("t-2"),
        "expected only t-2 events, got {frame}"
    );
}

#[tokio::test]
async fn sse_refresh_reaches_session_filtered_subscribers() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events?session=s-2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let mut body = response.into_body();
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::TranscriptUpdated {
            ticket_id: "t-1".to_string(),
            session_id: "s-1".to_string(),
        });
    app.services
        .fanout
        .publish(unicron_server::dto::BoardEvent::Refresh);

    let chunk = body
        .frame()
        .await
        .expect("refresh frame")
        .unwrap()
        .into_data()
        .expect("data frame");
    let frame = String::from_utf8_lossy(&chunk);
    assert!(frame.contains("\"type\":\"refresh\""), "{frame}");
}

#[tokio::test]
async fn mirror_session_lifecycle_updates_the_shared_registry() {
    let registry = SessionRegistry::new();
    let handle = SessionHandle {
        session_id: "runner-session".to_string(),
        ticket_id: uuid::Uuid::now_v7(),
        role: ActorRole::Implementer,
        model: None,
        opened_at: chrono::Utc::now(),
    };
    registry.insert(handle.clone());
    let mirror = TranscriptMirror::new(
        OpenCodeClient::new("http://127.0.0.1:1").unwrap(),
        InMemorySessionStore::new(),
        InMemoryTranscriptStore::new(),
    )
    .with_observer(Arc::new(registry.clone()));

    mirror.watch(&handle).await.unwrap();
    assert_eq!(registry.list_for_ticket(&handle.ticket_id).len(), 1);
    assert_eq!(
        registry.ticket_of(&handle.session_id),
        Some(handle.ticket_id)
    );

    mirror.close_session(&handle.session_id).await.unwrap();
    assert!(registry.open_for_ticket(&handle.ticket_id).is_empty());
}

/// A stub OpenCode serving the transcript of any session, with a kill
/// switch that makes later reads fail (the session is gone).
async fn stub_opencode() -> (
    String,
    tokio::task::JoinHandle<()>,
    Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::{AtomicBool, Ordering};

    let down = Arc::new(AtomicBool::new(false));
    let kill = down.clone();
    let messages = json!({
        "data": [
            {"type": "user", "id": "msg_user_1", "time": {"created": 1700000000000i64}, "text": "do the step"},
            {"type": "assistant", "id": "msg_asst_1", "time": {"created": 1700000001000i64},
             "agent": "stub", "model": {"id": "stub-model", "providerID": "stub"},
             "content": [{"type": "text", "text": "step done"}]}
        ]
    });
    let app = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get(
            move |axum::extract::Path(_): axum::extract::Path<String>| async move {
                if kill.load(Ordering::SeqCst) {
                    return (
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        axum::Json(Value::Null),
                    );
                }
                (axum::http::StatusCode::OK, axum::Json(messages.clone()))
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, handle, down)
}

/// Stopping a session snapshots its live transcript into the mirrored store
/// under the session's id (bug 1), and the fallback reader finds it once the
/// OpenCode session is gone.
#[tokio::test]
async fn stop_snapshots_the_transcript_for_the_fallback_reader() {
    use std::sync::atomic::Ordering;

    let (_dir, project) = tmp_project();
    let (base, server, down) = stub_opencode().await;
    let app = test_app_with_client(&project, &base);

    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "snapshot me"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap().to_string();

    // The live read comes from the stub.
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert_eq!(transcript["messages"].as_array().unwrap().len(), 2);
    assert_eq!(transcript["live"], false, "{transcript}");

    // The mirror may already have recorded the assistant's reply.
    app.transcripts
        .append(
            &session_id,
            &unicron_core::TranscriptEntry {
                speaker: "assistant".to_string(),
                content: "step done".to_string(),
                at: chrono::Utc::now(),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            },
        )
        .await
        .unwrap();

    // Stop snapshots and closes: the transcript lands under the session id.
    let (status, stopped) = post(&app, &format!("/api/tickets/{id}/stop"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["closed"], 1);
    let stored = app.transcripts.read(&session_id).await.unwrap();
    assert_eq!(
        stored.len(),
        2,
        "the snapshot is keyed by the session id, not the message ids"
    );

    // The OpenCode session is gone now; the fallback reader returns the
    // snapshot instead of an "unavailable" stub.
    down.store(true, Ordering::SeqCst);
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert!(transcript["error"].is_null(), "{transcript}");
    let messages = transcript["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["text"], "do the step");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["text"], "step done");

    server.abort();
}

/// Model and effort metadata flows from OpenCode messages into the live
/// transcript, and the stop snapshot preserves it for the closed-session
/// fallback.
#[tokio::test]
async fn transcript_shows_model_effort_and_model_switches_live_and_after_close() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let down = Arc::new(AtomicBool::new(false));
    let kill = down.clone();
    let messages = json!({
        "data": [
            {"type": "user", "id": "msg_user_1", "time": {"created": 1700000000000i64}, "text": "hello"},
            {"type": "model-switched", "id": "msg_switch_1", "time": {"created": 1700000000500i64},
             "model": {"providerID": "litellm", "id": "deepseek-ai/DeepSeek-V4-Flash", "variant": "low"},
             "previous": {"providerID": "litellm", "id": "deepseek-ai/DeepSeek-V4-Flash", "variant": "default"}},
            {"type": "assistant", "id": "msg_asst_1", "time": {"created": 1700000001000i64},
             "agent": "stub",
             "model": {"providerID": "litellm", "id": "deepseek-ai/DeepSeek-V4-Flash", "variant": "low"},
             "content": [{"type": "text", "text": "first answer"}]},
            {"type": "model-switched", "id": "msg_switch_2", "time": {"created": 1700000001500i64},
             "model": {"providerID": "anthropic", "id": "claude-sonnet-4", "variant": "high"},
             "previous": {"providerID": "litellm", "id": "deepseek-ai/DeepSeek-V4-Flash", "variant": "low"}},
            {"type": "assistant", "id": "msg_asst_2", "time": {"created": 1700000002000i64},
             "agent": "stub",
             "model": {"providerID": "anthropic", "id": "claude-sonnet-4"},
             "content": [{"type": "text", "text": "second answer"}]}
        ]
    });
    let app = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get(move |axum::extract::Path(_): axum::extract::Path<String>| {
            let down = kill.clone();
            let messages = messages.clone();
            async move {
                if down.load(Ordering::SeqCst) {
                    return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
                }
                (StatusCode::OK, axum::Json(messages))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_dir, project) = tmp_project();
    let test_app = test_app_with_client(&project, &base);
    let (_, ticket) = post(
        &test_app,
        "/api/tickets",
        json!({"title": "model metadata"}),
    )
    .await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let (_, session) = post(&test_app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap().to_string();

    let (status, transcript) = get(
        &test_app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert!(transcript["error"].is_null(), "{transcript}");
    let messages = transcript["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5, "{transcript}");
    assert_eq!(messages[0]["role"], "user");
    assert!(messages[0]["model"].is_null(), "{transcript}");

    // The initial switch records the previous and current model plus effort.
    assert_eq!(messages[1]["role"], "model-switched");
    assert_eq!(
        messages[1]["text"],
        "Model changed from litellm/deepseek-ai/DeepSeek-V4-Flash (effort default) \
         to litellm/deepseek-ai/DeepSeek-V4-Flash (effort low)"
    );
    assert_eq!(messages[1]["model"]["provider"], "litellm");
    assert_eq!(messages[1]["model"]["id"], "deepseek-ai/DeepSeek-V4-Flash");
    assert_eq!(messages[1]["model"]["variant"], "low");
    assert_eq!(
        messages[1]["previous_model"]["variant"], "default",
        "{transcript}"
    );

    // Assistant turns carry their model and effort level.
    assert_eq!(messages[2]["role"], "assistant");
    assert_eq!(messages[2]["text"], "first answer");
    assert_eq!(messages[2]["model"]["provider"], "litellm");
    assert_eq!(messages[2]["model"]["variant"], "low");

    assert_eq!(messages[3]["role"], "model-switched");
    assert_eq!(
        messages[3]["text"],
        "Model changed from litellm/deepseek-ai/DeepSeek-V4-Flash (effort low) \
         to anthropic/claude-sonnet-4 (effort high)"
    );
    assert_eq!(messages[3]["model"]["id"], "claude-sonnet-4");
    assert_eq!(messages[3]["model"]["variant"], "high");
    assert_eq!(messages[3]["previous_model"]["variant"], "low");

    // A missing variant stays absent in the wire data; the UI renders it as
    // the default effort.
    assert_eq!(messages[4]["role"], "assistant");
    assert_eq!(messages[4]["text"], "second answer");
    assert_eq!(messages[4]["model"]["provider"], "anthropic");
    assert_eq!(messages[4]["model"]["id"], "claude-sonnet-4");
    assert!(messages[4]["model"]["variant"].is_null(), "{transcript}");

    // Stopping snapshots the live transcript (including model metadata) into
    // the mirrored store; once OpenCode is gone the fallback still shows it.
    let (status, stopped) = post(&test_app, &format!("/api/tickets/{id}/stop"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["closed"], 1);
    down.store(true, Ordering::SeqCst);

    let (status, transcript) = get(
        &test_app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert!(transcript["error"].is_null(), "{transcript}");
    let messages = transcript["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5, "{transcript}");
    assert_eq!(messages[1]["role"], "model-switched");
    assert_eq!(
        messages[1]["text"],
        "Model changed from litellm/deepseek-ai/DeepSeek-V4-Flash (effort default) \
         to litellm/deepseek-ai/DeepSeek-V4-Flash (effort low)"
    );
    assert_eq!(messages[1]["model"]["variant"], "low");
    assert_eq!(messages[1]["previous_model"]["variant"], "default");
    assert_eq!(messages[2]["role"], "assistant");
    assert_eq!(messages[2]["text"], "first answer");
    assert_eq!(messages[2]["model"]["provider"], "litellm");
    assert_eq!(messages[2]["model"]["variant"], "low");
    assert_eq!(messages[3]["model"]["id"], "claude-sonnet-4");
    assert_eq!(messages[3]["previous_model"]["variant"], "low");
    assert_eq!(messages[4]["model"]["id"], "claude-sonnet-4");
    assert!(messages[4]["model"]["variant"].is_null(), "{transcript}");

    server.abort();
}

/// A stub OpenCode with a structured assistant message: reasoning, a running
/// shell tool backed by the shell-output endpoint, completed/errored tools,
/// and a subagent whose child session streams a nested transcript. The shell
/// handler rejects requests without the session's percent-encoded location
/// header, so live output being present proves the header was sent.
async fn structured_transcript_stub(
    fail_enrichment: bool,
    child_active: bool,
    latest_child_fails: bool,
    large_shell_output: bool,
    truncate_shell_tail: bool,
    stall_active: bool,
) -> (String, tokio::task::JoinHandle<()>) {
    use axum::extract::{Path, Query};
    use axum::http::{HeaderMap, StatusCode};
    use std::collections::HashMap;

    let main_messages = json!({
        "data": [
            {"type": "user", "id": "msg_user_1", "time": {"created": 1700000000000i64}, "text": "run it"},
            {"type": "assistant", "id": "msg_asst_1", "time": {"created": 1700000001000i64},
             "agent": "stub", "model": {"id": "stub-model", "providerID": "stub"},
             "content": [
                {"type": "reasoning", "text": "thinking hard"},
                {"type": "tool", "id": "call_shell", "name": "shell",
                 "state": {"status": "running", "input": {"command": "echo hi"},
                           "metadata": {"shellID": "sh_live"}},
                 "time": {"created": 1700000001000i64}},
                {"type": "tool", "id": "call_done", "name": "read",
                 "state": {"status": "completed", "input": {"path": "a.txt"},
                           "content": [{"type": "text", "text": "file body"}],
                           "metadata": {}},
                 "time": {"created": 1700000001000i64}},
                {"type": "tool", "id": "call_bad", "name": "bash",
                 "state": {"status": "error", "input": {"cmd": "nope"},
                           "error": {"type": "provider_error", "message": "boom"},
                           "metadata": {}},
                 "time": {"created": 1700000001000i64}},
                {"type": "tool", "id": "call_sub", "name": "subagent",
                 "state": {"status": "completed",
                           "input": {"agent": "General", "description": "child work", "prompt": "go child"},
                           "content": [{"type": "text",
                                        "text": "The subagent is working in the background (sessionID: ses_child_1)"}],
                           "metadata": {"sessionID": "ses_child_1", "status": "running", "truncated": false}},
                 "time": {"created": 1700000001000i64}}
             ]}
        ]
    });
    let latest_idle = if latest_child_fails {
        json!({"type": "idle", "id": "child_idle_latest", "time": {"created": 1700000004000i64},
               "outcome": "failed",
               "error": {"type": "provider_error", "message": "child run failed"}})
    } else {
        json!({"type": "idle", "id": "child_idle_latest", "time": {"created": 1700000004000i64},
               "outcome": "succeeded"})
    };
    let older_idle = if latest_child_fails {
        json!({"type": "idle", "id": "child_idle_older", "time": {"created": 1700000000000i64},
               "outcome": "succeeded"})
    } else {
        json!({"type": "idle", "id": "child_idle_older", "time": {"created": 1700000000000i64},
               "outcome": "failed",
               "error": {"type": "provider_error", "message": "old failed retry"}})
    };
    let child_messages_latest = json!({
        "data": [
            latest_idle,
            {"type": "assistant", "id": "child_asst_1", "time": {"created": 1700000003000i64},
             "agent": "stub", "model": {"id": "stub-model", "providerID": "stub"},
             "content": [
                {"type": "reasoning", "text": "child thinks"},
                {"type": "text", "text": "child says hi"},
                {"type": "tool", "id": "child_call", "name": "shell",
                 "state": {"status": "running", "input": {"command": "ls"},
                           "metadata": {"shellID": "sh_child"}},
                 "time": {"created": 1700000003000i64}}
             ]}
        ],
        "cursor": {"next": "child-page-2"}
    });
    let child_messages_older = json!({
        "data": [
            {"type": "user", "id": "child_user_1", "time": {"created": 1700000002000i64}, "text": "child prompt"},
            older_idle
        ]
    });
    let shell_content = if large_shell_output {
        format!("{}LATEST\n", "x".repeat(1_048_700 - 7))
    } else {
        "live shell line\n".to_string()
    };
    let shell_content = Arc::new(shell_content);

    let app = axum::Router::new()
        .route(
            "/api/session/{session_id}/message",
            axum::routing::get({
                let main = main_messages.clone();
                let child_latest = child_messages_latest.clone();
                let child_older = child_messages_older.clone();
                move |Path(session_id): Path<String>,
                      Query(query): Query<HashMap<String, String>>| {
                    let main = main.clone();
                    let child_latest = child_latest.clone();
                    let child_older = child_older.clone();
                    async move {
                        if fail_enrichment && session_id == "ses_child_1" {
                            return (StatusCode::NOT_FOUND, axum::Json(Value::Null));
                        }
                        let body = if session_id == "ses_child_1" {
                            if query.contains_key("cursor") {
                                child_older
                            } else {
                                child_latest
                            }
                        } else {
                            main
                        };
                        (StatusCode::OK, axum::Json(body))
                    }
                }
            }),
        )
        .route(
            "/api/session/{session_id}",
            axum::routing::get({
                let fail = fail_enrichment;
                move |Path(_): Path<String>| {
                    let fail = fail;
                    async move {
                        if fail {
                            return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
                        }
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "data": {
                                    "id": "ses_parent_1",
                                    "projectID": "stub",
                                    "cost": 0.0,
                                    "tokens": {"input": 0.0, "output": 0.0, "reasoning": 0.0,
                                               "cache": {"read": 0.0, "write": 0.0}},
                                    "time": {"created": 1700000000000.0, "updated": 1700000001000.0},
                                    "location": {"directory": "/projects/demo"},
                                    "parentID": null,
                                    "title": "stub"
                                }
                            })),
                        )
                    }
                }
            }),
        )
        .route(
            "/api/session/active",
            axum::routing::get({
                let fail = fail_enrichment;
                move || {
                    let fail = fail;
                    async move {
                        if stall_active {
                            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                        }
                        if fail {
                            return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
                        }
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "data": if child_active {
                                    json!({"ses_child_1": {"type": "running"}})
                                } else {
                                    json!({})
                                }
                            })),
                        )
                    }
                }
            }),
        )
        .route(
            "/api/shell/{shell_id}/output",
            axum::routing::get({
                let fail = fail_enrichment;
                let shell_content = shell_content.clone();
                move |Path(shell_id): Path<String>,
                      Query(query): Query<HashMap<String, String>>,
                      headers: HeaderMap| {
                    let fail = fail;
                    let shell_content = shell_content.clone();
                    async move {
                        if fail {
                            return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
                        }
                        let location = headers
                            .get("x-opencode-directory")
                            .and_then(|value| value.to_str().ok());
                        if location != Some("%2Fprojects%2Fdemo") {
                            return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
                        }
                        let output = if large_shell_output && shell_id == "sh_live" {
                            let cursor = query
                                .get("cursor")
                                .and_then(|value| value.parse::<usize>().ok())
                                .unwrap_or_default();
                            let limit = query
                                .get("limit")
                                .and_then(|value| value.parse::<usize>().ok())
                                .unwrap_or_default();
                            let end = cursor.saturating_add(limit).min(shell_content.len());
                            &shell_content[cursor.min(end)..end]
                        } else if shell_id == "sh_child" {
                            "child shell line\n"
                        } else {
                            "live shell line\n"
                        };
                        let total_size = if large_shell_output && shell_id == "sh_live" {
                            shell_content.len()
                        } else {
                            output.len()
                        };
                        let output_cursor = if large_shell_output && shell_id == "sh_live" {
                            query
                                .get("cursor")
                                .and_then(|value| value.parse::<usize>().ok())
                                .unwrap_or_default()
                                .saturating_add(output.len())
                        } else {
                            output.len()
                        };
                        let truncated = (large_shell_output
                            && shell_id == "sh_live"
                            && output_cursor > 0
                            && truncate_shell_tail)
                            || output_cursor < total_size;
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "location": {"directory": "/projects/demo"},
                                "data": {"output": output, "cursor": output_cursor,
                                         "size": total_size, "truncated": truncated}
                            })),
                        )
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, handle)
}

#[tokio::test]
async fn transcript_exposes_parts_live_shell_output_and_nested_subagent_output() {
    let (_dir, project) = tmp_project();
    let (base, server) = structured_transcript_stub(false, true, false, false, false, false).await;
    let app = test_app_with_client(&project, &base);

    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "streams"})).await;
    let id = ticket["id"].as_str().unwrap();
    let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap();
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert!(transcript["error"].is_null(), "{transcript}");
    assert_eq!(transcript["live"], true, "{transcript}");

    let messages = transcript["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    // Legacy flat fields stay intact for existing consumers.
    assert_eq!(
        messages[1]["text"],
        "\n[tool shell — running]\n[tool read — completed]\n[tool bash — error]\n[tool subagent — completed]"
    );
    let parts = messages[1]["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 5, "{parts:?}");

    assert_eq!(parts[0]["type"], "reasoning");
    assert_eq!(parts[0]["text"], "thinking hard");

    // Running shell tool is enriched with live output from the shell endpoint.
    assert_eq!(parts[1]["type"], "tool");
    assert_eq!(parts[1]["name"], "shell");
    assert_eq!(parts[1]["status"], "running");
    assert!(
        parts[1]["input"]
            .as_str()
            .is_some_and(|input| input.contains("echo hi")),
        "{}",
        parts[1]
    );
    assert_eq!(parts[1]["output"], "live shell line\n");

    assert_eq!(parts[2]["status"], "completed");
    assert_eq!(parts[2]["output"], "file body");

    assert_eq!(parts[3]["status"], "error");
    assert_eq!(parts[3]["error"], "boom");

    let subagent = &parts[4];
    assert_eq!(subagent["type"], "subagent");
    assert_eq!(subagent["status"], "running");
    assert_eq!(subagent["agent"], "General");
    assert_eq!(subagent["description"], "child work");
    assert_eq!(subagent["prompt"], "go child");
    assert_eq!(subagent["session_id"], "ses_child_1");
    let nested = subagent["transcript"].as_array().unwrap();
    assert_eq!(nested.len(), 4, "{nested:?}");
    assert_eq!(nested[0]["id"], "child_idle_older");
    assert_eq!(nested[0]["text"], "Run failed: old failed retry");
    assert_eq!(nested[1]["role"], "user");
    assert_eq!(nested[1]["text"], "child prompt");
    assert_eq!(nested[2]["id"], "child_asst_1");
    assert_eq!(nested[3]["id"], "child_idle_latest");
    assert_eq!(nested[3]["text"], "Run succeeded");
    let child_parts = nested[2]["parts"].as_array().unwrap();
    assert_eq!(child_parts[0]["type"], "reasoning");
    assert_eq!(child_parts[0]["text"], "child thinks");
    assert_eq!(child_parts[1]["type"], "text");
    assert_eq!(child_parts[1]["text"], "child says hi");
    assert_eq!(child_parts[2]["type"], "tool");
    assert_eq!(child_parts[2]["status"], "running");
    assert_eq!(child_parts[2]["output"], "child shell line\n");

    server.abort();
}

#[tokio::test]
async fn transcript_degrades_gracefully_when_enrichment_reads_fail() {
    let (_dir, project) = tmp_project();
    let (base, server) = structured_transcript_stub(true, false, false, false, false, false).await;
    let app = test_app_with_client(&project, &base);

    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "degraded"})).await;
    let id = ticket["id"].as_str().unwrap();
    let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap();
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert!(transcript["error"].is_null(), "{transcript}");
    // The running tool still reports liveness even when its output read failed.
    assert_eq!(transcript["live"], true, "{transcript}");

    let parts = transcript["messages"][1]["parts"].as_array().unwrap();
    assert_eq!(parts[1]["status"], "running");
    assert!(parts[1]["output"].is_null(), "{}", parts[1]);
    let subagent = &parts[4];
    assert_eq!(subagent["type"], "subagent");
    assert_eq!(subagent["status"], "completed");
    assert!(
        subagent.get("transcript").is_none_or(Value::is_null),
        "{}",
        subagent
    );

    server.abort();
}

#[tokio::test]
async fn transcript_uses_latest_child_terminal_error() {
    let (_dir, project) = tmp_project();
    let (base, server) = structured_transcript_stub(false, false, true, false, false, false).await;
    let app = test_app_with_client(&project, &base);

    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "child failure"})).await;
    let id = ticket["id"].as_str().unwrap();
    let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap();
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    let subagent = &transcript["messages"][1]["parts"][4];
    assert_eq!(subagent["status"], "error", "{subagent}");
    assert_eq!(subagent["error"], "child run failed", "{subagent}");
    let nested = subagent["transcript"].as_array().unwrap();
    assert_eq!(
        nested.last().unwrap()["text"],
        "Run failed: child run failed"
    );

    server.abort();
}

#[tokio::test]
async fn transcript_shows_bounded_shell_tail_and_omission_marker() {
    let (_dir, project) = tmp_project();
    let (base, server) = structured_transcript_stub(false, false, false, true, true, false).await;
    let app = test_app_with_client(&project, &base);

    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "shell tail"})).await;
    let id = ticket["id"].as_str().unwrap();
    let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap();
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    let output = transcript["messages"][1]["parts"][1]["output"]
        .as_str()
        .unwrap();
    assert!(output.starts_with("[... 124 bytes omitted ...]\n"));
    assert!(
        output.contains("[... OpenCode reports additional truncation in the shell tail ...]\n")
    );
    assert!(output.ends_with("LATEST\n"));
    assert!(output.len() < 1_048_700);

    server.abort();
}

#[tokio::test]
async fn transcript_times_out_stalled_enrichment_and_keeps_structured_parts() {
    let (_dir, project) = tmp_project();
    let (base, server) = structured_transcript_stub(false, true, false, false, false, true).await;
    let app = test_app_with_client(&project, &base);

    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "fallback"})).await;
    let id = ticket["id"].as_str().unwrap();
    let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap();
    let (status, transcript) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    let parts = transcript["messages"][1]["parts"].as_array().unwrap();
    assert_eq!(parts[1]["type"], "tool");
    assert_eq!(parts[1]["status"], "running");
    assert!(parts[1]["output"].is_null());
    assert_eq!(parts[4]["type"], "subagent");
    assert_eq!(parts[4]["status"], "completed");
    assert_eq!(parts[4]["session_id"], "ses_child_1");
    assert!(
        parts[4].get("transcript").is_none_or(Value::is_null),
        "{}",
        parts[4]
    );

    server.abort();
}

#[tokio::test]
async fn stop_replaces_only_after_fetching_every_snapshot_page() {
    for fail_second_page in [false, true] {
        let router = axum::Router::new().route(
            "/api/session/{session_id}/message",
            axum::routing::get(
                move |axum::extract::Query(query): axum::extract::Query<
                    std::collections::HashMap<String, String>,
                >| async move {
                    if query.contains_key("cursor") {
                        if fail_second_page {
                            return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
                        }
                        (
                            StatusCode::OK,
                            axum::Json(json!({"data": [
                                {"type": "assistant", "id": "msg_2", "time": {"created": 1700000001000i64},
                                 "agent": "stub", "model": {"id": "stub-model", "providerID": "stub"},
                                 "content": [{"type": "text", "text": "reply"}]}
                            ]})),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            axum::Json(json!({"data": [
                                {"type": "user", "id": "msg_1", "time": {"created": 1700000000000i64}, "text": "prompt"}
                            ], "cursor": {"next": "page-2"}})),
                        )
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let (_dir, project) = tmp_project();
        let app = test_app_with_client(&project, &base);
        let (_, ticket) = post(&app, "/api/tickets", json!({"title": "pages"})).await;
        let id = ticket["id"].as_str().unwrap();
        let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
        let session_id = session["session_id"].as_str().unwrap();
        let mirrored = unicron_core::TranscriptEntry {
            speaker: "assistant".to_string(),
            content: "reply".to_string(),
            at: chrono::Utc::now(),
            model: None,
            previous_model: None,
            tools: Vec::new(),
        };
        app.transcripts.append(session_id, &mirrored).await.unwrap();
        let (status, _) = post(&app, &format!("/api/tickets/{id}/stop"), json!({})).await;
        assert_eq!(status, StatusCode::OK);
        let stored = app.transcripts.read(session_id).await.unwrap();
        if fail_second_page {
            assert_eq!(stored, vec![mirrored]);
        } else {
            assert_eq!(stored.len(), 2);
            assert_eq!(stored[0].content, "prompt");
            assert_eq!(stored[1].content, "reply");
        }
        server.abort();
    }
}

#[tokio::test]
async fn stop_retries_when_mirror_writes_during_snapshot() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Semaphore;

    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Semaphore::new(0));
    let release = Arc::new(Semaphore::new(0));
    let router = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get({
            let calls = calls.clone();
            let started = started.clone();
            let release = release.clone();
            move || {
                let calls = calls.clone();
                let started = started.clone();
                let release = release.clone();
                async move {
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        started.add_permits(1);
                        release.acquire().await.unwrap().forget();
                        axum::Json(json!({"data": []}))
                    } else {
                        axum::Json(json!({"data": [
                            {"type": "user", "id": "msg_1", "time": {"created": 1700000000000i64}, "text": "prompt"},
                            {"type": "assistant", "id": "msg_2", "time": {"created": 1700000001000i64},
                             "agent": "stub", "model": {"id": "stub-model", "providerID": "stub"},
                             "content": [{"type": "text", "text": "reply"}]}
                        ]}))
                    }
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (_dir, project) = tmp_project();
    let app = test_app_with_client(&project, &base);
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "race"})).await;
    let id: uuid::Uuid = ticket["id"].as_str().unwrap().parse().unwrap();
    let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap();
    let services = app.services.clone();
    let stop = tokio::spawn(async move { services.stop_sessions(id).await });
    started.acquire().await.unwrap().forget();
    app.transcripts
        .append(
            session_id,
            &unicron_core::TranscriptEntry {
                speaker: "assistant".to_string(),
                content: "reply".to_string(),
                at: chrono::Utc::now(),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            },
        )
        .await
        .unwrap();
    release.add_permits(1);
    stop.await.unwrap().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let stored = app.transcripts.read(session_id).await.unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].content, "prompt");
    assert_eq!(stored[1].content, "reply");
    server.abort();
}

/// A board repository whose `get` fails from the second call on: the
/// handler's read succeeds, `save_and_publish`'s prior-status read (the read
/// between the mutation and the publish) fails. The mutation must be refused
/// and no work trigger emitted (design D3's double-run guard).
#[tokio::test]
async fn a_storage_failure_between_read_and_publish_emits_no_trigger() {
    use std::sync::Mutex;

    use unicron_core::{StorageError, TicketId, WorkTrigger};

    struct FailingAfterFirstGet {
        inner: InMemoryTicketRepository,
        gets: Mutex<u32>,
    }

    impl unicron_core::TicketRepository for FailingAfterFirstGet {
        async fn save(&self, ticket: &mut unicron_core::Ticket) -> Result<(), StorageError> {
            self.inner.save(ticket).await
        }

        async fn get(&self, id: TicketId) -> Result<Option<unicron_core::Ticket>, StorageError> {
            {
                let mut gets = self.gets.lock().unwrap();
                *gets += 1;
                if *gets >= 2 {
                    return Err(StorageError::Backend("injected read failure".into()));
                }
            }
            self.inner.get(id).await
        }

        async fn list(&self) -> Result<Vec<unicron_core::Ticket>, StorageError> {
            self.inner.list().await
        }
    }

    #[derive(Default)]
    struct RecordingSink(Mutex<Vec<WorkTrigger>>);

    impl unicron_server::state::TriggerSink for RecordingSink {
        fn publish_trigger(&self, trigger: WorkTrigger) {
            self.0.lock().unwrap().push(trigger);
        }
    }

    let (_dir, project) = tmp_project();
    let repo = Arc::new(FailingAfterFirstGet {
        inner: InMemoryTicketRepository::new(),
        gets: Mutex::new(0),
    });
    let sink = Arc::new(RecordingSink::default());
    let services = AppServices {
        tickets: repo.clone(),
        human_actions: Default::default(),
        sessions: Arc::new(InMemorySessionGateway::new()),
        session_store: Arc::new(InMemorySessionStore::new()),
        transcripts: Arc::new(InMemoryTranscriptStore::new()),
        escalations: Arc::new(InMemoryEscalationStore::new()),
        factory_state: Arc::new(InMemoryFactoryStateStore::new()),
        fanout: InMemoryFanout::shared(64),
        client: Arc::new(
            OpenCodeClient::new("http://127.0.0.1:1").expect("client with unreachable endpoint"),
        ),
        registry: SessionRegistry::new(),
        project: ProjectHandle::new(Some(project.clone())),
        boot_binding: Some(project.clone()),
        binding_lock: Default::default(),
        projects_root: None,
        triggers: Some(sink.clone()),
        project_bootstrapper: Arc::new(TestBootstrap::default()),
        bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        prd_proof_verifier: Some(Arc::new(unicron_server::prd::StructuralPrdProofVerifier)),
        best_practices_library: None,
        active_ticket_limit: 3,
        terminal_env_override: Some(false),
        terminal_allowed_hosts: Vec::new(),
        host_tools: Arc::new(unicron_server::hosttools::DirectHostToolBackend::new()),
    };
    let app = TestApp {
        router: build_router(services.clone()),
        services,
        transcripts: Arc::new(InMemoryTranscriptStore::new()),
        bootstrap: Arc::new(TestBootstrap::default()),
    };

    // Seed the ticket (the repository's get still works for the first call).
    let mut ticket = unicron_core::Ticket::new("guarded");
    repo.save(&mut ticket).await.unwrap();
    let id = ticket.id.to_string();

    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({"case": "failing_tests", "reason": "read fails mid-flight"}),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refusal}");
    assert_eq!(refusal["code"], "storage", "{refusal}");

    // No trigger was emitted, and the mutation is not half-applied.
    assert!(
        sink.0.lock().unwrap().is_empty(),
        "a failed save must not publish a work trigger"
    );
    let stored = repo.inner.get(ticket.id).await.unwrap().unwrap();
    assert_eq!(stored.status, unicron_core::Status::Idea, "{stored:?}");
    assert!(stored.blocked.is_none(), "the escalation did not land");
}

// --- projects (create-projects-on-volume) -----------------------------------

/// A create-project round trip over the API: the folder is created under the
/// configured root with only the factory machinery inside (design D9), the
/// live binding swaps, the board shows the project (design D7), and the
/// persisted store carries it (design D6).
#[tokio::test]
async fn create_project_creates_the_folder_binds_and_persists() {
    let root = tempfile::tempdir().unwrap();
    let (app, factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");

    // Unbound: ticket creation is refused with guidance (design D7).
    let (status, refusal) = post(&app, "/api/tickets", json!({"title": "too early"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "no_project");
    assert!(
        refusal["message"]
            .as_str()
            .is_some_and(|m| m.contains("create a project first")),
        "{refusal}"
    );

    // The board reports no project while unbound.
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK);
    assert!(board["project"].is_null(), "{board}");

    // Create: the folder appears with exactly the factory machinery.
    let (status, project) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED, "{project}");
    let expected = root.path().join("alpha");
    assert_eq!(project["name"], "alpha");
    assert_eq!(project["path"], expected.to_string_lossy().as_ref());
    assert_eq!(
        app.bootstrap.calls(),
        vec![expected.clone()],
        "creating a project bootstraps the new folder"
    );

    assert!(expected.is_dir());
    assert!(expected.join("openspec").is_dir());
    assert!(
        expected.join(".opencode/agents").is_dir(),
        "role agent definitions installed"
    );
    let mut entries: Vec<String> = std::fs::read_dir(&expected)
        .unwrap()
        .filter_map(|entry| {
            entry
                .ok()
                .map(|e| e.file_name().to_string_lossy().into_owned())
        })
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec![".opencode".to_string(), "openspec".to_string()],
        "nothing unicron-specific lands in a created project"
    );

    // The handle swapped, and the board + persisted store agree.
    assert_eq!(app.services.project.get(), Some(expected.clone()));
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(board["project"], expected.to_string_lossy().as_ref());
    assert_eq!(
        factory_state.get_active().await.unwrap(),
        Some(expected.to_string_lossy().into_owned())
    );

    // With the binding in place, ticket creation works again.
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "now it flows"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
}

/// The board reports in-flight or paused project-creation progress derived
/// from the sibling pending marker, the project folder's bootstrap markers,
/// and whether creation is active. An interrupted creation is paused;
/// removing the marker clears it.
#[tokio::test]
async fn board_reports_pending_project_creation_progress() {
    let root = tempfile::tempdir().unwrap();
    let (app, _factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");

    // No pending marker: no progress entry.
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert!(board["project_creation"].is_null(), "{board}");

    // A pending marker beside its project folder is reported as paused while
    // no creation holds the lock.
    let project = root.path().join("demo");
    std::fs::create_dir(&project).unwrap();
    let marker = root.path().join(".unicron-creation-pending-demo");
    std::fs::write(&marker, "").unwrap();
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(
        board["project_creation"],
        json!({"name": "demo", "step": "preparing", "active": false}),
        "{board}"
    );

    // Markers added to the project folder advance the step without a reload.
    std::fs::create_dir(project.join(".git")).unwrap();
    let (_, board) = get(&app, "/api/board").await;
    assert_eq!(
        board["project_creation"],
        json!({"name": "demo", "step": "openspec_init", "active": false}),
        "{board}"
    );

    // Removing the pending marker clears the progress payload.
    std::fs::remove_file(&marker).unwrap();
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert!(board["project_creation"].is_null(), "{board}");
}

#[tokio::test]
async fn resuming_an_older_pending_project_shows_its_own_progress() {
    let root = tempfile::tempdir().unwrap();
    let (app, _) = project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let base = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    for (name, offset) in [("alpha", 0), ("zeta", 60)] {
        std::fs::create_dir(root.path().join(name)).unwrap();
        let marker = root
            .path()
            .join(format!(".unicron-creation-pending-{name}"));
        std::fs::write(&marker, "").unwrap();
        std::fs::File::options()
            .write(true)
            .open(marker)
            .unwrap()
            .set_modified(base + std::time::Duration::from_secs(offset))
            .unwrap();
    }

    let (_, board) = get(&app, "/api/board").await;
    assert_eq!(board["project_creation"]["name"], "zeta");

    let bootstrap_guard = app.services.bootstrap_lock.lock().await;
    let services = app.services.clone();
    let create = tokio::spawn(async move { services.create_project("alpha").await });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let (_, board) = get(&app, "/api/board").await;
            if board["project_creation"]["name"] == "alpha" {
                assert_eq!(board["project_creation"]["active"], true);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("resumed project should become active");
    drop(bootstrap_guard);
    create.await.unwrap().unwrap();
}

#[tokio::test]
async fn creation_announces_start_and_tracks_the_actual_project() {
    struct BlockingBootstrap {
        started: tokio::sync::Semaphore,
        release: tokio::sync::Semaphore,
    }

    impl ProjectBootstrapper for BlockingBootstrap {
        fn ensure<'a>(
            &'a self,
            _project: &'a Path,
        ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
            Box::pin(async move {
                self.started.add_permits(1);
                self.release.acquire().await.unwrap().forget();
                Ok(BootstrapReport::default())
            })
        }
    }

    for (resume, other_pending, cancel) in [
        (false, false, false),
        (false, true, false),
        (true, true, false),
        (true, false, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (mut app, _) = project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
        if other_pending {
            let other_marker = root.path().join(".unicron-creation-pending-zeta");
            std::fs::create_dir(root.path().join("zeta")).unwrap();
            std::fs::write(&other_marker, "").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&other_marker)
                .unwrap()
                .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
                .unwrap();
        } else {
            let (_, board) = get(&app, "/api/board").await;
            assert!(board["project_creation"].is_null(), "{board}");
        }
        if resume {
            std::fs::create_dir(root.path().join("alpha")).unwrap();
            std::fs::write(root.path().join(".unicron-creation-pending-alpha"), "").unwrap();
        }
        let bootstrap = Arc::new(BlockingBootstrap {
            started: tokio::sync::Semaphore::new(0),
            release: tokio::sync::Semaphore::new(0),
        });
        app.services.project_bootstrapper = bootstrap.clone();
        app.router = build_router(app.services.clone());
        let mut events = app.services.fanout.subscribe();
        let services = app.services.clone();
        let create = tokio::spawn(async move { services.create_project("alpha").await });
        bootstrap.started.acquire().await.unwrap().forget();

        assert!(matches!(
            events.try_recv(),
            Ok(unicron_server::dto::BoardEvent::Refresh)
        ));
        let (_, board) = get(&app, "/api/board").await;
        assert_eq!(
            board["project_creation"],
            json!({"name": "alpha", "step": "preparing", "active": true}),
            "{board}"
        );

        if cancel {
            create.abort();
            assert!(create.await.unwrap_err().is_cancelled());
        } else {
            bootstrap.release.add_permits(1);
            create.await.unwrap().unwrap();
        }
        assert!(matches!(
            events.try_recv(),
            Ok(unicron_server::dto::BoardEvent::Refresh)
        ));
        let (_, board) = get(&app, "/api/board").await;
        if cancel {
            assert_eq!(
                board["project_creation"],
                json!({"name": "alpha", "step": "preparing", "active": false}),
                "{board}"
            );
        } else if other_pending {
            assert_eq!(
                board["project_creation"],
                json!({"name": "zeta", "step": "preparing", "active": false}),
                "{board}"
            );
        } else {
            assert!(board["project_creation"].is_null(), "{board}");
        }
    }
}

/// A bootstrap failure during project creation rolls the new folder back:
/// nothing is bound, nothing is persisted, and no partial project remains.
#[tokio::test]
async fn create_project_bootstrap_failure_rolls_back() {
    let root = tempfile::tempdir().unwrap();
    let (app, factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    app.bootstrap
        .fail(BootstrapStep::OpencodeInit, "OpenCode /init failed");

    let (status, refusal) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refusal}");
    assert_eq!(refusal["code"], "project_bootstrap", "{refusal}");
    assert!(
        refusal["message"]
            .as_str()
            .is_some_and(|m| m.contains("opencode /init")),
        "{refusal}"
    );

    let expected = root.path().join("alpha");
    assert!(
        !expected.exists(),
        "the failed project folder was rolled back"
    );
    assert!(app.services.project.get().is_none(), "still unbound");
    assert!(
        factory_state.get_active().await.unwrap().is_none(),
        "nothing persisted"
    );

    // With the failure cleared, the same name can be created cleanly.
    *app.bootstrap.failing.lock().unwrap() = None;
    let (status, project) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED, "{project}");
    assert!(expected.is_dir());
}

/// An existing project missing bootstrap pieces is backfilled before the
/// ticket is created, and a bootstrap failure refuses the ticket.
#[tokio::test]
async fn existing_project_is_backfilled_before_ticket_creation() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    assert!(app.bootstrap.calls().is_empty(), "not yet requested");

    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "backfill me", "change_id": "add-dashboard"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(
        app.bootstrap.calls(),
        vec![project.clone()],
        "ticket creation backfilled the existing project first"
    );

    let (_dir, refused_project) = tmp_project();
    let refused_app = test_app(&refused_project);
    refused_app
        .bootstrap
        .fail(BootstrapStep::GitInit, "git init failed");
    let (status, refusal) = post(
        &refused_app,
        "/api/tickets",
        json!({"title": "cannot work yet"}),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refusal}");
    assert_eq!(refusal["code"], "project_bootstrap", "{refusal}");
    assert!(
        refused_app
            .services
            .tickets
            .list()
            .await
            .unwrap()
            .is_empty(),
        "no ticket is created when bootstrap fails"
    );
}

/// Opening a session on an existing ticket also backfills missing bootstrap
/// pieces and refuses the session when bootstrap fails.
#[tokio::test]
async fn open_session_refuses_when_project_bootstrap_fails() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "add dashboard", "change_id": "add-dashboard"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id = ticket["id"].as_str().unwrap().to_string();

    // Open a session explicitly for a chosen role on the active-window
    // idea ticket; bootstrap backfill for opening the session fails.
    app.bootstrap
        .fail(BootstrapStep::OpencodeInit, "OpenCode unreachable");
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/sessions"),
        json!({"role": "planner"}),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refusal}");
    assert_eq!(refusal["code"], "project_bootstrap", "{refusal}");
    assert!(
        refusal["message"]
            .as_str()
            .is_some_and(|m| m.contains("OpenCode unreachable")),
        "{refusal}"
    );
    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert!(
        detail["sessions"].as_array().is_some_and(Vec::is_empty),
        "no session opened after a project bootstrap failure: {detail}"
    );
}

/// The name contract (design D5): empties, separators-first, leading dots,
/// spaces, traversal, and over-length names are all refused with
/// `invalid_name` — and nothing is created for any of them.
#[tokio::test]
async fn invalid_project_names_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let (app, _factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");

    for name in [
        "",              // empty
        "-leading-dash", // separator first
        "_under",        // separator first
        ".hidden",       // leading dot
        "has space",     // not in the contract
        "a/b",           // path separator: would escape the root
        "../up",         // traversal
        &"a".repeat(65), // one over the cap
    ] {
        let (status, refusal) = post(&app, "/api/projects", json!({ "name": name })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {refusal}");
        assert_eq!(refusal["code"], "invalid_name", "{name}: {refusal}");
    }
    // Nothing was created for any refused name.
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

/// The name boundary is inclusive: 64 characters pass, separators and dots
/// inside the name are legal once the first character is alphanumeric.
#[tokio::test]
async fn the_name_boundaries_are_enforced() {
    let root = tempfile::tempdir().unwrap();
    let (app, _factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");

    let max = "a".repeat(64);
    let (status, project) = post(&app, "/api/projects", json!({ "name": max })).await;
    assert_eq!(status, StatusCode::CREATED, "{project}");

    let (status, project) = post(&app, "/api/projects", json!({ "name": "my_app-2.x" })).await;
    assert_eq!(status, StatusCode::CREATED, "{project}");
    assert_eq!(project["name"], "my_app-2.x");
}

/// An existing target folder is refused (`project_exists`) and the binding
/// stays where it was.
#[tokio::test]
async fn an_existing_folder_is_refused() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("taken")).unwrap();
    let (app, _factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");

    let (status, refusal) = post(&app, "/api/projects", json!({"name": "taken"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "project_exists");
    assert!(app.services.project.get().is_none(), "still unbound");
}

/// No configured projects root, no creation — the refusal names the
/// configuration surfaces.
#[tokio::test]
async fn creating_without_a_projects_root_is_refused() {
    let (app, _factory_state) = project_app(None, None, "http://127.0.0.1:1");

    let (status, refusal) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refusal}");
    assert_eq!(refusal["code"], "no_projects_root");
    assert!(
        refusal["message"]
            .as_str()
            .is_some_and(|m| m.contains("UNICRON_PROJECTS_ROOT") && m.contains("[projects] root")),
        "{refusal}"
    );
}

/// Creating a second project switches the binding; a ticket created under
/// the first keeps reading its OpenSpec change from the first folder and
/// reports its own stamp (design D4: per-ticket addressing follows the
/// ticket, not the live binding).
#[tokio::test]
async fn switching_projects_keeps_old_tickets_addressing_their_folder() {
    let root = tempfile::tempdir().unwrap();
    let (app, factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");

    // Project one, with a proposal-on-disk change inside it.
    let (status, first) = post(&app, "/api/projects", json!({"name": "first"})).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let first_dir = root.path().join("first");
    let change = first_dir.join("openspec/changes/solo");
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(change.join("proposal.md"), "# Proposal\n\nin project one\n").unwrap();

    // The ticket is stamped with project one.
    let (_, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "solo work", "change_id": "solo"}),
    )
    .await;
    assert_eq!(ticket["status"], "proposed", "{ticket}");
    let id = ticket["id"].as_str().unwrap().to_string();

    // Project two: the binding switches.
    let (status, second) = post(&app, "/api/projects", json!({"name": "second"})).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    let second_dir = root.path().join("second");
    assert_eq!(app.services.project.get(), Some(second_dir.clone()));
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(board["project"], second_dir.to_string_lossy().as_ref());
    assert_eq!(
        factory_state.get_active().await.unwrap(),
        Some(second_dir.to_string_lossy().into_owned())
    );

    // Isolation: the board on project two shows no project-one stories, and
    // reading project one's ticket while another project is active is refused.
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["tickets"], json!([]), "{board}");
    let (status, refusal) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "wrong_project", "{refusal}");
    let message = refusal["message"].as_str().unwrap();
    assert!(
        message.contains(first_dir.to_string_lossy().as_ref()),
        "{refusal}"
    );
    assert!(
        message.contains(second_dir.to_string_lossy().as_ref()),
        "{refusal}"
    );

    // Reactivating project one restores its story and proves ticket
    // addressing still follows its own stamped folder.
    let (status, activated) = post(&app, "/api/projects/first/activate", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{activated}");
    assert_eq!(activated["name"], "first");
    assert_eq!(activated["path"], first_dir.to_string_lossy().as_ref());
    assert_eq!(app.services.project.get(), Some(first_dir.clone()));
    assert_eq!(
        factory_state.get_active().await.unwrap(),
        Some(first_dir.to_string_lossy().into_owned())
    );
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["tickets"][0]["id"], id.as_str(), "{board}");
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(
        detail["proposal"]["content"].as_str().unwrap(),
        "# Proposal\n\nin project one\n"
    );
    assert_eq!(detail["project"], first_dir.to_string_lossy().as_ref());
}

/// A legacy ticket (no project stamp — a row predating
/// create-projects-on-volume) reads its change directory from the BOOT
/// binding, not the live one: the runner and the session gateway fall back
/// to the boot-time binding (design D4), so the server's own reads must
/// agree with them — after a switch A→B the live handle says B while the
/// legacy ticket's documents live in A, and a live-binding fallback would
/// attach project B's documents to the ticket.
#[tokio::test]
async fn a_legacy_ticket_reads_the_boot_binding_not_the_live_one() {
    let boot = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    // The boot project carries the legacy change with its proposal.
    let change = boot.path().join("openspec/changes/legacy-change");
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(
        change.join("proposal.md"),
        "# Proposal\n\nin the boot project\n",
    )
    .unwrap();
    // The switched-to project carries the same change id with a different
    // proposal — a read through the live binding would attach the wrong
    // project's document.
    let other_change = other.path().join("openspec/changes/legacy-change");
    std::fs::create_dir_all(&other_change).unwrap();
    std::fs::write(
        other_change.join("proposal.md"),
        "# Proposal\n\nin the other project\n",
    )
    .unwrap();

    // Booted bound to `boot`, then switched to `other` (the live handle).
    let (app, _factory_state) =
        project_app(Some(boot.path().to_path_buf()), None, "http://127.0.0.1:1");
    app.services.project.set(Some(other.path().to_path_buf()));

    // Seed the legacy row: no project stamp, linking the change id.
    let mut ticket = unicron_core::Ticket::new("legacy work");
    ticket.openspec = Some(unicron_core::OpenSpecLink {
        change_id: "legacy-change".to_string(),
        proposal: None,
        supplemental_docs: Vec::new(),
    });
    ticket.project = None;
    app.services.tickets.save(&mut ticket).await.unwrap();

    // While another project is active, the legacy ticket (effective project
    // = boot binding) is refused like any other non-active ticket.
    let (status, refusal) = get(&app, &format!("/api/tickets/{}", ticket.id)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "wrong_project", "{refusal}");
    let message = refusal["message"].as_str().unwrap();
    assert!(
        message.contains(boot.path().to_string_lossy().as_ref()),
        "{refusal}"
    );
    assert!(
        message.contains(other.path().to_string_lossy().as_ref()),
        "{refusal}"
    );

    // When its boot project is active again, addressing still follows the
    // boot fallback and reads the boot project's proposal, not the other's.
    app.services.project.set(Some(boot.path().to_path_buf()));
    let (status, detail) = get(&app, &format!("/api/tickets/{}", ticket.id)).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    // The drill-down reads the boot project's proposal, not the other
    // project's.
    assert_eq!(
        detail["proposal"]["content"].as_str().unwrap(),
        "# Proposal\n\nin the boot project\n"
    );
    // And reports the boot binding as its project — the same fallback the
    // runner and the gateway hold.
    assert_eq!(detail["project"], boot.path().to_string_lossy().as_ref());
}

/// Creating project B hides project A's tickets from the board; a new ticket
/// in B is stamped to B and reserves its own change id independently of A's
/// stories (the same title in both projects derives the same id, each in its
/// own project directory).
#[tokio::test]
async fn creating_a_second_project_hides_old_tickets_and_scopes_change_ids() {
    let root = tempfile::tempdir().unwrap();
    let (app, _factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");

    let (status, first) = post(&app, "/api/projects", json!({"name": "first"})).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let first_dir = root.path().join("first");
    let (status, first_ticket) = post(&app, "/api/tickets", json!({"title": "Shared idea"})).await;
    assert_eq!(status, StatusCode::CREATED, "{first_ticket}");
    assert_eq!(first_ticket["change_id"], "shared-idea");
    let first_id: unicron_core::TicketId = first_ticket["id"].as_str().unwrap().parse().unwrap();
    assert!(first_dir.join("openspec/changes/shared-idea").is_dir());

    // Creating project B switches the active binding and hides A's story.
    let (status, second) = post(&app, "/api/projects", json!({"name": "second"})).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    let second_dir = root.path().join("second");
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["tickets"], json!([]), "{board}");

    // The same title in B derives the same id in B's own directory — A's
    // linked change id does not de-collide it.
    let (status, second_ticket) = post(&app, "/api/tickets", json!({"title": "Shared idea"})).await;
    assert_eq!(status, StatusCode::CREATED, "{second_ticket}");
    assert_eq!(second_ticket["change_id"], "shared-idea");
    assert_eq!(second_ticket["status"], "idea");
    let second_id: unicron_core::TicketId = second_ticket["id"].as_str().unwrap().parse().unwrap();
    assert!(second_dir.join("openspec/changes/shared-idea").is_dir());
    assert!(first_dir.join("openspec/changes/shared-idea").is_dir());
    assert_eq!(
        app.services
            .tickets
            .get(first_id)
            .await
            .unwrap()
            .unwrap()
            .project
            .as_deref(),
        Some(first_dir.to_string_lossy().as_ref())
    );
    assert_eq!(
        app.services
            .tickets
            .get(second_id)
            .await
            .unwrap()
            .unwrap()
            .project
            .as_deref(),
        Some(second_dir.to_string_lossy().as_ref())
    );

    // The board shows only B's story.
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    let tickets = board["tickets"].as_array().unwrap();
    assert_eq!(tickets.len(), 1, "{board}");
    assert_eq!(tickets[0]["id"], second_id.to_string());
    assert_eq!(tickets[0]["change_id"], "shared-idea");
}

/// Every ticket entry point refuses a ticket from a non-active project with
/// `wrong_project` (409) and leaves the ticket untouched.
#[tokio::test]
async fn cross_project_ticket_entry_points_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let (app, _factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let (status, first) = post(&app, "/api/projects", json!({"name": "first"})).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let first_dir = root.path().join("first");
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "alpha story"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id = ticket["id"].as_str().unwrap().to_string();
    let ticket_id: unicron_core::TicketId = id.parse().unwrap();
    let (status, second) = post(&app, "/api/projects", json!({"name": "second"})).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    let second_dir = root.path().join("second");

    let bootstrap_calls = app.bootstrap.calls().len();
    let expect_refusal = |status: StatusCode, body: Value| {
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "wrong_project", "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.contains(first_dir.to_string_lossy().as_ref()),
            "{body}"
        );
        assert!(
            message.contains(second_dir.to_string_lossy().as_ref()),
            "{body}"
        );
    };

    let (status, refusal) = get(&app, &format!("/api/tickets/{id}")).await;
    expect_refusal(status, refusal);

    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/advance"),
        json!({"to": "proposed"}),
    )
    .await;
    expect_refusal(status, refusal);

    let (status, refusal) = post(&app, &format!("/api/tickets/{id}/approve"), json!({})).await;
    expect_refusal(status, refusal);

    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({"case": "failing_tests", "reason": "cross project"}),
    )
    .await;
    expect_refusal(status, refusal);

    let (status, refusal) = post(&app, &format!("/api/tickets/{id}/resume"), json!({})).await;
    expect_refusal(status, refusal);

    let (status, refusal) = post(&app, &format!("/api/tickets/{id}/stop"), json!({})).await;
    expect_refusal(status, refusal);

    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/sessions"),
        json!({"role": "planner"}),
    )
    .await;
    expect_refusal(status, refusal);

    // The transcript guard fires before the linked-session lookup.
    let (status, refusal) = get(
        &app,
        &format!("/api/tickets/{id}/sessions/ses_unlinked/transcript"),
    )
    .await;
    expect_refusal(status, refusal);

    // None of the refusals touched the ticket, opened sessions, or ran
    // project bootstrapping.
    let stored = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    assert_eq!(stored.status, unicron_core::Status::Idea, "{stored:?}");
    assert!(stored.blocked.is_none(), "{stored:?}");
    assert!(app.services.registry.list_for_ticket(&ticket_id).is_empty());
    assert_eq!(
        app.bootstrap.calls().len(),
        bootstrap_calls,
        "refusals happen before any bootstrap work"
    );
}

/// `GET /api/projects` lists valid project directories under the configured
/// root (sorted by name), excluding files, invalid names, hidden folders, and
/// pending/incomplete folders carrying a sibling pending marker.
#[tokio::test]
async fn project_listing_lists_valid_non_pending_directories() {
    let root = tempfile::tempdir().unwrap();
    let (app, _factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    for name in ["beta", "alpha"] {
        let (status, project) = post(&app, "/api/projects", json!({"name": name})).await;
        assert_eq!(status, StatusCode::CREATED, "{project}");
    }
    // A manually-created valid directory is part of the registry.
    std::fs::create_dir(root.path().join("gamma")).unwrap();
    // Pending/incomplete folder with its sibling marker is excluded.
    std::fs::create_dir(root.path().join("pending")).unwrap();
    std::fs::write(root.path().join(".unicron-creation-pending-pending"), "").unwrap();
    // Invalid names and non-directories are excluded.
    std::fs::create_dir(root.path().join("bad name")).unwrap();
    std::fs::create_dir(root.path().join(".hidden")).unwrap();
    std::fs::write(root.path().join("afile"), "").unwrap();

    let (status, list) = get(&app, "/api/projects").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let projects = list.as_array().unwrap();
    let names: Vec<&str> = projects
        .iter()
        .map(|project| project["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["alpha", "beta", "gamma"], "{list}");
    for name in ["alpha", "beta", "gamma"] {
        let listed = projects
            .iter()
            .find(|project| project["name"] == name)
            .unwrap();
        assert_eq!(
            listed["path"],
            root.path().join(name).to_string_lossy().as_ref()
        );
    }
    // The board payload carries the same project list.
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["projects"], list);
}

/// Activating an existing project restores its own stories and persists the
/// active binding; switching between existing projects shows independent
/// story sets.
#[tokio::test]
async fn activating_an_existing_project_restores_its_stories() {
    let root = tempfile::tempdir().unwrap();
    let (app, factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let (status, _) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, alpha_ticket) = post(&app, "/api/tickets", json!({"title": "alpha story"})).await;
    assert_eq!(status, StatusCode::CREATED, "{alpha_ticket}");
    let alpha_id = alpha_ticket["id"].as_str().unwrap().to_string();

    let (status, _) = post(&app, "/api/projects", json!({"name": "beta"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, beta_ticket) = post(&app, "/api/tickets", json!({"title": "beta story"})).await;
    assert_eq!(status, StatusCode::CREATED, "{beta_ticket}");
    let beta_id = beta_ticket["id"].as_str().unwrap().to_string();

    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["tickets"].as_array().unwrap().len(), 1, "{board}");
    assert_eq!(board["tickets"][0]["id"], beta_id);

    // Activate alpha: its story returns, beta's is hidden and refused.
    let (status, activated) = post(&app, "/api/projects/alpha/activate", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{activated}");
    let alpha_dir = root.path().join("alpha");
    assert_eq!(activated["name"], "alpha");
    assert_eq!(activated["path"], alpha_dir.to_string_lossy().as_ref());
    assert_eq!(app.services.project.get(), Some(alpha_dir.clone()));
    assert_eq!(
        factory_state.get_active().await.unwrap(),
        Some(alpha_dir.to_string_lossy().into_owned())
    );
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["tickets"].as_array().unwrap().len(), 1, "{board}");
    assert_eq!(board["tickets"][0]["id"], alpha_id);
    let (status, detail) = get(&app, &format!("/api/tickets/{alpha_id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let (status, refusal) = get(&app, &format!("/api/tickets/{beta_id}")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "wrong_project", "{refusal}");

    // Activate beta again: its own story set returns.
    let (status, activated) = post(&app, "/api/projects/beta/activate", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{activated}");
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["tickets"].as_array().unwrap().len(), 1, "{board}");
    assert_eq!(board["tickets"][0]["id"], beta_id);
}

/// Activating a missing project is 404/`project_not_found`; invalid names and
/// an unconfigured root are refused without changing the binding.
#[tokio::test]
async fn activating_a_missing_or_invalid_project_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let (app, factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");

    let (status, refusal) = post(&app, "/api/projects/missing/activate", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refusal}");
    assert_eq!(refusal["code"], "project_not_found", "{refusal}");
    assert!(app.services.project.get().is_none());
    assert!(factory_state.get_active().await.unwrap().is_none());

    let (status, refusal) = post(&app, "/api/projects/bad%20name/activate", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "invalid_name", "{refusal}");

    // No projects root configured.
    let (no_root_app, no_root_state) = project_app(None, None, "http://127.0.0.1:1");
    let (status, refusal) = post(&no_root_app, "/api/projects/alpha/activate", json!({})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refusal}");
    assert_eq!(refusal["code"], "no_projects_root", "{refusal}");
    assert!(no_root_app.services.project.get().is_none());
    assert!(no_root_state.get_active().await.unwrap().is_none());
}

/// An activation bootstrap failure leaves the active binding and persisted
/// state unchanged; clearing the failure lets activation succeed.
#[tokio::test]
async fn activation_bootstrap_failure_leaves_binding_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let (app, factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let (status, _) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let alpha_dir = root.path().join("alpha");
    assert_eq!(app.services.project.get(), Some(alpha_dir.clone()));

    // Exists on disk but not created through the API.
    let beta_dir = root.path().join("beta");
    std::fs::create_dir(&beta_dir).unwrap();
    app.bootstrap
        .fail(BootstrapStep::OpencodeInit, "beta bootstrap failed");

    let (status, refusal) = post(&app, "/api/projects/beta/activate", json!({})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refusal}");
    assert_eq!(refusal["code"], "project_bootstrap", "{refusal}");
    assert!(
        refusal["message"]
            .as_str()
            .is_some_and(|m| m.contains("beta bootstrap failed")),
        "{refusal}"
    );
    assert_eq!(app.services.project.get(), Some(alpha_dir.clone()));
    assert_eq!(
        factory_state.get_active().await.unwrap(),
        Some(alpha_dir.to_string_lossy().into_owned())
    );

    app.bootstrap.clear_failure();
    let (status, activated) = post(&app, "/api/projects/beta/activate", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{activated}");
    assert_eq!(app.services.project.get(), Some(beta_dir.clone()));
    assert_eq!(
        factory_state.get_active().await.unwrap(),
        Some(beta_dir.to_string_lossy().into_owned())
    );
}

/// Activating a folder left by an interrupted create is refused: the sibling
/// pending marker stays in place (so the project stays hidden from the
/// switcher), the binding is unchanged, and no bootstrap runs. Submitting the
/// same name through create_project resumes creation and clears the marker.
#[tokio::test]
async fn activating_a_pending_creation_is_refused_until_resumed() {
    let root = tempfile::tempdir().unwrap();
    let (app, factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let dir = root.path().join("alpha");
    std::fs::create_dir(&dir).unwrap();
    let marker = root.path().join(".unicron-creation-pending-alpha");
    std::fs::write(&marker, "").unwrap();

    let (status, refusal) = post(&app, "/api/projects/alpha/activate", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "project_pending", "{refusal}");
    let message = refusal["message"].as_str().unwrap();
    assert!(message.contains("resume"), "{refusal}");
    assert!(message.contains("same project name"), "{refusal}");
    assert_eq!(app.services.project.get(), None, "binding unchanged");
    assert!(
        factory_state.get_active().await.unwrap().is_none(),
        "nothing persisted"
    );
    assert!(marker.is_file(), "pending marker stays in place");
    assert!(
        app.bootstrap.calls().is_empty(),
        "pending activation refused before any bootstrap/install work"
    );
    let (_, projects) = get(&app, "/api/projects").await;
    assert_eq!(projects, json!([]), "pending project stays hidden");

    // Creating the same name resumes the interrupted creation and completes
    // the marker lifecycle.
    let (status, project) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED, "{project}");
    assert_eq!(project["name"], "alpha");
    assert_eq!(app.services.project.get(), Some(dir.clone()));
    assert!(
        !marker.exists(),
        "resumed creation clears the pending marker"
    );
    let (_, board) = get(&app, "/api/board").await;
    assert!(board["project_creation"].is_null(), "{board}");
    let (_, projects) = get(&app, "/api/projects").await;
    assert!(
        projects
            .as_array()
            .is_some_and(|projects| projects.iter().any(|p| p["name"] == "alpha")),
        "{projects}"
    );
}

/// Work admission coordinates with the binding lock: while B holds the lock
/// inside its bootstrap, an A ticket's gate waits at the lock; once B binds,
/// the gate refuses A with wrong_project without bootstrapping or admitting
/// work for the no-longer-active project.
#[tokio::test]
async fn work_admission_waits_behind_activation_and_refuses_the_old_project() {
    let root = tempfile::tempdir().unwrap();
    let (mut app, _) = project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let (status, _) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "alpha work"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();
    std::fs::create_dir(root.path().join("beta")).unwrap();

    let bootstrap = BetaBlockingBootstrap::new("beta");
    app.services.project_bootstrapper = bootstrap.clone();
    app.router = build_router(app.services.clone());
    let services = app.services.clone();
    let activation_services = services.clone();
    let activate = tokio::spawn(async move { activation_services.activate_project("beta").await });
    bootstrap.started.acquire().await.unwrap().forget();

    // Snapshot the ticket the runner loaded before activation completes.
    let ticket = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    let gate_services = services.clone();
    let gate = tokio::spawn(async move {
        WorkGate::ensure_ready(&gate_services, &ticket)
            .await
            .map(|_| ())
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        !gate.is_finished(),
        "work admission must wait on the binding lock while activation bootstraps"
    );
    bootstrap.release.add_permits(1);
    activate.await.unwrap().unwrap();
    let refusal = gate
        .await
        .unwrap()
        .expect_err("A work admission must be refused once B is active");
    assert!(refusal.contains("wrong_project"), "{refusal}");
    let alpha_dir = root.path().join("alpha");
    let beta_dir = root.path().join("beta");
    assert!(
        refusal.contains(alpha_dir.to_string_lossy().as_ref()),
        "{refusal}"
    );
    assert!(
        refusal.contains(beta_dir.to_string_lossy().as_ref()),
        "{refusal}"
    );
    let calls = bootstrap.calls();
    assert!(
        !calls.contains(&alpha_dir),
        "refused admission must not bootstrap the old project: {calls:?}"
    );
    assert!(
        calls.contains(&beta_dir),
        "activation bootstrapped beta: {calls:?}"
    );
}

/// Opening a session holds the binding lock from the active-project check
/// through the bootstrap wait and gateway open: while B activates, an A
/// session request waits behind the lock, then refuses with wrong_project
/// instead of opening a new A session after B binds.
#[tokio::test]
async fn open_session_waits_behind_activation_and_refuses_after_switch() {
    let root = tempfile::tempdir().unwrap();
    let (mut app, _) = project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let (status, _) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "alpha work"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();
    std::fs::create_dir(root.path().join("beta")).unwrap();

    let bootstrap = BetaBlockingBootstrap::new("beta");
    app.services.project_bootstrapper = bootstrap.clone();
    app.router = build_router(app.services.clone());
    let services = app.services.clone();
    let activate_services = services.clone();
    let activate = tokio::spawn(async move { activate_services.activate_project("beta").await });
    bootstrap.started.acquire().await.unwrap().forget();

    let router = app.router.clone();
    let open = tokio::spawn(async move {
        let response = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/tickets/{ticket_id}/sessions"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"role": "planner"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice::<Value>(&bytes).unwrap())
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        !open.is_finished(),
        "session open must wait on the binding lock while activation bootstraps"
    );
    bootstrap.release.add_permits(1);
    activate.await.unwrap().unwrap();
    let (status, refusal) = open.await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "wrong_project", "{refusal}");
    assert!(
        app.services.registry.list_for_ticket(&ticket_id).is_empty(),
        "no A session opens after B becomes active"
    );
    let calls = bootstrap.calls();
    let alpha_dir = root.path().join("alpha");
    assert!(
        !calls.contains(&alpha_dir),
        "refused session must not bootstrap the old project: {calls:?}"
    );
}

/// Reconcile checks the live binding per ticket under the binding lock: if B
/// activates while the pass is loading tickets, A's ticket is skipped before
/// any disk refresh or persistence, and a direct refresh after the switch is
/// refused with wrong_project.
#[tokio::test]
async fn reconcile_skips_ticket_when_activation_happens_during_ticket_load() {
    let root = tempfile::tempdir().unwrap();
    let (app, _) = project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let (status, _) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let alpha_dir = root.path().join("alpha");
    let change = alpha_dir.join("openspec/changes/race-change");
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(change.join("proposal.md"), "# Proposal\n\nrace\n").unwrap();
    std::fs::write(change.join("tasks.md"), "- [ ] One\n").unwrap();
    std::fs::write(change.join("design.md"), "Design\n").unwrap();
    std::fs::write(
        change.join("verification-plan.json"),
        r#"{
            "unit": {"command": "cargo test --lib", "runnable": true,
                     "evidence": "probe ok", "test_paths": ["tests/unit.rs"]},
            "integration": {"command": "cargo test --test integration", "runnable": true,
                            "evidence": "probe ok", "test_paths": ["tests/integration.rs"]},
            "environment": "probe ok"
        }"#,
    )
    .unwrap();

    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "race work", "change_id": "race-change"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();
    app.services
        .advance(ticket_id, unicron_core::Status::Ready)
        .await
        .unwrap();
    app.services.approve(ticket_id, "reviewer").await.unwrap();
    // Clear the plan and get a refused DoR gate so reconcile's ready-refresh
    // path is armed.
    let mut stored = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    stored.verification_plan = None;
    app.services.tickets.save(&mut stored).await.unwrap();
    let refusal = app
        .services
        .advance(ticket_id, unicron_core::Status::Implementing)
        .await
        .expect_err("missing plan refuses ready");
    assert_eq!(refusal.code, "gate_refused");
    let version_before = app
        .services
        .tickets
        .get(ticket_id)
        .await
        .unwrap()
        .unwrap()
        .version;
    // The corrected on-disk plan would be attached by a refresh for A.
    std::fs::write(
        change.join("verification-plan.json"),
        r#"{
            "unit": {"command": "cargo test --lib", "runnable": true,
                     "evidence": "corrected", "test_paths": ["tests/unit.rs"]},
            "integration": {"command": "cargo test --test integration", "runnable": true,
                            "evidence": "corrected", "test_paths": ["tests/integration.rs"]},
            "environment": "corrected"
        }"#,
    )
    .unwrap();
    std::fs::create_dir(root.path().join("beta")).unwrap();

    let entered = Arc::new(tokio::sync::Semaphore::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let mut services = app.services.clone();
    let inner = services.tickets.clone();
    services.tickets = Arc::new(BlockingListTickets {
        inner,
        entered: entered.clone(),
        release: release.clone(),
    });
    let check_services = services.clone();
    let activation_services = services.clone();
    let reconcile =
        tokio::spawn(
            async move { reconcile_once(&services, std::time::Duration::from_secs(0)).await },
        );
    entered.acquire().await.unwrap().forget();
    activation_services.activate_project("beta").await.unwrap();
    release.add_permits(1);
    reconcile.await.unwrap().unwrap();

    let after = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    assert_eq!(
        after.version, version_before,
        "reconcile must not persist A's refreshed inputs after B activates"
    );
    assert!(
        after.verification_plan.is_none(),
        "the old project's on-disk plan must not be attached after the switch"
    );
    // A direct refresh after the switch is refused and leaves the ticket
    // unchanged as well.
    let refusal = check_services
        .refresh_ready_inputs(ticket_id)
        .await
        .expect_err("refresh refuses an inactive ticket");
    assert_eq!(refusal.code, "wrong_project", "{refusal}");
}

/// An unbound board shows no tickets even when stored rows exist, and lists
/// available projects from the configured root.
#[tokio::test]
async fn unbound_board_returns_no_tickets_but_lists_projects() {
    let root = tempfile::tempdir().unwrap();
    let (app, _factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    std::fs::create_dir(root.path().join("alpha")).unwrap();
    let mut ticket = unicron_core::Ticket::new("orphan");
    ticket.project = Some(root.path().join("alpha").to_string_lossy().into_owned());
    app.services.tickets.save(&mut ticket).await.unwrap();

    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert!(board["project"].is_null(), "{board}");
    assert_eq!(board["tickets"], json!([]), "{board}");
    assert_eq!(board["projects"][0]["name"], "alpha", "{board}");
}

/// Reconcile skips tickets outside the active project and re-derives triggers
/// when their project becomes active again; the orchestrator's work gate
/// refuses them with `wrong_project` before any bootstrap work.
#[tokio::test]
async fn reconcile_and_work_gate_scope_to_the_active_project() {
    let root = tempfile::tempdir().unwrap();
    let (app, _factory_state) =
        project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let (status, _) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "alpha work"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    let sink = Arc::new(RecordingTriggerSink::default());
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());
    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .unwrap();
    let triggers = sink.triggers();
    assert_eq!(triggers.len(), 1, "{triggers:?}");
    assert_eq!(triggers[0].ticket_id, ticket_id);

    // Switch to another project: reconcile skips alpha's ticket entirely.
    services.create_project("beta").await.unwrap();
    sink.clear();
    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .unwrap();
    assert!(
        sink.triggers().is_empty(),
        "a non-active ticket must not re-derive a trigger"
    );

    // The orchestrator's work gate refuses the non-active ticket before any
    // bootstrap work.
    let stored = services.tickets.get(ticket_id).await.unwrap().unwrap();
    let bootstrap_calls = app.bootstrap.calls().len();
    let refusal = WorkGate::ensure_ready(&services, &stored)
        .await
        .expect_err("work gate refuses a non-active ticket");
    assert!(refusal.contains("wrong_project"), "{refusal}");
    assert!(
        refusal.contains("alpha") && refusal.contains("beta"),
        "{refusal}"
    );
    assert_eq!(
        app.bootstrap.calls().len(),
        bootstrap_calls,
        "the gate refuses before bootstrapping"
    );

    // Reactivating alpha lets reconcile derive its trigger again.
    services.activate_project("alpha").await.unwrap();
    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .unwrap();
    let triggers = sink.triggers();
    assert_eq!(triggers.len(), 1, "{triggers:?}");
    assert_eq!(triggers[0].ticket_id, ticket_id);
}

/// The drill-down exposes the Lean intent-proof verification result the
/// Definition-of-done gate consumed: verified claims with theorem names,
/// bound artifact digests and required suites, or the failure reason; a fresh
/// ticket has none (`intent-proof` spec: visible result).
#[tokio::test]
async fn drill_down_exposes_the_intent_proof_result_or_null() {
    use unicron_core::intent_proof::{
        ArtifactKind, IntentProofResult, ProofArtifactBinding, VerifiedClaim,
    };

    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "add dashboard", "change_id": "add-dashboard"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert!(detail["intent_proof"].is_null(), "{detail}");

    let claim = VerifiedClaim {
        id: "dashboard-outcome".to_string(),
        outcome_id: "outcome-1".to_string(),
        statement: "The board renders the seven pipeline columns.".to_string(),
        theorem: "dashboard_outcome_holds".to_string(),
        artifacts: vec![
            ProofArtifactBinding {
                path: "openspec/changes/add-dashboard/proposal.md".to_string(),
                kind: ArtifactKind::Proposal,
                sha256: "aa".repeat(32),
            },
            ProofArtifactBinding {
                path: "src/board.rs".to_string(),
                kind: ArtifactKind::BuiltCode,
                sha256: "bb".repeat(32),
            },
            ProofArtifactBinding {
                path: "tests/board_test.rs".to_string(),
                kind: ArtifactKind::TestCode,
                sha256: "cc".repeat(32),
            },
        ],
        required_suites: vec!["unit".to_string(), "integration".to_string()],
    };
    let verified = IntentProofResult::verified(
        "add-dashboard",
        vec![claim],
        Some("dd".repeat(32)),
        Some("Lean 4.37.0".to_string()),
        Some("UNICRON_PROOF_VERIFIED add-dashboard\n".to_string()),
    );
    let mut stored = app.services.tickets.get(id).await.unwrap().unwrap();
    stored.attach_intent_proof(verified);
    app.services.tickets.save(&mut stored).await.unwrap();

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let proof = &detail["intent_proof"];
    assert_eq!(proof["verified"], true, "{detail}");
    assert_eq!(proof["change_id"], "add-dashboard");
    assert_eq!(proof["proposal_sha256"], "dd".repeat(32));
    assert_eq!(proof["lean_version"], "Lean 4.37.0");
    assert!(proof["error"].is_null(), "{detail}");
    let claims = proof["claims"].as_array().unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0]["id"], "dashboard-outcome");
    assert_eq!(claims[0]["outcome_id"], "outcome-1");
    assert_eq!(
        claims[0]["statement"],
        "The board renders the seven pipeline columns."
    );
    assert_eq!(claims[0]["theorem"], "dashboard_outcome_holds");
    assert_eq!(claims[0]["required_suites"], json!(["unit", "integration"]));
    let artifacts = claims[0]["artifacts"].as_array().unwrap();
    assert_eq!(artifacts.len(), 3);
    assert_eq!(artifacts[0]["kind"], "proposal");
    assert_eq!(artifacts[1]["kind"], "built_code");
    assert_eq!(artifacts[1]["path"], "src/board.rs");
    assert_eq!(artifacts[1]["sha256"], "bb".repeat(32));
    assert_eq!(artifacts[2]["kind"], "test_code");

    stored.attach_intent_proof(IntentProofResult::failed(
        "add-dashboard",
        "proof module is missing",
    ));
    app.services.tickets.save(&mut stored).await.unwrap();
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["intent_proof"]["verified"], false, "{detail}");
    assert_eq!(detail["intent_proof"]["error"], "proof module is missing");
    assert_eq!(detail["intent_proof"]["claims"], json!([]));
}

struct FailingSetActive {
    inner: InMemoryFactoryStateStore,
    fail: std::sync::atomic::AtomicBool,
    commit_before_error: bool,
}

impl unicron_server::state::FactoryStateRecords for FailingSetActive {
    fn get_active(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<Option<String>, unicron_core::StorageError>>
    {
        Box::pin(unicron_core::ports::FactoryStateStore::get_active(
            &self.inner,
        ))
    }

    fn set_active<'a>(
        &'a self,
        path: Option<&'a str>,
    ) -> futures_util::future::BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(async move {
            if self.fail.swap(false, std::sync::atomic::Ordering::SeqCst) {
                if self.commit_before_error {
                    unicron_core::ports::FactoryStateStore::set_active(&self.inner, path).await?;
                }
                Err(unicron_core::StorageError::Backend(
                    "injected set_active failure".into(),
                ))
            } else {
                unicron_core::ports::FactoryStateStore::set_active(&self.inner, path).await
            }
        })
    }
}

#[tokio::test]
async fn a_failed_persistence_can_be_retried_even_if_it_committed() {
    for committed in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(FailingSetActive {
            inner: InMemoryFactoryStateStore::new(),
            fail: std::sync::atomic::AtomicBool::new(true),
            commit_before_error: committed,
        });
        let services = AppServices {
            tickets: Arc::new(InMemoryTicketRepository::new()),
            human_actions: Default::default(),
            sessions: Arc::new(InMemorySessionGateway::new()),
            session_store: Arc::new(InMemorySessionStore::new()),
            transcripts: Arc::new(InMemoryTranscriptStore::new()),
            escalations: Arc::new(InMemoryEscalationStore::new()),
            factory_state: store.clone(),
            fanout: InMemoryFanout::shared(64),
            client: Arc::new(OpenCodeClient::new("http://127.0.0.1:1").expect("client")),
            registry: SessionRegistry::new(),
            project: ProjectHandle::new(None),
            boot_binding: None,
            binding_lock: Default::default(),
            projects_root: Some(root.path().to_path_buf()),
            triggers: None,
            project_bootstrapper: Arc::new(TestBootstrap::default()),
            bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
            prd_proof_verifier: Some(Arc::new(unicron_server::prd::StructuralPrdProofVerifier)),
            best_practices_library: None,
            active_ticket_limit: 3,
            terminal_env_override: Some(false),
            terminal_allowed_hosts: Vec::new(),
            host_tools: Arc::new(unicron_server::hosttools::DirectHostToolBackend::new()),
        };
        let app = TestApp {
            router: build_router(services.clone()),
            services,
            transcripts: Arc::new(InMemoryTranscriptStore::new()),
            bootstrap: Arc::new(TestBootstrap::default()),
        };

        // The create fails at the persisted-binding write.
        let mut events = app.services.fanout.subscribe();
        let (status, refusal) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refusal}");
        assert_eq!(refusal["code"], "storage", "{refusal}");
        assert!(matches!(
            events.try_recv(),
            Ok(unicron_server::dto::BoardEvent::Refresh)
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(unicron_server::dto::BoardEvent::Refresh)
        ));
        let (_, board) = get(&app, "/api/board").await;
        assert_eq!(
            board["project_creation"],
            json!({"name": "alpha", "step": "preparing", "active": false})
        );

        let project_dir = root.path().join("alpha");
        assert!(project_dir.join("openspec").is_dir());
        if committed {
            assert_eq!(
                store.inner.get_active().await.unwrap(),
                Some(project_dir.to_string_lossy().into_owned())
            );
        }

        let (status, project) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
        assert_eq!(status, StatusCode::CREATED, "{project}");
        assert!(!project_dir.join(".unicron-creation-pending").exists());
        assert!(
            !root.path().join(".unicron-creation-pending-alpha").exists(),
            "the sibling pending marker is cleaned up"
        );
        assert_eq!(app.services.project.get(), Some(project_dir.clone()));
        assert_eq!(
            store.inner.get_active().await.unwrap(),
            Some(project_dir.to_string_lossy().into_owned())
        );
        let (status, _) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
}

#[tokio::test]
async fn a_resumed_create_preserves_the_folder_when_bootstrap_fails() {
    for committed in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(FailingSetActive {
            inner: InMemoryFactoryStateStore::new(),
            fail: std::sync::atomic::AtomicBool::new(true),
            commit_before_error: committed,
        });
        let bootstrap = Arc::new(TestBootstrap::default());
        let services = AppServices {
            tickets: Arc::new(InMemoryTicketRepository::new()),
            human_actions: Default::default(),
            sessions: Arc::new(InMemorySessionGateway::new()),
            session_store: Arc::new(InMemorySessionStore::new()),
            transcripts: Arc::new(InMemoryTranscriptStore::new()),
            escalations: Arc::new(InMemoryEscalationStore::new()),
            factory_state: store.clone(),
            fanout: InMemoryFanout::shared(64),
            client: Arc::new(OpenCodeClient::new("http://127.0.0.1:1").expect("client")),
            registry: SessionRegistry::new(),
            project: ProjectHandle::new(None),
            boot_binding: None,
            binding_lock: Default::default(),
            projects_root: Some(root.path().to_path_buf()),
            triggers: None,
            project_bootstrapper: bootstrap.clone(),
            bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
            prd_proof_verifier: Some(Arc::new(unicron_server::prd::StructuralPrdProofVerifier)),
            best_practices_library: None,
            active_ticket_limit: 3,
            terminal_env_override: Some(false),
            terminal_allowed_hosts: Vec::new(),
            host_tools: Arc::new(unicron_server::hosttools::DirectHostToolBackend::new()),
        };
        let app = TestApp {
            router: build_router(services.clone()),
            services,
            transcripts: Arc::new(InMemoryTranscriptStore::new()),
            bootstrap,
        };

        let (status, refusal) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refusal}");
        assert_eq!(refusal["code"], "storage", "{refusal}");

        let project_dir = root.path().join("alpha");
        let marker = root.path().join(".unicron-creation-pending-alpha");
        assert!(project_dir.join("openspec").is_dir());
        assert!(marker.is_file());

        app.bootstrap
            .fail(BootstrapStep::OpencodeInit, "resumed bootstrap failed");
        let mut events = app.services.fanout.subscribe();
        let (status, refusal) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refusal}");
        assert_eq!(refusal["code"], "project_bootstrap", "{refusal}");
        assert!(matches!(
            events.try_recv(),
            Ok(unicron_server::dto::BoardEvent::Refresh)
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(unicron_server::dto::BoardEvent::Refresh)
        ));
        let (_, board) = get(&app, "/api/board").await;
        assert_eq!(
            board["project_creation"],
            json!({"name": "alpha", "step": "preparing", "active": false})
        );
        assert!(project_dir.join("openspec").is_dir());
        assert!(
            marker.is_file(),
            "resumed bootstrap failure kept the pending folder"
        );

        app.bootstrap.clear_failure();
        let (status, project) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
        assert_eq!(status, StatusCode::CREATED, "{project}");
        assert!(!marker.exists());
        assert_eq!(
            store.inner.get_active().await.unwrap(),
            Some(project_dir.to_string_lossy().into_owned())
        );
    }
}

/// A fresh server wiring over the same stores with an empty live registry —
/// what a restart looks like after the previous server closed sessions.
fn restarted_services(app: &TestApp) -> AppServices {
    AppServices {
        tickets: app.services.tickets.clone(),
        human_actions: Default::default(),
        sessions: app.services.sessions.clone(),
        session_store: app.services.session_store.clone(),
        transcripts: app.services.transcripts.clone(),
        escalations: app.services.escalations.clone(),
        factory_state: app.services.factory_state.clone(),
        fanout: app.services.fanout.clone(),
        client: app.services.client.clone(),
        registry: SessionRegistry::new(),
        project: app.services.project.clone(),
        boot_binding: app.services.boot_binding.clone(),
        binding_lock: app.services.binding_lock.clone(),
        projects_root: app.services.projects_root.clone(),
        triggers: app.services.triggers.clone(),
        project_bootstrapper: app.services.project_bootstrapper.clone(),
        bootstrap_lock: app.services.bootstrap_lock.clone(),
        prd_proof_verifier: app.services.prd_proof_verifier.clone(),
        best_practices_library: app.services.best_practices_library.clone(),
        active_ticket_limit: app.services.active_ticket_limit,
        terminal_env_override: app.services.terminal_env_override,
        terminal_allowed_hosts: app.services.terminal_allowed_hosts.clone(),
        host_tools: app.services.host_tools.clone(),
    }
}

#[tokio::test]
async fn session_model_and_persisted_closed_state_survive_restart() {
    let (_dir, project) = tmp_project();
    let (base, server, _down) = stub_opencode().await;
    let app = test_app_with_client(&project, &base);
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "restart proof"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();

    let model = "litellm/deepseek-ai/DeepSeek-V4-Flash#high";
    let (status, session) = post(
        &app,
        &format!("/api/tickets/{id}/sessions"),
        json!({"model": model}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{session}");
    assert_eq!(session["model"], model);
    assert_eq!(session["closed"], false);
    assert!(session["closed_at"].is_null());

    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["sessions"][0]["model"], model);
    assert_eq!(detail["sessions"][0]["closed"], false);
    assert!(detail["sessions"][0]["closed_at"].is_null());

    let (status, stopped) = post(&app, &format!("/api/tickets/{id}/stop"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["closed"], 1);

    // A restarted server has no live registry entries; the persisted session
    // records still carry the model, closed flag, and closure timestamp.
    let restarted = restarted_services(&app);
    let ticket_id: uuid::Uuid = id.parse().unwrap();
    let detail = restarted.ticket_detail(ticket_id).await.unwrap();
    assert_eq!(detail.sessions.len(), 1);
    assert_eq!(detail.sessions[0].model.as_deref(), Some(model));
    assert!(detail.sessions[0].closed);
    assert!(detail.sessions[0].closed_at.is_some());
    assert!(!detail.sessions[0].active);
    server.abort();
}

#[tokio::test]
async fn live_transcript_paginates_sorts_oldest_first_and_drops_blank_rows() {
    let app = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get(
            move |axum::extract::Query(query): axum::extract::Query<
                std::collections::HashMap<String, String>,
            >| async move {
                if query.contains_key("cursor") {
                    (
                        StatusCode::OK,
                        axum::Json(json!({"data": [
                            {"type": "assistant", "id": "msg_2",
                             "time": {"created": 1700000002000i64},
                             "agent": "stub",
                             "model": {"providerID": "litellm", "id": "model-a"},
                             "content": [{"type": "text", "text": "second"}]}
                        ]})),
                    )
                } else {
                    (
                        StatusCode::OK,
                        axum::Json(json!({
                            "data": [
                                {"type": "assistant", "id": "msg_3",
                                 "time": {"created": 1700000003000i64},
                                 "agent": "stub",
                                 "model": {"providerID": "litellm", "id": "model-a"},
                                 "content": [{"type": "text", "text": "third"}]},
                                {"type": "mystery", "id": "msg_blank",
                                 "time": {"created": 1700000002500i64}},
                                {"type": "user", "id": "msg_1",
                                 "time": {"created": 1700000001000i64},
                                 "text": "first"},
                                {"type": "system", "id": "msg_sys",
                                 "time": {"created": 1700000000500i64},
                                 "text": "system prompt"}
                            ],
                            "cursor": {"next": "page-2"}
                        })),
                    )
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_dir, project) = tmp_project();
    let test_app = test_app_with_client(&project, &base);
    let (_, ticket) = post(&test_app, "/api/tickets", json!({"title": "pages"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let (_, session) = post(&test_app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap().to_string();

    let (status, transcript) = get(
        &test_app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert!(transcript["error"].is_null(), "{transcript}");
    let messages = transcript["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4, "{transcript}");
    let roles: Vec<&str> = messages
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, vec!["system", "user", "assistant", "assistant"]);
    let texts: Vec<&str> = messages
        .iter()
        .map(|message| message["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, vec!["system prompt", "first", "second", "third"]);
    let times: Vec<&str> = messages
        .iter()
        .map(|message| message["at"].as_str().unwrap())
        .collect();
    let mut sorted = times.clone();
    sorted.sort();
    assert_eq!(times, sorted);
    assert!(
        messages.iter().all(|message| message["role"] != "mystery"),
        "blank unknown message is filtered: {transcript}"
    );

    server.abort();
}

#[tokio::test]
async fn closed_session_empty_live_list_returns_all_stored_entries_chronologically() {
    let app = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get(|| async { axum::Json(json!({"data": []})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_dir, project) = tmp_project();
    let test_app = test_app_with_client(&project, &base);
    let (_, ticket) = post(
        &test_app,
        "/api/tickets",
        json!({"title": "closed fallback"}),
    )
    .await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let (_, session) = post(&test_app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap().to_string();

    let base_time =
        chrono::DateTime::<chrono::Utc>::from_timestamp_millis(1_700_000_000_000).unwrap();
    let entry = |speaker: &str, content: &str, offset_ms: i64| unicron_core::TranscriptEntry {
        speaker: speaker.to_string(),
        content: content.to_string(),
        at: base_time + chrono::Duration::milliseconds(offset_ms),
        model: None,
        previous_model: None,
        tools: Vec::new(),
    };
    // Store in reverse chronological order, with reasoning and blank rows
    // mixed in: the fallback must return every valid row, sorted oldest-first.
    for index in (0..70i64).rev() {
        let speaker = match index % 3 {
            0 => "user",
            1 => "assistant",
            _ => "idle",
        };
        let content = if speaker == "idle" {
            "Run succeeded".to_string()
        } else {
            format!("entry {index}")
        };
        test_app
            .transcripts
            .append(&session_id, &entry(speaker, &content, index * 1_000))
            .await
            .unwrap();
    }
    test_app
        .transcripts
        .append(
            &session_id,
            &entry("reasoning", "private reasoning", 80_000),
        )
        .await
        .unwrap();
    test_app
        .transcripts
        .append(&session_id, &entry("assistant", "   ", 81_000))
        .await
        .unwrap();

    let (status, transcript) = get(
        &test_app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert!(transcript["error"].is_null(), "{transcript}");
    let messages = transcript["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 70, "no row cap or reasoning/blank rows");
    assert!(
        !transcript.to_string().contains("private reasoning"),
        "{transcript}"
    );
    let times: Vec<&str> = messages
        .iter()
        .map(|message| message["at"].as_str().unwrap())
        .collect();
    let mut sorted = times.clone();
    sorted.sort();
    assert_eq!(times, sorted, "fallback is chronological oldest-first");
    for (index, message) in messages.iter().enumerate() {
        match index % 3 {
            1 => assert_eq!(message["text"], format!("entry {index}")),
            2 => assert_eq!(message["text"], "Run succeeded"),
            _ => assert_eq!(message["text"], format!("entry {index}")),
        }
    }

    server.abort();
}

#[tokio::test]
async fn snapshot_maps_system_and_tool_summaries_and_excludes_reasoning() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let down = Arc::new(AtomicBool::new(false));
    let kill = down.clone();
    let messages = json!({
        "data": [
            {"type": "user", "id": "msg_u1",
             "time": {"created": 1700000000000i64}, "text": "prompt"},
            {"type": "system", "id": "msg_sys",
             "time": {"created": 1700000000500i64}, "text": "system rules"},
            {"type": "assistant", "id": "msg_a1",
             "time": {"created": 1700000001000i64},
             "agent": "stub",
             "model": {"providerID": "litellm", "id": "model-a", "variant": "high"},
             "content": [
                 {"type": "reasoning", "text": "secret thinking"},
                 {"type": "tool", "id": "call_1", "name": "shell",
                  "state": {"status": "completed", "input": {"command": "ls"},
                            "content": [{"type": "text", "text": "ok"}], "metadata": {}},
                  "time": {"created": 1700000001000i64}}
             ]},
            {"type": "mystery", "id": "msg_blank",
             "time": {"created": 1700000001200i64}},
            {"type": "assistant", "id": "msg_a2",
             "time": {"created": 1700000001500i64},
             "agent": "stub",
             "model": {"providerID": "litellm", "id": "model-a"},
             "content": [{"type": "reasoning", "text": "only private"}]}
        ]
    });
    let app = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get(move || {
            let down = kill.clone();
            let messages = messages.clone();
            async move {
                if down.load(Ordering::SeqCst) {
                    return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(Value::Null));
                }
                (StatusCode::OK, axum::Json(messages))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_dir, project) = tmp_project();
    let test_app = test_app_with_client(&project, &base);
    let (_, ticket) = post(
        &test_app,
        "/api/tickets",
        json!({"title": "snapshot mapping"}),
    )
    .await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let (_, session) = post(&test_app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap().to_string();

    let (status, stopped) = post(&test_app, &format!("/api/tickets/{id}/stop"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["closed"], 1);

    let stored = test_app.transcripts.read(&session_id).await.unwrap();
    let speakers: Vec<&str> = stored.iter().map(|entry| entry.speaker.as_str()).collect();
    assert_eq!(speakers, vec!["user", "system", "assistant"]);
    assert_eq!(stored[1].content, "system rules");
    assert_eq!(stored[2].content, "[tool shell — completed]");
    assert_eq!(stored[0].at.timestamp_millis(), 1_700_000_000_000);
    assert_eq!(stored[1].at.timestamp_millis(), 1_700_000_000_500);
    assert_eq!(stored[2].at.timestamp_millis(), 1_700_000_001_000);

    // Once OpenCode is gone the fallback returns the complete chronological
    // snapshot with system/tool content and no reasoning or blank rows.
    down.store(true, Ordering::SeqCst);
    let (status, transcript) = get(
        &test_app,
        &format!("/api/tickets/{id}/sessions/{session_id}/transcript"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transcript}");
    assert!(transcript["error"].is_null(), "{transcript}");
    let messages = transcript["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3, "{transcript}");
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[1]["role"], "system");
    assert_eq!(messages[1]["text"], "system rules");
    assert_eq!(messages[2]["role"], "assistant");
    assert_eq!(messages[2]["text"], "[tool shell — completed]");
    assert!(
        !transcript.to_string().contains("secret thinking")
            && !transcript.to_string().contains("only private"),
        "{transcript}"
    );

    server.abort();
}

#[tokio::test]
async fn ticket_detail_exposes_verification_plan_lifecycle_and_honest_suite_fields() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "field proof"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    let mut stored = app.services.tickets.get(id).await.unwrap().unwrap();
    stored.attach_verification_plan(unicron_core::test_support::passing_verification_plan(false));
    let mut results = unicron_core::test_support::passing_results(false);
    results.residual_risk = Some("manual visual check pending".to_string());
    if let Some(unit) = results.unit.as_mut() {
        unit.residual_risk = Some("unit residual risk".to_string());
    }
    stored.attach_test_results(results);
    let mut lifecycle = unicron_core::test_support::passing_lifecycle("add-dashboard");
    lifecycle.cleaned = vec!["core.123".to_string()];
    stored.record_lifecycle(lifecycle);
    app.services.tickets.save(&mut stored).await.unwrap();

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(
        detail["verification_plan"]["unit"]["command"], "cargo test --unit",
        "{detail}"
    );
    assert_eq!(detail["verification_plan"]["integration"]["runnable"], true);
    assert_eq!(
        detail["verification_plan"]["unit"]["test_paths"],
        json!(["tests/unit.rs"])
    );
    assert_eq!(
        detail["verification_plan"]["unit"]["evidence"],
        "unit command dry-run confirmed in the execution environment (environment-preflight.json)"
    );
    assert!(
        detail["verification_plan"]["environment"]
            .as_str()
            .is_some_and(|environment| !environment.is_empty()),
        "{detail}"
    );

    let lifecycle = &detail["lifecycle"];
    assert_eq!(lifecycle["change_id"], "add-dashboard", "{detail}");
    assert_eq!(lifecycle["completed"], true);
    assert_eq!(lifecycle["archived"], true);
    assert_eq!(
        lifecycle["archive_path"],
        "openspec/changes/archive/2026-12-23-add-dashboard"
    );
    assert_eq!(lifecycle["specs_synced"], json!(["demo-capability"]));
    assert_eq!(lifecycle["committed"], true);
    assert_eq!(
        lifecycle["commit_sha"],
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert_eq!(lifecycle["branch"], "main");
    assert_eq!(lifecycle["cleaned"], json!(["core.123"]));
    assert_eq!(lifecycle["guidance_updated"], true);
    assert!(lifecycle["error"].is_null());
    assert!(lifecycle["at"].as_str().is_some_and(|at| !at.is_empty()));

    let results = &detail["test_results"];
    assert_eq!(results["residual_risk"], "manual visual check pending");
    assert_eq!(results["unit"]["status"], "executed", "{detail}");
    assert_eq!(results["unit"]["residual_risk"], "unit residual risk");
    assert!(
        results["unit"]["evidence"]
            .as_array()
            .is_some_and(|e| !e.is_empty())
    );
    assert!(
        results["integration"]["evidence"]
            .as_array()
            .is_some_and(|e| !e.is_empty())
    );
}

#[tokio::test]
async fn ticket_detail_exposes_definition_of_ready_refusal_criteria() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "refused ready", "change_id": "add-dashboard"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    app.services
        .advance(id, unicron_core::Status::Ready)
        .await
        .expect("ready");
    app.services.approve(id, "reviewer").await.expect("approve");

    // Record the atomicity input and clear the attached plan so the next
    // advance records a detailed refusal for the verification plan.
    let mut stored = app.services.tickets.get(id).await.unwrap().unwrap();
    stored.record_atomicity(
        true,
        "tasks.md breaks the change into atomic work",
        unicron_core::Actor::system(),
    );
    stored.verification_plan = None;
    app.services.tickets.save(&mut stored).await.unwrap();
    let refusal = app
        .services
        .advance(id, unicron_core::Status::Implementing)
        .await
        .expect_err("missing plan refuses ready");
    assert_eq!(refusal.code, "gate_refused");

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let dor = &detail["definition_of_ready_refusal"];
    assert_eq!(dor["gate"], "definition_of_ready", "{detail}");
    assert_eq!(dor["decided_by"], "rule-engine", "{detail}");
    assert!(
        dor["at"].as_str().is_some_and(|at| !at.is_empty()),
        "{detail}"
    );
    let criteria = dor["unmet_criteria"].as_array().expect("criteria");
    assert!(!criteria.is_empty(), "{detail}");
    assert!(
        criteria
            .iter()
            .any(|c| c.as_str().is_some_and(|c| c.contains("verification plan"))),
        "{detail}"
    );

    // Fixing the plan and passing the gate clears the old refusal from detail.
    let mut stored = app.services.tickets.get(id).await.unwrap().unwrap();
    stored.attach_verification_plan(unicron_core::test_support::passing_verification_plan(false));
    app.services.tickets.save(&mut stored).await.unwrap();
    app.services
        .advance(id, unicron_core::Status::Implementing)
        .await
        .expect("ready advances");
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert!(detail["definition_of_ready_refusal"].is_null(), "{detail}");
}

#[tokio::test]
async fn ticket_detail_exposes_best_practices_audit_records() {
    use unicron_core::{
        Actor, BestPracticesAudit, KeptPieceAudit, OmittedPieceAudit, PracticeAttestation,
        QaAdherence, StepOutcome,
    };

    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "audit proof"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    // A fresh ticket carries the empty audit list.
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["best_practices_audit"], json!([]), "{detail}");

    let mut stored = app.services.tickets.get(id).await.unwrap().unwrap();

    let mut implementer = BestPracticesAudit::new(ActorRole::Implementer);
    implementer.outcome = StepOutcome::Completed;
    implementer.task_model = Some("litellm/deepseek-ai/DeepSeek-V4-Flash#high".to_string());
    implementer.task_effort = Some("high".to_string());
    implementer.selection_model = Some("provider/selector".to_string());
    implementer.selection_effort = Some("default".to_string());
    implementer.memory_version = Some("sha256:abc".to_string());
    implementer.memory_path = Some(".unicron/memory/implementer.md".to_string());
    implementer.memory_rebuilt = true;
    implementer.selected_documents = vec!["vol-01-code".to_string()];
    implementer.requested_pieces = vec![
        "vol-01-code#1-1-clarity".to_string(),
        "vol-01-code#2-3-tests".to_string(),
        "vol-01-code#10-dup".to_string(),
        "vol-01-code#11-unknown".to_string(),
    ];
    let mut applied = KeptPieceAudit::new("vol-01-code#1-1-clarity", "vol-01-code", 42);
    applied.attestation = PracticeAttestation::applied("added focused tests");
    let missing = KeptPieceAudit::new("vol-01-code#2-3-tests", "vol-01-code", 11);
    implementer.kept_pieces = vec![applied, missing];
    implementer.omitted_pieces = vec![
        OmittedPieceAudit::duplicate_or_subsumed("vol-01-code#10-dup", "vol-01-code", 80),
        OmittedPieceAudit::unknown("vol-01-code#11-unknown"),
    ];
    implementer.total_chars = 53;
    implementer.selection_ran = true;
    stored.record_best_practices_audit(
        Actor::agent(ActorRole::Implementer, "impl-session"),
        implementer,
    );

    let mut verifier_pass = BestPracticesAudit::new(ActorRole::Verifier);
    verifier_pass.outcome = StepOutcome::Failed;
    verifier_pass.failure_stage = Some("transcript_fetch".to_string());
    verifier_pass.qa_adherence = Some(QaAdherence::passed(Some(
        "guardrails satisfied".to_string(),
    )));
    stored.record_best_practices_audit(
        Actor::agent(ActorRole::Verifier, "verifier-pass"),
        verifier_pass,
    );

    let mut verifier_fail = BestPracticesAudit::new(ActorRole::Verifier);
    verifier_fail.qa_adherence = Some(QaAdherence::failed("missing integration tests"));
    stored.record_best_practices_audit(
        Actor::agent(ActorRole::Verifier, "verifier-fail"),
        verifier_fail,
    );

    let mut verifier_missing = BestPracticesAudit::new(ActorRole::Verifier);
    verifier_missing.selection_skipped_reason = Some("no library configured".to_string());
    verifier_missing.qa_adherence = Some(QaAdherence::Missing);
    stored.record_best_practices_audit(
        Actor::agent(ActorRole::Verifier, "verifier-missing"),
        verifier_missing,
    );

    app.services.tickets.save(&mut stored).await.unwrap();

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let audits = detail["best_practices_audit"].as_array().unwrap();
    assert_eq!(audits.len(), 4, "{detail}");

    let first = &audits[0];
    assert_eq!(first["role"], "implementer");
    assert_eq!(first["outcome"], "completed");
    assert_eq!(
        first["task_model"],
        "litellm/deepseek-ai/DeepSeek-V4-Flash#high"
    );
    assert_eq!(first["task_effort"], "high");
    assert_eq!(first["selection_model"], "provider/selector");
    assert_eq!(first["selection_effort"], "default");
    assert_eq!(first["selected_documents"], json!(["vol-01-code"]));
    assert_eq!(
        first["requested_pieces"],
        json!([
            "vol-01-code#1-1-clarity",
            "vol-01-code#2-3-tests",
            "vol-01-code#10-dup",
            "vol-01-code#11-unknown"
        ])
    );
    assert_eq!(first["memory_version"], "sha256:abc");
    assert_eq!(first["memory_path"], ".unicron/memory/implementer.md");
    assert_eq!(first["memory_reused"], false);
    assert_eq!(first["memory_rebuilt"], true);
    assert!(first.get("budget_chars").is_none(), "{detail}");
    assert!(first.get("selection_reused").is_none(), "{detail}");
    assert_eq!(first["kept_pieces"][0]["id"], "vol-01-code#1-1-clarity");
    assert_eq!(first["kept_pieces"][0]["document_id"], "vol-01-code");
    assert_eq!(first["kept_pieces"][0]["chars"], 42);
    assert_eq!(first["kept_pieces"][0]["attestation"]["status"], "applied");
    assert_eq!(
        first["kept_pieces"][0]["attestation"]["evidence"],
        "added focused tests"
    );
    assert_eq!(first["kept_pieces"][1]["attestation"]["status"], "missing");
    assert!(first["kept_pieces"][1]["attestation"]["evidence"].is_null());
    assert_eq!(first["omitted_pieces"][0]["reason"], "duplicate_subsumed");
    assert_eq!(first["omitted_pieces"][1]["reason"], "unknown");
    assert_eq!(first["total_chars"], 53);
    assert_eq!(first["selection_ran"], true);
    assert!(first["selection_skipped_reason"].is_null());
    assert!(first["qa_adherence"].is_null());
    assert!(first["timestamp"].as_str().is_some_and(|t| !t.is_empty()));

    let pass = &audits[1];
    assert_eq!(pass["role"], "verifier");
    assert_eq!(pass["outcome"], "failed");
    assert_eq!(pass["failure_stage"], "transcript_fetch");
    assert_eq!(pass["qa_adherence"]["status"], "pass");
    assert_eq!(pass["qa_adherence"]["detail"], "guardrails satisfied");

    let fail = &audits[2];
    assert_eq!(fail["qa_adherence"]["status"], "fail");
    assert_eq!(fail["qa_adherence"]["detail"], "missing integration tests");

    let missing = &audits[3];
    assert_eq!(missing["selection_ran"], false);
    assert_eq!(missing["memory_reused"], false);
    assert_eq!(missing["memory_rebuilt"], false);
    assert!(missing["memory_version"].is_null());
    assert!(missing["memory_path"].is_null());
    assert_eq!(missing["selection_skipped_reason"], "no library configured");
    assert_eq!(missing["qa_adherence"]["status"], "missing");
    assert!(missing["qa_adherence"]["detail"].is_null());
}

#[tokio::test]
async fn legacy_audit_json_decodes_safely_through_ticket_detail() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (status, created) = post(&app, "/api/tickets", json!({"title": "legacy audit"})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id: unicron_core::TicketId = created["id"].as_str().unwrap().parse().unwrap();
    let stored = app.services.tickets.get(id).await.unwrap().unwrap();

    // Simulate a legacy persisted ticket JSON carrying pre-project-memory
    // audit fields and an `over_budget` omission reason.
    let mut ticket_json = serde_json::to_value(&stored).unwrap();
    ticket_json["events"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "sequence": stored.events.len() as u64 + 1,
            "ticket_id": id.to_string(),
            "at": "2026-01-01T00:00:00Z",
            "actor": {"role": "implementer", "name": "legacy-session"},
            "kind": {
                "event": "best_practices_audit",
                "audit": {
                    "role": "implementer",
                    "outcome": "completed",
                    "budget_chars": 100,
                    "selection_reused": true,
                    "total_chars": 7,
                    "omitted_pieces": [
                        {"id": "legacy#big", "document_id": "legacy", "chars": 500, "reason": "over_budget"}
                    ],
                    "timestamp": "2026-01-01T00:00:00Z"
                }
            }
        }));
    ticket_json["next_sequence"] = json!(stored.events.len() as u64 + 1);
    let mut legacy_ticket: unicron_core::Ticket = serde_json::from_value(ticket_json).unwrap();
    app.services.tickets.save(&mut legacy_ticket).await.unwrap();

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let audits = detail["best_practices_audit"].as_array().unwrap();
    assert_eq!(audits.len(), 1, "{detail}");
    let audit = &audits[0];
    assert_eq!(audit["role"], "implementer");
    assert_eq!(audit["omitted_pieces"][0]["id"], "legacy#big");
    assert_eq!(audit["omitted_pieces"][0]["reason"], "unknown");
    assert_eq!(audit["total_chars"], 7);
    assert_eq!(audit["memory_reused"], false);
    assert_eq!(audit["memory_rebuilt"], false);
    assert!(audit["memory_version"].is_null());
    assert!(audit["memory_path"].is_null());
    assert!(audit.get("budget_chars").is_none(), "{detail}");
    assert!(audit.get("selection_reused").is_none(), "{detail}");
}

#[tokio::test]
async fn blocked_transition_finalizes_open_sessions_idempotently() {
    let (_dir, project) = tmp_project();
    let (base, server, _down) = stub_opencode().await;
    let app = test_app_with_client(&project, &base);
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "block finalize"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let ticket_id: unicron_core::TicketId = id.parse().unwrap();
    let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap().to_string();

    let (status, blocked) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({"case": "failing_tests", "reason": "suite red"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");
    assert_eq!(blocked["status"], "blocked");

    // The terminal transition snapshots then closes the open session and
    // records the persisted closure.
    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["sessions"][0]["closed"], true, "{detail}");
    assert!(
        detail["sessions"][0]["closed_at"]
            .as_str()
            .is_some_and(|at| !at.is_empty()),
        "{detail}"
    );
    assert!(app.services.registry.open_for_ticket(&ticket_id).is_empty());
    let records = app
        .services
        .session_store
        .list_session_records_for_ticket(ticket_id)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert!(records[0].closed);
    assert!(records[0].closed_at.is_some());
    let stored = app.transcripts.read(&session_id).await.unwrap();
    assert_eq!(stored.len(), 2, "snapshot captured the stub transcript");

    // Re-finalizing already closed sessions is a no-op: no duplicate
    // snapshot, close, or closure record.
    let closed = app
        .services
        .finalize_ticket_sessions(ticket_id)
        .await
        .unwrap();
    assert_eq!(closed, 0);
    let stored_again = app.transcripts.read(&session_id).await.unwrap();
    assert_eq!(stored_again, stored);
    let records_again = app
        .services
        .session_store
        .list_session_records_for_ticket(ticket_id)
        .await
        .unwrap();
    assert_eq!(records_again[0].closed_at, records[0].closed_at);

    server.abort();
}

#[tokio::test]
async fn done_transition_finalizes_open_sessions() {
    let (_dir, project) = tmp_project();
    let (base, server, _down) = stub_opencode().await;
    let app = test_app_with_client(&project, &base);

    let mut ticket = unicron_core::test_support::verifying_ticket();
    ticket.attach_test_results(unicron_core::test_support::passing_results(false));
    ticket.attach_intent_proof(unicron_core::test_support::passing_intent_proof(
        unicron_core::test_support::CHANGE_ID,
    ));
    ticket.record_lifecycle(unicron_core::test_support::passing_lifecycle(
        unicron_core::test_support::CHANGE_ID,
    ));
    unicron_core::test_support::walk_to(
        &mut ticket,
        unicron_core::Status::PrivacyComplianceEngineer,
    );
    ticket.project = Some(project.to_string_lossy().into_owned());
    app.services.tickets.save(&mut ticket).await.unwrap();
    let id = ticket.id.to_string();

    let (status, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    assert_eq!(status, StatusCode::CREATED, "{session}");
    let session_id = session["session_id"].as_str().unwrap().to_string();
    let mut events = app.services.fanout.subscribe();

    let (status, done) = post(
        &app,
        &format!("/api/tickets/{id}/advance"),
        json!({"to": "done"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["status"], "done");
    let activity = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            match events.recv().await.unwrap() {
                BoardEvent::SessionActivity {
                    session_id: event_id,
                    generating,
                    ..
                } if event_id == session_id && !generating => {
                    break;
                }
                _ => {}
            }
        }
    })
    .await;
    assert!(
        activity.is_ok(),
        "terminal finalization must publish SessionActivity"
    );

    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["sessions"][0]["closed"], true, "{detail}");
    assert_eq!(detail["lifecycle"]["completed"], true, "{detail}");
    assert_eq!(
        detail["verification_plan"]["unit"]["runnable"], true,
        "{detail}"
    );
    assert!(app.services.registry.open_for_ticket(&ticket.id).is_empty());
    let stored = app.transcripts.read(&session_id).await.unwrap();
    assert_eq!(
        stored.len(),
        3,
        "done transition snapshot captured transcript plus ticket context"
    );
    assert_eq!(stored[0].speaker, "context");
    assert!(
        stored[0].content.contains("Ship login"),
        "{}",
        stored[0].content
    );
    assert!(
        stored[0].content.contains("add-login"),
        "{}",
        stored[0].content
    );
    assert!(
        stored[0].content.contains("INVEST"),
        "{}",
        stored[0].content
    );

    server.abort();
}

#[tokio::test]
async fn reused_session_still_finalizes_once_on_done() {
    let (_dir, project) = tmp_project();
    let (base, server, _down) = stub_opencode().await;
    let app = test_app_with_client(&project, &base);

    let mut ticket = unicron_core::test_support::verifying_ticket();
    ticket.attach_test_results(unicron_core::test_support::passing_results(false));
    ticket.attach_intent_proof(unicron_core::test_support::passing_intent_proof(
        unicron_core::test_support::CHANGE_ID,
    ));
    ticket.record_lifecycle(unicron_core::test_support::passing_lifecycle(
        unicron_core::test_support::CHANGE_ID,
    ));
    unicron_core::test_support::walk_to(
        &mut ticket,
        unicron_core::Status::PrivacyComplianceEngineer,
    );
    ticket.project = Some(project.to_string_lossy().into_owned());
    app.services.tickets.save(&mut ticket).await.unwrap();
    let ticket_id = ticket.id;

    // One open session for the ticket+role. Its opened_at is after the last
    // ticket save, but its step marker is before it: in-flight detection must
    // use the marker instead of opened_at.
    let handle = unicron_server::state::AgentSessions::open(
        app.services.sessions.as_ref(),
        unicron_core::SessionRequest {
            ticket_id,
            role: ActorRole::PrivacyComplianceEngineer,
            model: Some("test/model".to_string()),
            directory: Some(project.to_string_lossy().into_owned()),
        },
    )
    .await
    .unwrap();
    app.services
        .session_store
        .record_opened(&handle)
        .await
        .unwrap();
    app.services.registry.insert(handle.clone());
    app.services
        .session_store
        .mark_step_started(
            &handle.session_id,
            ticket.updated_at - chrono::Duration::seconds(5),
        )
        .await
        .unwrap();

    let admission = WorkGate::ensure_ready_for_role(
        &app.services,
        &ticket,
        ActorRole::PrivacyComplianceEngineer,
    )
    .await
    .expect("first step admits the reused session");
    assert_eq!(
        admission
            .reusable_session()
            .expect("reusable session")
            .handle
            .session_id,
        handle.session_id
    );
    drop(admission);

    // A completed step advances ticket.updated_at; the next step reuses the
    // same single session row and claims its marker again.
    let mut between = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    between.updated_at = chrono::Utc::now();
    app.services.tickets.save(&mut between).await.unwrap();
    let admission = WorkGate::ensure_ready_for_role(
        &app.services,
        &between,
        ActorRole::PrivacyComplianceEngineer,
    )
    .await
    .expect("second step reuses the same session");
    assert_eq!(
        admission
            .reusable_session()
            .expect("reusable session")
            .handle
            .session_id,
        handle.session_id
    );
    drop(admission);

    let records = app
        .services
        .session_store
        .list_session_records_for_ticket(ticket_id)
        .await
        .unwrap();
    assert_eq!(records.len(), 1, "reuse never duplicates the session row");
    assert!(
        records[0]
            .last_step_at
            .is_some_and(|at| at > between.updated_at),
        "the latest admission claimed a fresh step marker"
    );

    let id = ticket_id.to_string();
    let (status, done) = post(
        &app,
        &format!("/api/tickets/{id}/advance"),
        json!({"to": "done"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["status"], "done");

    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    let sessions = detail["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1, "reused session listed once: {detail}");
    assert_eq!(sessions[0]["session_id"], handle.session_id);
    assert_eq!(sessions[0]["closed"], true, "{detail}");
    let records = app
        .services
        .session_store
        .list_session_records_for_ticket(ticket_id)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert!(records[0].closed);
    assert!(records[0].closed_at.is_some());
    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        0,
        "terminal finalization closes the reused session exactly once"
    );
    server.abort();
}

#[tokio::test]
async fn snapshot_failure_leaves_session_open_on_terminal_transition() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "snapshot safety"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let ticket_id: unicron_core::TicketId = id.parse().unwrap();
    let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap().to_string();

    // OpenCode is unreachable, so the snapshot fails. The ticket still moves
    // to blocked, but the session must stay open rather than close and lose
    // its only transcript.
    let (status, blocked) = post(
        &app,
        &format!("/api/tickets/{id}/escalate"),
        json!({"case": "contradictory_requirements", "reason": "cannot decide"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked}");
    assert_eq!(blocked["status"], "blocked");

    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["sessions"][0]["closed"], false, "{detail}");
    assert!(detail["sessions"][0]["closed_at"].is_null(), "{detail}");
    assert_eq!(app.services.registry.open_for_ticket(&ticket_id).len(), 1);
    let records = app
        .services
        .session_store
        .list_session_records_for_ticket(ticket_id)
        .await
        .unwrap();
    assert!(!records[0].closed);
    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        0
    );
    assert!(app.transcripts.read(&session_id).await.unwrap().is_empty());
}

#[tokio::test]
async fn failed_delete_and_closure_write_leave_uncertain_sessions_retryable() {
    // Failed remote DELETE must leave the session open and report zero closures.
    let message_fetches = Arc::new(AtomicUsize::new(0));
    let fetch_clone = message_fetches.clone();
    let api = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get(move || {
            fetch_clone.fetch_add(1, Ordering::SeqCst);
            async {
                axum::Json(json!({"data": [{
                    "type": "assistant",
                    "id": "msg_1",
                    "time": {"created": 1700000000000i64},
                    "agent": "stub",
                    "content": [{"type": "text", "text": "before delete"}]
                }]}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let (_dir, project) = tmp_project();
    let mut app = test_app_with_client(&project, &base);
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "delete retry"})).await;
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    let inner_gateway = Arc::new(InMemorySessionGateway::new());
    let close_calls = Arc::new(AtomicUsize::new(0));
    let gateway = FinalizationGateway {
        inner: inner_gateway.clone(),
        close_failures: Arc::new(AtomicUsize::new(1)),
        close_calls: close_calls.clone(),
    };
    let inner_store = Arc::new(InMemorySessionStore::new());
    let store = Arc::new(FinalizationSessionStore {
        inner: inner_store.clone(),
        fail_record_closed: Arc::new(AtomicBool::new(false)),
    });
    let handle = unicron_core::SessionGateway::open(
        &*inner_gateway,
        unicron_core::SessionRequest {
            ticket_id,
            role: ActorRole::Implementer,
            model: None,
            directory: None,
        },
    )
    .await
    .unwrap();
    unicron_core::SessionStore::record_opened(&*inner_store, &handle)
        .await
        .unwrap();
    app.services.registry.insert(handle.clone());
    app.services.sessions = Arc::new(gateway);
    app.services.session_store = store.clone();

    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        0
    );
    assert_eq!(close_calls.load(Ordering::SeqCst), 1);
    assert!(
        !unicron_core::SessionStore::list_session_records_for_ticket(&*inner_store, ticket_id,)
            .await
            .unwrap()[0]
            .closed
    );

    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        1
    );
    assert_eq!(close_calls.load(Ordering::SeqCst), 2);
    assert_eq!(message_fetches.load(Ordering::SeqCst), 2);
    assert!(
        unicron_core::SessionStore::list_session_records_for_ticket(&*inner_store, ticket_id,)
            .await
            .unwrap()[0]
            .closed
    );
    server.abort();

    // Closure write failure: after remote DELETE succeeds, retry persists
    // closure without fetching or deleting the session again.
    let message_fetches = Arc::new(AtomicUsize::new(0));
    let fetch_clone = message_fetches.clone();
    let api = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get(move || {
            fetch_clone.fetch_add(1, Ordering::SeqCst);
            async {
                axum::Json(json!({"data": [{
                    "type": "assistant",
                    "id": "msg_2",
                    "time": {"created": 1700000000001i64},
                    "agent": "stub",
                    "content": [{"type": "text", "text": "before closure write"}]
                }]}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let (_dir, project) = tmp_project();
    let mut app = test_app_with_client(&project, &base);
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "write retry"})).await;
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();
    let inner_gateway = Arc::new(InMemorySessionGateway::new());
    let close_calls = Arc::new(AtomicUsize::new(0));
    let gateway = FinalizationGateway {
        inner: inner_gateway.clone(),
        close_failures: Arc::new(AtomicUsize::new(0)),
        close_calls: close_calls.clone(),
    };
    let inner_store = Arc::new(InMemorySessionStore::new());
    let store = Arc::new(FinalizationSessionStore {
        inner: inner_store.clone(),
        fail_record_closed: Arc::new(AtomicBool::new(true)),
    });
    let handle = unicron_core::SessionGateway::open(
        &*inner_gateway,
        unicron_core::SessionRequest {
            ticket_id,
            role: ActorRole::Implementer,
            model: None,
            directory: None,
        },
    )
    .await
    .unwrap();
    unicron_core::SessionStore::record_opened(&*inner_store, &handle)
        .await
        .unwrap();
    app.services.registry.insert(handle);
    app.services.sessions = Arc::new(gateway);
    app.services.session_store = store;

    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        0
    );
    assert_eq!(close_calls.load(Ordering::SeqCst), 1);
    assert_eq!(message_fetches.load(Ordering::SeqCst), 1);

    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        1
    );
    assert_eq!(close_calls.load(Ordering::SeqCst), 1);
    assert_eq!(message_fetches.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn restart_snapshot_saved_marker_accepts_typed_404_for_empty_200() {
    let api = axum::Router::new()
        .route(
            "/api/session/{session_id}/message",
            axum::routing::get(|| async { axum::Json(json!({"data": []})) }),
        )
        .route(
            "/api/session/{session_id}",
            axum::routing::get(|| async {
                (StatusCode::NOT_FOUND, axum::Json(json!({"error":"gone"})))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let (_dir, project) = tmp_project();
    let mut app = test_app_with_client(&project, &base);
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "crash restart"})).await;
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    let gateway = Arc::new(InMemorySessionGateway::new());
    let handle = unicron_core::SessionGateway::open(
        &*gateway,
        unicron_core::SessionRequest {
            ticket_id,
            role: ActorRole::Implementer,
            model: None,
            directory: None,
        },
    )
    .await
    .unwrap();
    let store = Arc::new(InMemorySessionStore::new());
    unicron_core::SessionStore::record_opened(&*store, &handle)
        .await
        .unwrap();
    unicron_core::SessionStore::mark_closing(&*store, &handle.session_id)
        .await
        .unwrap();
    app.services.registry = SessionRegistry::new();
    app.services.sessions = gateway;
    app.services.session_store = store.clone();

    app.transcripts
        .append(
            &handle.session_id,
            &unicron_core::TranscriptEntry {
                speaker: "assistant".to_string(),
                content: "durable before crash".to_string(),
                at: chrono::Utc::now(),
                model: None,
                previous_model: None,
                tools: Vec::new(),
            },
        )
        .await
        .unwrap();

    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        1
    );
    assert!(
        unicron_core::SessionStore::list_session_records_for_ticket(&*store, ticket_id,)
            .await
            .unwrap()[0]
            .closed
    );
    server.abort();
}

#[tokio::test]
async fn first_attempt_typed_404_snapshot_closes_session_and_preserves_durable_rows() {
    let api = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get(|| async {
            (StatusCode::NOT_FOUND, axum::Json(json!({"error":"gone"})))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let (_dir, project) = tmp_project();
    let mut app = test_app_with_client(&project, &base);
    let (_, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "gone before first finalize"}),
    )
    .await;
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    let gateway = Arc::new(InMemorySessionGateway::new());
    let handle = unicron_core::SessionGateway::open(
        &*gateway,
        unicron_core::SessionRequest {
            ticket_id,
            role: ActorRole::Implementer,
            model: None,
            directory: None,
        },
    )
    .await
    .unwrap();
    let store = Arc::new(InMemorySessionStore::new());
    unicron_core::SessionStore::record_opened(&*store, &handle)
        .await
        .unwrap();
    // No prior closing/snapshot_saved marker: this is the first finalization
    // attempt, where a typed 404 must still confirm the remote is gone.
    app.services.registry = SessionRegistry::new();
    app.services.sessions = gateway;
    app.services.session_store = store.clone();

    let durable = unicron_core::TranscriptEntry {
        speaker: "assistant".to_string(),
        content: "durable before 404".to_string(),
        at: chrono::Utc::now(),
        model: None,
        previous_model: None,
        tools: Vec::new(),
    };
    app.transcripts
        .append(&handle.session_id, &durable)
        .await
        .unwrap();

    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        1
    );
    assert!(app.services.registry.open_for_ticket(&ticket_id).is_empty());
    let records = unicron_core::SessionStore::list_session_records_for_ticket(&*store, ticket_id)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert!(records[0].closed);
    assert!(records[0].closed_at.is_some());
    assert_eq!(
        app.transcripts.read(&handle.session_id).await.unwrap(),
        vec![durable],
        "the failed fetch must preserve durable transcript rows"
    );
    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        0,
        "closed sessions must not be closed again"
    );
    server.abort();
}

#[tokio::test]
async fn typed_404_remote_close_records_closed_session() {
    let delete_calls = Arc::new(AtomicUsize::new(0));
    let delete_counter = delete_calls.clone();
    let api = axum::Router::new()
        .route(
            "/api/session/{session_id}/message",
            axum::routing::get(|| async {
                axum::Json(json!({"data": [{
                    "type": "assistant",
                    "id": "msg_1",
                    "time": {"created": 1700000000000i64},
                    "agent": "stub",
                    "content": [{"type": "text", "text": "before gone"}]
                }]}))
            }),
        )
        .route(
            "/api/session/{session_id}",
            axum::routing::get(|| async {
                (StatusCode::NOT_FOUND, axum::Json(json!({"error":"gone"})))
            })
            .delete(move || {
                let delete_counter = delete_counter.clone();
                async move {
                    delete_counter.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::NOT_FOUND, axum::Json(json!({"error":"gone"})))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let (_dir, project) = tmp_project();
    let mut app = test_app_with_client(&project, &base);
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "gone on delete"})).await;
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    let opener = Arc::new(InMemorySessionGateway::new());
    let handle = unicron_core::SessionGateway::open(
        &*opener,
        unicron_core::SessionRequest {
            ticket_id,
            role: ActorRole::Implementer,
            model: None,
            directory: None,
        },
    )
    .await
    .unwrap();
    let store = Arc::new(InMemorySessionStore::new());
    unicron_core::SessionStore::record_opened(&*store, &handle)
        .await
        .unwrap();
    app.services.registry.insert(handle.clone());
    app.services.sessions = Arc::new(unicron_orchestrator::OpenCodeSessionGateway::new(
        (*app.services.client).clone(),
        project.clone(),
    ));
    app.services.session_store = store.clone();

    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        1
    );
    assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
    assert!(app.services.registry.open_for_ticket(&ticket_id).is_empty());
    let records = unicron_core::SessionStore::list_session_records_for_ticket(&*store, ticket_id)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert!(records[0].closed);
    assert!(records[0].closed_at.is_some());
    assert_eq!(
        app.services
            .finalize_ticket_sessions(ticket_id)
            .await
            .unwrap(),
        0
    );
    assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn public_snapshot_treats_typed_404_as_already_closed_and_keeps_durable_rows() {
    let api = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get(|| async {
            (StatusCode::NOT_FOUND, axum::Json(json!({"error":"gone"})))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let (_dir, project) = tmp_project();
    let app = test_app_with_client(&project, &base);
    let (_, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "best effort snapshot gone"}),
    )
    .await;
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();
    let (_, session) = post(
        &app,
        &format!("/api/tickets/{ticket_id}/sessions"),
        json!({}),
    )
    .await;
    let session_id = session["session_id"].as_str().unwrap().to_string();

    let durable = unicron_core::TranscriptEntry {
        speaker: "assistant".to_string(),
        content: "durable before best effort 404".to_string(),
        at: chrono::Utc::now(),
        model: None,
        previous_model: None,
        tools: Vec::new(),
    };
    app.transcripts.append(&session_id, &durable).await.unwrap();

    app.services
        .snapshot_session_transcript(&session_id)
        .await
        .unwrap();
    assert_eq!(
        app.transcripts.read(&session_id).await.unwrap(),
        vec![durable]
    );
    server.abort();
}

#[tokio::test]
async fn snapshot_refuses_to_replace_durable_rows_with_unrenderable_live_rows() {
    let app = axum::Router::new().route(
        "/api/session/{session_id}/message",
        axum::routing::get(|| async {
            axum::Json(json!({
                "data": [{
                    "type": "mystery",
                    "id": "msg_unrenderable",
                    "time": {"created": 1700000000000i64}
                }]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_dir, project) = tmp_project();
    let test_app = test_app_with_client(&project, &base);
    let (_, ticket) = post(
        &test_app,
        "/api/tickets",
        json!({"title": "snapshot guard"}),
    )
    .await;
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();
    let (_, session) = post(
        &test_app,
        &format!("/api/tickets/{ticket_id}/sessions"),
        json!({}),
    )
    .await;
    let session_id = session["session_id"].as_str().unwrap().to_string();

    let durable = unicron_core::TranscriptEntry {
        speaker: "assistant".to_string(),
        content: "durable prior snapshot".to_string(),
        at: chrono::Utc::now(),
        model: None,
        previous_model: None,
        tools: Vec::new(),
    };
    test_app
        .transcripts
        .append(&session_id, &durable)
        .await
        .unwrap();

    let error = test_app
        .services
        .snapshot_session_transcript(&session_id)
        .await
        .unwrap_err();
    assert!(error.contains("no renderable entries"), "{error}");
    assert_eq!(
        test_app.transcripts.read(&session_id).await.unwrap(),
        vec![durable]
    );

    server.abort();
}

#[tokio::test]
async fn non_terminal_save_does_not_finalize_sessions() {
    let (_dir, project) = tmp_project();
    let (base, server, _down) = stub_opencode().await;
    let app = test_app_with_client(&project, &base);
    let (_, ticket) = post(&app, "/api/tickets", json!({"title": "not terminal"})).await;
    let id = ticket["id"].as_str().unwrap().to_string();
    let (_, session) = post(&app, &format!("/api/tickets/{id}/sessions"), json!({})).await;
    let session_id = session["session_id"].as_str().unwrap().to_string();

    let (status, approved) = post(
        &app,
        &format!("/api/tickets/{id}/approve"),
        json!({"approved_by": "alice"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{approved}");

    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(detail["sessions"][0]["closed"], false, "{detail}");
    assert!(detail["sessions"][0]["closed_at"].is_null(), "{detail}");
    assert!(app.transcripts.read(&session_id).await.unwrap().is_empty());

    server.abort();
}

/// Writes a browser-facing OpenSpec change fixture with a verification plan
/// (distinct host/browser E2E suites) and a canonical environment preflight.
fn write_browser_facing_change(project: &Path, change_id: &str) {
    let change = project.join("openspec/changes").join(change_id);
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(
        change.join("proposal.md"),
        "# Proposal\n\nbrowser-facing change\n",
    )
    .unwrap();
    std::fs::write(change.join("tasks.md"), "- [ ] Browser-facing work\n").unwrap();
    std::fs::write(
        change.join("design.md"),
        "# Design\n\nbrowser-facing design\n",
    )
    .unwrap();
    std::fs::write(
        change.join("verification-plan.json"),
        r#"{
            "browser_facing": true,
            "unit": {
                "command": "cargo test --lib",
                "runnable": true,
                "evidence": "unit capability cites environment-preflight.json",
                "test_paths": ["tests/unit.rs"]
            },
            "integration": {
                "command": "cargo test --test integration",
                "runnable": true,
                "evidence": "integration capability cites environment-preflight.json",
                "test_paths": ["tests/integration.rs"]
            },
            "host_e2e": {
                "command": "cargo test --test host",
                "runnable": true,
                "evidence": "host E2E capability cites environment-preflight.json",
                "test_paths": ["tests/host.rs"]
            },
            "e2e": {
                "command": "cargo test --test browser",
                "runnable": true,
                "evidence": "browser E2E capability cites environment-preflight.json",
                "test_paths": ["tests/browser.rs"]
            },
            "environment": "linux container with rust and node"
        }"#,
    )
    .unwrap();
    std::fs::write(
        change.join("environment-preflight.json"),
        r#"{
            "schema": 1,
            "environment": "linux container with rust and node",
            "tools": [
                {"name": "cargo", "available": true, "path": "/usr/bin/cargo",
                 "version": "1.97.0", "probe_command": "cargo --version",
                 "exit_code": 0, "probe_output": "cargo 1.97.0"},
                {"name": "playwright", "available": false,
                 "probe_command": "playwright --version",
                 "exit_code": 127, "probe_output": "not found"}
            ],
            "missing_required": ["playwright"]
        }"#,
    )
    .unwrap();
}

#[tokio::test]
async fn ticket_detail_exposes_preflight_browser_verification_and_host_e2e() {
    let (_dir, project) = tmp_project();
    write_browser_facing_change(&project, "browser-change");
    let app = test_app(&project);
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "browser change", "change_id": "browser-change"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id = ticket["id"].as_str().unwrap().to_string();

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(
        detail["verification_plan"]["browser_facing"], true,
        "{detail}"
    );
    assert_eq!(
        detail["verification_plan"]["host_e2e"]["command"],
        "cargo test --test host"
    );
    assert_eq!(
        detail["verification_plan"]["e2e"]["command"],
        "cargo test --test browser"
    );
    let preflight = &detail["environment_preflight"];
    assert_eq!(preflight["schema"], "1", "{detail}");
    assert_eq!(
        preflight["environment"],
        "linux container with rust and node"
    );
    assert_eq!(preflight["missing_required"], json!(["playwright"]));
    assert_eq!(preflight["tools"][0]["name"], "cargo");
    assert_eq!(preflight["tools"][0]["available"], true);
    assert_eq!(preflight["tools"][0]["path"], "/usr/bin/cargo");
    assert_eq!(preflight["tools"][1]["name"], "playwright");
    assert_eq!(preflight["tools"][1]["available"], false);
    assert!(detail["browser_verification"].is_null(), "{detail}");

    // Attach results with distinct host and browser E2E suites.
    let ticket_id: unicron_core::TicketId = id.parse().unwrap();
    let mut stored = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    let mut results = unicron_core::test_support::passing_results(false);
    results.host_e2e = Some(unicron_core::test_support::passing_suite(
        "host harness passed",
    ));
    results.e2e = Some(unicron_core::test_support::passing_browser_e2e_suite(
        "browser scenarios passed",
    ));
    stored.attach_test_results(results);
    app.services.tickets.save(&mut stored).await.unwrap();

    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    let results = &detail["test_results"];
    assert_eq!(results["host_e2e"]["summary"], "host harness passed");
    assert_eq!(results["host_e2e"]["status"], "executed");
    assert_eq!(results["e2e"]["summary"], "browser scenarios passed");
    assert_eq!(results["e2e"]["browser_engine"], "chromium");
    assert_eq!(
        results["e2e"]["browser_runner_evidence"],
        "openspec/changes/add-login/evidence/browser-e2e.log"
    );
    assert!(detail["browser_verification"].is_null(), "{detail}");

    // Legacy rows (missing the new columns/fields) decode to None.
    let mut legacy_json = detail.clone();
    legacy_json
        .as_object_mut()
        .unwrap()
        .remove("environment_preflight");
    legacy_json
        .as_object_mut()
        .unwrap()
        .remove("browser_verification");
    let legacy: unicron_server::dto::TicketDetail =
        serde_json::from_value(legacy_json).expect("legacy ticket detail decodes");
    assert!(legacy.environment_preflight.is_none());
    assert!(legacy.browser_verification.is_none());

    let mut legacy_results = results.clone();
    legacy_results.as_object_mut().unwrap().remove("host_e2e");
    let legacy_results: unicron_server::dto::TestResultsDto =
        serde_json::from_value(legacy_results).expect("legacy test results decode");
    assert!(legacy_results.host_e2e.is_none());
}

#[tokio::test]
async fn browser_verification_human_action_records_signoff_and_waiver_with_audit_and_events() {
    let (_dir, project) = tmp_project();
    write_browser_facing_change(&project, "browser-change");
    let app = test_app(&project);
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "browser change", "change_id": "browser-change"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id = ticket["id"].as_str().unwrap().to_string();

    let alice_credential = "alice-human-credential-0001";
    let dashboard_credential = "dashboard-human-credential-0001";
    app.services.human_actions.grant("alice", alice_credential);
    app.services
        .human_actions
        .grant("dashboard", dashboard_credential);

    // Missing or unknown human credentials are refused before recording.
    let (status, refusal) = post(
        &app,
        &format!("/api/tickets/{id}/browser-verification"),
        json!({
            "status": "manual_smoke_passed",
            "summary": "clicked without authorization",
            "evidence_path": "openspec/changes/browser-change/evidence/manual-smoke.md"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refusal}");
    assert_eq!(refusal["code"], "unauthorized", "{refusal}");
    let (status, refusal) = post_with_bearer(
        &app,
        &format!("/api/tickets/{id}/browser-verification"),
        json!({
            "status": "waived",
            "summary": "unknown credential",
            "waiver_reason": "staging environment has no browser runner"
        }),
        Some("not-a-real-human-credential"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refusal}");
    assert_eq!(refusal["code"], "unauthorized", "{refusal}");

    let mut events = app.services.fanout.subscribe();
    let (status, body) = post_with_bearer(
        &app,
        &format!("/api/tickets/{id}/browser-verification"),
        json!({
            "status": "manual_smoke_passed",
            "summary": "  clicked through checkout  ",
            "evidence_path": "openspec/changes/browser-change/evidence/manual-smoke.md"
        }),
        Some(alice_credential),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv())
        .await
        .expect("TicketUpdated event")
        .unwrap();
    assert!(
        matches!(event, BoardEvent::TicketUpdated { ref ticket_id, .. } if ticket_id == &id),
        "manual sign-off must publish TicketUpdated: {event:?}"
    );

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let verification = &detail["browser_verification"];
    assert_eq!(verification["status"], "manual_smoke_passed");
    assert_eq!(verification["actor"], "alice");
    assert_eq!(verification["summary"], "clicked through checkout");
    assert_eq!(
        verification["evidence_path"],
        "openspec/changes/browser-change/evidence/manual-smoke.md"
    );
    assert!(verification["waiver_reason"].is_null(), "{detail}");

    let stored = app
        .services
        .tickets
        .get(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let audit = stored
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            unicron_core::EventKind::AgentAction { action, outcome }
                if action.starts_with("browser verification") =>
            {
                Some((event.actor.clone(), action.clone(), *outcome))
            }
            _ => None,
        })
        .expect("browser verification audit event");
    assert_eq!(audit.0.role, unicron_core::ActorRole::Human);
    assert_eq!(audit.0.name, "alice");
    assert_eq!(audit.1, "browser verification manual_smoke_passed");
    assert_eq!(audit.2, unicron_core::ActionOutcome::Succeeded);

    // The actor is derived from the credential presented for the waiver.
    let mut events = app.services.fanout.subscribe();
    let (status, body) = post_with_bearer(
        &app,
        &format!("/api/tickets/{id}/browser-verification"),
        json!({
            "status": "waived",
            "summary": "  waiver approved  ",
            "waiver_reason": "  staging environment has no browser runner  "
        }),
        Some(dashboard_credential),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv())
        .await
        .expect("TicketUpdated event")
        .unwrap();
    assert!(
        matches!(event, BoardEvent::TicketUpdated { .. }),
        "{event:?}"
    );

    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    let verification = &detail["browser_verification"];
    assert_eq!(verification["status"], "waived");
    assert_eq!(verification["actor"], "dashboard");
    assert_eq!(verification["summary"], "waiver approved");
    assert_eq!(
        verification["waiver_reason"],
        "staging environment has no browser runner"
    );
    assert!(verification["evidence_path"].is_null(), "{detail}");

    let stored = app
        .services
        .tickets
        .get(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let audit = stored
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            unicron_core::EventKind::AgentAction { action, .. }
                if action.starts_with("browser verification") =>
            {
                Some(event.actor.clone())
            }
            _ => None,
        })
        .expect("waiver audit event");
    assert_eq!(audit.role, unicron_core::ActorRole::Human);
    assert_eq!(audit.name, "dashboard");

    // The AppServices action itself also defaults a blank actor identity.
    let summary = app
        .services
        .record_browser_verification(
            id.parse().unwrap(),
            "   ",
            unicron_core::BrowserVerificationStatus::ManualSmokePassed,
            "service-level signoff",
            Some("openspec/changes/browser-change/evidence/service-smoke.md"),
            None,
        )
        .await
        .expect("service records browser verification");
    assert_eq!(summary.id, id);
    let stored = app
        .services
        .tickets
        .get(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let verification = stored
        .browser_verification
        .expect("browser verification persisted");
    assert_eq!(
        verification.status,
        unicron_core::BrowserVerificationStatus::ManualSmokePassed
    );
    assert_eq!(verification.actor, "dashboard");
    assert_eq!(verification.summary, "service-level signoff");
}

#[tokio::test]
async fn browser_verification_rejects_invalid_fields_unknown_status_and_non_browser_tickets() {
    let (_dir, project) = tmp_project();
    write_browser_facing_change(&project, "browser-change");
    let app = test_app(&project);
    let credential = "reviewer-human-credential-0001";
    app.services.human_actions.grant("alice", credential);
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "browser change", "change_id": "browser-change"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();
    let before_events = app
        .services
        .tickets
        .get(id)
        .await
        .unwrap()
        .unwrap()
        .events
        .len();

    for (case, body) in [
        (
            "empty summary",
            json!({
                "status": "manual_smoke_passed",
                "summary": "   ",
                "evidence_path": "openspec/changes/browser-change/evidence/smoke.md"
            }),
        ),
        (
            "missing evidence path",
            json!({
                "status": "manual_smoke_passed",
                "summary": "clicked through checkout"
            }),
        ),
        (
            "absolute evidence path",
            json!({
                "status": "manual_smoke_passed",
                "summary": "clicked through checkout",
                "evidence_path": "/tmp/smoke.md"
            }),
        ),
        (
            "escaping evidence path",
            json!({
                "status": "manual_smoke_passed",
                "summary": "clicked through checkout",
                "evidence_path": "../smoke.md"
            }),
        ),
        (
            "sign-off carrying a waiver reason",
            json!({
                "status": "manual_smoke_passed",
                "summary": "clicked through checkout",
                "evidence_path": "openspec/changes/browser-change/evidence/smoke.md",
                "waiver_reason": "not needed"
            }),
        ),
        (
            "waiver missing reason",
            json!({
                "status": "waived",
                "summary": "waived browser smoke"
            }),
        ),
        (
            "waiver carrying evidence path",
            json!({
                "status": "waived",
                "summary": "waived browser smoke",
                "waiver_reason": "no browser runner",
                "evidence_path": "openspec/changes/browser-change/evidence/smoke.md"
            }),
        ),
    ] {
        let (status, refusal) = post_with_bearer(
            &app,
            &format!("/api/tickets/{id}/browser-verification"),
            body,
            Some(credential),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{case}: {refusal}");
        assert_eq!(refusal["code"], "invalid_input", "{case}: {refusal}");
    }

    let (status, refusal) = post_with_bearer(
        &app,
        &format!("/api/tickets/{id}/browser-verification"),
        json!({
            "status": "browser_e2e_passed",
            "summary": "unknown status",
            "evidence_path": "openspec/changes/browser-change/evidence/smoke.md"
        }),
        Some(credential),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert_eq!(refusal["code"], "invalid_input", "{refusal}");
    assert!(
        refusal["message"]
            .as_str()
            .is_some_and(|message| message.contains("unknown browser verification status")),
        "{refusal}"
    );

    let stored = app.services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(
        stored.events.len(),
        before_events,
        "rejected browser decisions must not record audit events"
    );
    assert!(stored.browser_verification.is_none());
    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert!(detail["browser_verification"].is_null(), "{detail}");

    // A non-browser-facing ticket refuses the human browser action.
    let (status, raw) = post(
        &app,
        "/api/tickets",
        json!({"title": "raw non-browser idea"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{raw}");
    let raw_id = raw["id"].as_str().unwrap();
    let (status, refusal) = post_with_bearer(
        &app,
        &format!("/api/tickets/{raw_id}/browser-verification"),
        json!({
            "status": "manual_smoke_passed",
            "summary": "clicked through checkout",
            "evidence_path": "openspec/changes/browser-change/evidence/smoke.md"
        }),
        Some(credential),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["code"], "invalid_state", "{refusal}");
    assert!(
        refusal["message"]
            .as_str()
            .is_some_and(|message| message.contains("not browser-facing")),
        "{refusal}"
    );
    let (_, detail) = get(&app, &format!("/api/tickets/{raw_id}")).await;
    assert!(detail["browser_verification"].is_null(), "{detail}");
}

#[tokio::test]
async fn agent_browser_signoff_text_is_not_human_decision_and_human_action_satisfies_dod() {
    let (_dir, project) = tmp_project();
    write_browser_facing_change(&project, "browser-change");
    let app = test_app(&project);
    let credential = "carol-human-credential-0001";
    app.services.human_actions.grant("carol", credential);
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "browser change", "change_id": "browser-change"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    let mut stored = app.services.tickets.get(id).await.unwrap().unwrap();
    let mut results = unicron_core::test_support::passing_results(false);
    results.residual_risk = Some(
        "agent says manual_smoke_passed and waived; browser verification not required".to_string(),
    );
    results.e2e = Some(unicron_core::SuiteResult {
        passed: false,
        summary: "manual_smoke_passed by implementer agent; waived by agent".to_string(),
        output_ref: Some("openspec/changes/browser-change/evidence/agent-verdict.log".to_string()),
        status: unicron_core::SuiteStatus::NotRun,
        evidence: vec!["openspec/changes/browser-change/evidence/agent-verdict.log".to_string()],
        residual_risk: None,
        browser_engine: None,
        browser_runner_evidence: None,
    });
    stored.attach_test_results(results);
    stored.attach_intent_proof(unicron_core::test_support::passing_intent_proof(
        "browser-change",
    ));
    stored.record_agent_action(
        unicron_core::Actor::agent(unicron_core::ActorRole::Verifier, "verifier-session"),
        "browser verification manual_smoke_passed",
        unicron_core::ActionOutcome::Succeeded,
    );
    app.services.tickets.save(&mut stored).await.unwrap();

    let stored = app.services.tickets.get(id).await.unwrap().unwrap();
    assert!(
        stored.browser_verification.is_none(),
        "agent-authored sign-off/waiver text must never populate the human decision"
    );
    let verdict = unicron_core::check_definition_of_done_without_lifecycle(&stored);
    assert!(!verdict.approved, "{verdict:?}");
    assert!(
        verdict
            .unmet_criteria
            .iter()
            .any(|criterion| criterion.contains("browser verification")),
        "{:?}",
        verdict.unmet_criteria
    );
    let (_, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert!(detail["browser_verification"].is_null(), "{detail}");

    // Human manual-smoke sign-off satisfies the browser-verification gate.
    let (status, body) = post_with_bearer(
        &app,
        &format!("/api/tickets/{id}/browser-verification"),
        json!({
            "status": "manual_smoke_passed",
            "summary": "manually checked the browser flow under chromium",
            "evidence_path": "openspec/changes/browser-change/evidence/manual-smoke.md"
        }),
        Some(credential),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stored = app.services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(
        stored
            .browser_verification
            .as_ref()
            .map(|value| value.status),
        Some(unicron_core::BrowserVerificationStatus::ManualSmokePassed)
    );
    let verdict = unicron_core::check_definition_of_done_without_lifecycle(&stored);
    assert!(verdict.approved, "{verdict:?}");

    // Human waiver also satisfies the browser-verification gate.
    let (status, body) = post_with_bearer(
        &app,
        &format!("/api/tickets/{id}/browser-verification"),
        json!({
            "status": "waived",
            "summary": "browser smoke waived for staging-only release",
            "waiver_reason": "staging environment has no browser runner"
        }),
        Some(credential),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stored = app.services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(
        stored
            .browser_verification
            .as_ref()
            .map(|value| value.status),
        Some(unicron_core::BrowserVerificationStatus::Waived)
    );
    let verdict = unicron_core::check_definition_of_done_without_lifecycle(&stored);
    assert!(verdict.approved, "{verdict:?}");
}

#[tokio::test]
async fn compact_best_practices_audit_detail_carries_bundle_memory_and_attestation_fields() {
    use unicron_core::{
        AttestationWarning, AttestationWarningKind, BestPracticesAudit, CompactAttestation,
        KeptPieceAudit, OmittedPieceAudit, PracticeAttestationStatus, StepOutcome,
    };

    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "compact audit"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    let mut audit = BestPracticesAudit::new(ActorRole::Implementer);
    audit.outcome = StepOutcome::Completed;
    audit.needed = Some(true);
    audit.task_model = Some("litellm/deepseek-ai/DeepSeek-V4-Flash#high".to_string());
    audit.task_effort = Some("high".to_string());
    audit.bundle_fingerprint = Some("sha256:manifest-fp".to_string());
    audit.bundle_manifest = Some("bundles.json".to_string());
    audit.memory_version = Some("sha256:memory-fp".to_string());
    audit.memory_path = Some(".unicron/memory/implementer.md".to_string());
    audit.memory_rebuilt = true;
    audit.base_memory_path = Some(".unicron/memory/base.md".to_string());
    audit.base_memory_reused = true;
    audit.role_memory_path = Some(".unicron/memory/implementer.md".to_string());
    audit.role_memory_rebuilt = true;
    audit.role_memory_reused = false;
    audit.compact_attestations = vec![
        CompactAttestation {
            piece_id: "vol-01-code#1-1-clarity".to_string(),
            status: PracticeAttestationStatus::Applied,
            detail: Some("added focused tests".to_string()),
        },
        CompactAttestation {
            piece_id: "vol-01-code#2-3-tests".to_string(),
            status: PracticeAttestationStatus::Waived,
            detail: Some("covered by integration harness".to_string()),
        },
    ];
    audit.compact_attestation_warnings = vec![
        AttestationWarning {
            kind: AttestationWarningKind::UnknownId,
            piece_id: Some("unknown#1".to_string()),
            message: "unknown piece id".to_string(),
            line: Some("unicron-practice: unknown#1 applied — x".to_string()),
        },
        AttestationWarning {
            kind: AttestationWarningKind::OverLimit,
            piece_id: None,
            message: "over the eight-line cap".to_string(),
            line: None,
        },
    ];
    audit.kept_pieces = vec![
        KeptPieceAudit::new("vol-01-code#1-1-clarity", "vol-01-code", 42),
        KeptPieceAudit::new("vol-01-code#2-3-tests", "vol-01-code", 11),
    ];
    audit.omitted_pieces = vec![OmittedPieceAudit::duplicate_or_subsumed(
        "vol-01-code#10-dup",
        "vol-01-code",
        80,
    )];
    audit.total_chars = 53;

    let mut missing_report = BestPracticesAudit::new(ActorRole::Implementer);
    missing_report.outcome = StepOutcome::Completed;
    missing_report.bundle_fingerprint = Some("sha256:manifest-fp".to_string());
    missing_report.compact_report_missing = true;
    missing_report.kept_pieces = vec![KeptPieceAudit::new(
        "vol-01-code#1-1-clarity",
        "vol-01-code",
        42,
    )];

    let mut stored = app.services.tickets.get(id).await.unwrap().unwrap();
    stored.record_best_practices_audit(
        unicron_core::Actor::agent(ActorRole::Implementer, "impl-session"),
        audit,
    );
    stored.record_best_practices_audit(
        unicron_core::Actor::agent(ActorRole::Implementer, "impl-session-2"),
        missing_report,
    );
    app.services.tickets.save(&mut stored).await.unwrap();

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let audits = detail["best_practices_audit"].as_array().unwrap();
    assert_eq!(audits.len(), 2, "{detail}");

    let first = &audits[0];
    assert_eq!(first["bundle_fingerprint"], "sha256:manifest-fp");
    assert_eq!(first["bundle_manifest"], "bundles.json");
    assert_eq!(first["base_memory_path"], ".unicron/memory/base.md");
    assert_eq!(first["base_memory_reused"], true);
    assert_eq!(first["base_memory_rebuilt"], false);
    assert_eq!(first["role_memory_path"], ".unicron/memory/implementer.md");
    assert_eq!(first["role_memory_reused"], false);
    assert_eq!(first["role_memory_rebuilt"], true);
    assert_eq!(first["compact_report_missing"], false);
    assert_eq!(first["memory_rebuilt"], true);
    assert!(first["selection_model"].is_null(), "{detail}");
    assert!(first.get("budget_chars").is_none(), "{detail}");

    let attestations = first["compact_attestations"].as_array().unwrap();
    assert_eq!(attestations.len(), 2);
    assert_eq!(attestations[0]["piece_id"], "vol-01-code#1-1-clarity");
    assert_eq!(attestations[0]["status"], "applied");
    assert_eq!(attestations[0]["detail"], "added focused tests");
    assert_eq!(attestations[1]["piece_id"], "vol-01-code#2-3-tests");
    assert_eq!(attestations[1]["status"], "waived");
    assert_eq!(attestations[1]["detail"], "covered by integration harness");

    let warnings = first["compact_attestation_warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2);
    assert_eq!(warnings[0]["kind"], "unknown_id");
    assert_eq!(warnings[0]["piece_id"], "unknown#1");
    assert_eq!(warnings[0]["message"], "unknown piece id");
    assert_eq!(warnings[1]["kind"], "over_limit");
    assert_eq!(warnings[1]["message"], "over the eight-line cap");
    assert_eq!(first["omitted_pieces"][0]["reason"], "duplicate_subsumed");
    assert_eq!(first["total_chars"], 53);

    let second = &audits[1];
    assert_eq!(second["compact_report_missing"], true);
    assert_eq!(second["kept_pieces"][0]["id"], "vol-01-code#1-1-clarity");
}

#[tokio::test]
async fn live_ticket_updates_publish_and_refresh_audit_and_preflight_sections() {
    let (_dir, project) = tmp_project();
    write_browser_facing_change(&project, "browser-change");
    let app = test_app(&project);
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "browser change", "change_id": "browser-change"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();
    let id_string = id.to_string();

    // Move to ready so the ready-input refresh path is armed, then amend the
    // on-disk preflight.
    app.services
        .advance(id, unicron_core::Status::Ready)
        .await
        .expect("ready");
    let change = project.join("openspec/changes/browser-change");
    std::fs::write(
        change.join("environment-preflight.json"),
        r#"{
            "schema": 1,
            "environment": "updated linux container with rust",
            "tools": [
                {"name": "cargo", "available": true, "path": "/usr/bin/cargo",
                 "version": "1.98.0", "probe_command": "cargo --version",
                 "exit_code": 0, "probe_output": "cargo 1.98.0"},
                {"name": "playwright", "available": false,
                 "probe_command": "playwright --version",
                 "exit_code": 127, "probe_output": "not found"}
            ],
            "missing_required": ["playwright", "tar"]
        }"#,
    )
    .unwrap();

    let mut events = app.services.fanout.subscribe();
    let refreshed = app.services.refresh_ready_inputs(id).await.unwrap();
    assert!(refreshed.is_some(), "changed preflight must be attached");
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv())
        .await
        .expect("TicketUpdated event")
        .unwrap();
    assert!(
        matches!(event, BoardEvent::TicketUpdated { ref ticket_id, .. } if ticket_id == &id_string),
        "preflight refresh must publish TicketUpdated: {event:?}"
    );

    // Saving a ticket with new audit records is what an open drill-down
    // refetches after a live ticket update.
    let mut stored = app.services.tickets.get(id).await.unwrap().unwrap();
    let mut audit = unicron_core::BestPracticesAudit::new(ActorRole::Implementer);
    audit.outcome = unicron_core::StepOutcome::Completed;
    audit.bundle_fingerprint = Some("sha256:fresh".to_string());
    audit.bundle_manifest = Some("bundles.json".to_string());
    stored.record_best_practices_audit(
        unicron_core::Actor::agent(ActorRole::Implementer, "live-session"),
        audit,
    );
    app.services.tickets.save(&mut stored).await.unwrap();

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(
        detail["environment_preflight"]["environment"],
        "updated linux container with rust"
    );
    assert_eq!(
        detail["environment_preflight"]["missing_required"],
        json!(["playwright", "tar"])
    );
    assert_eq!(
        detail["environment_preflight"]["tools"][0]["version"],
        "1.98.0"
    );
    let audits = detail["best_practices_audit"].as_array().unwrap();
    assert_eq!(audits.len(), 1, "{detail}");
    assert_eq!(audits[0]["bundle_fingerprint"], "sha256:fresh");
    assert_eq!(audits[0]["role"], "implementer");
}

/// Reconcile throttle: with a positive interval, repeated passes over an
/// unchanged old ticket publish its status trigger only once until the
/// per-ticket/status backoff is due.
#[tokio::test]
async fn reconcile_with_positive_interval_publishes_once_for_unchanged_ticket() {
    let root = tempfile::tempdir().unwrap();
    let (app, _) = project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let (status, _) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "throttled work"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    // Make the ticket old enough to pass the reconcile interval debounce.
    let mut stored = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    stored.updated_at = chrono::Utc::now() - chrono::Duration::seconds(3600);
    app.services.tickets.save(&mut stored).await.unwrap();

    let sink = Arc::new(RecordingTriggerSink::default());
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());
    let interval = std::time::Duration::from_secs(5);

    reconcile_once(&services, interval).await.unwrap();
    assert_eq!(sink.triggers().len(), 1, "{:?}", sink.triggers());

    reconcile_once(&services, interval).await.unwrap();
    reconcile_once(&services, interval).await.unwrap();
    assert_eq!(
        sink.triggers().len(),
        1,
        "unchanged ticket must not republish before the backoff is due"
    );
}

/// Reconcile skips republishing a role's trigger when the broker reports that
/// role's consumer pending count at or above the pending-backlog limit.
#[tokio::test]
async fn reconcile_skips_publish_when_role_consumer_pending_at_limit() {
    let root = tempfile::tempdir().unwrap();
    let (app, _) = project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let (status, _) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, ticket) = post(&app, "/api/tickets", json!({"title": "backlogged idea"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let ticket_id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();

    let mut stored = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    stored.updated_at = chrono::Utc::now() - chrono::Duration::seconds(3600);
    app.services.tickets.save(&mut stored).await.unwrap();

    let metrics = QueueMetrics {
        consumers: vec![ConsumerMetrics {
            role: "planner".to_string(),
            pending: RECONCILE_ROLE_PENDING_LIMIT,
            ..ConsumerMetrics::default()
        }],
        ..QueueMetrics::default()
    };
    let sink = Arc::new(RecordingTriggerSink::with_queue_metrics(metrics));
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());
    reconcile_once(&services, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert!(
        sink.triggers().is_empty(),
        "role backlog at limit must suppress publishes: {:?}",
        sink.triggers()
    );
}

/// Active-window reconcile: a single pass over many old tickets publishes
/// only the first three unfinished non-blocked tickets (the default active
/// window) in work order, leaving tickets outside the window untouched.
#[tokio::test]
async fn reconcile_processes_active_window_in_work_order() {
    let root = tempfile::tempdir().unwrap();
    let (app, _) = project_app(None, Some(root.path().to_path_buf()), "http://127.0.0.1:1");
    let (status, _) = post(&app, "/api/projects", json!({"name": "alpha"})).await;
    assert_eq!(status, StatusCode::CREATED);

    let mut ticket_ids = Vec::new();
    for index in 0..(RECONCILE_ROLE_PENDING_LIMIT as usize + 4) {
        let (status, ticket) = post(
            &app,
            "/api/tickets",
            json!({"title": format!("old idea {index}")}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{ticket}");
        ticket_ids.push((
            ticket["work_order"].as_u64().expect("work order"),
            ticket["id"]
                .as_str()
                .unwrap()
                .parse::<unicron_core::TicketId>()
                .unwrap(),
        ));
    }
    for (_, ticket_id) in &ticket_ids {
        let mut stored = app.services.tickets.get(*ticket_id).await.unwrap().unwrap();
        stored.updated_at = chrono::Utc::now() - chrono::Duration::seconds(3600);
        app.services.tickets.save(&mut stored).await.unwrap();
    }
    ticket_ids.sort_by_key(|(order, _)| *order);
    let expected: Vec<unicron_core::TicketId> =
        ticket_ids.iter().take(3).map(|(_, id)| *id).collect();

    let sink = Arc::new(RecordingTriggerSink::with_queue_metrics(
        QueueMetrics::default(),
    ));
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());
    reconcile_once(&services, std::time::Duration::from_secs(5))
        .await
        .unwrap();

    let triggers = sink.triggers();
    assert_eq!(
        triggers.len(),
        3,
        "default active window reconciles three tickets in work order: {triggers:?}"
    );
    let triggered: Vec<unicron_core::TicketId> =
        triggers.iter().map(|trigger| trigger.ticket_id).collect();
    assert_eq!(triggered, expected);
    assert!(
        triggers
            .iter()
            .all(|trigger| trigger.role == Some(ActorRole::Planner))
    );
}

/// The runtime metrics endpoint reports the active project, generated
/// timestamp, ticket counts by status, oldest non-terminal age per status, and
/// a null queue when the stack has no trigger sink.
#[tokio::test]
async fn metrics_reports_ticket_counts_and_null_in_memory_queue() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);

    let (status, proposed) = post(
        &app,
        "/api/tickets",
        json!({"title": "add dashboard", "change_id": "add-dashboard"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{proposed}");
    let (status, idea) = post(&app, "/api/tickets", json!({"title": "raw idea"})).await;
    assert_eq!(status, StatusCode::CREATED, "{idea}");
    let proposed_id: unicron_core::TicketId = proposed["id"].as_str().unwrap().parse().unwrap();
    let mut stored = app
        .services
        .tickets
        .get(proposed_id)
        .await
        .unwrap()
        .unwrap();
    stored.updated_at = chrono::Utc::now() - chrono::Duration::seconds(120);
    app.services.tickets.save(&mut stored).await.unwrap();

    let (status, metrics) = get(&app, "/api/metrics").await;
    assert_eq!(status, StatusCode::OK, "{metrics}");
    assert_eq!(
        metrics["active_project"],
        json!(project.to_string_lossy().into_owned()),
        "{metrics}"
    );
    assert!(
        metrics["generated_at"]
            .as_str()
            .is_some_and(|value| value.contains('T')),
        "{metrics}"
    );
    assert_eq!(metrics["tickets_total"], 2, "{metrics}");
    assert_eq!(metrics["tickets_by_status"]["proposed"], 1, "{metrics}");
    assert_eq!(metrics["tickets_by_status"]["idea"], 1, "{metrics}");
    assert!(
        metrics["oldest_nonterminal_age_seconds_by_status"]["proposed"]
            .as_u64()
            .is_some_and(|age| age >= 120),
        "{metrics}"
    );
    assert!(
        metrics["oldest_nonterminal_age_seconds_by_status"]["idea"]
            .as_u64()
            .is_some(),
        "{metrics}"
    );
    assert!(metrics["queue"].is_null(), "{metrics}");
}

/// Writes a change whose on-disk ready inputs satisfy every Definition of
/// Ready criterion when attached: tasks.md atomicity, design.md current-state
/// documentation, a runnable verification plan citing the canonical preflight,
/// and the matching environment preflight.
fn write_remediable_ready_change(project: &Path, change_id: &str) {
    let change = project.join("openspec/changes").join(change_id);
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(change.join("proposal.md"), "# Proposal\n\nremediable\n").unwrap();
    std::fs::write(change.join("tasks.md"), "- [ ] One\n").unwrap();
    std::fs::write(change.join("design.md"), "Design\n").unwrap();
    std::fs::write(
        change.join("verification-plan.json"),
        r#"{
            "browser_facing": false,
            "unit": {"command": "cargo test --lib", "runnable": true,
                     "evidence": "canonical preflight probe ok",
                     "test_paths": ["tests/unit.rs"]},
            "integration": {"command": "cargo test --test integration", "runnable": true,
                            "evidence": "canonical preflight probe ok",
                            "test_paths": ["tests/integration.rs"]},
            "environment": "canonical preflight probe ok"
        }"#,
    )
    .unwrap();
    std::fs::write(
        change.join("environment-preflight.json"),
        r#"{
            "schema": 1,
            "environment": "linux with rust",
            "tools": [
                {"name": "cargo", "available": true, "path": "/usr/bin/cargo",
                 "version": "1.98.0", "probe_command": "cargo --version",
                 "exit_code": 0, "probe_output": "cargo 1.98.0"}
            ],
            "missing_required": []
        }"#,
    )
    .unwrap();
}

/// Creates a Ready ticket with a refused DoR gate for a missing verification
/// plan. `remove_plan` also removes the on-disk plan so reconcile's refresh
/// cannot satisfy the gate; otherwise the valid plan remains for the refresh.
async fn ready_ticket_with_refused_dor(
    app: &TestApp,
    project: &Path,
    change_id: &str,
    approved: bool,
    remove_plan: bool,
) -> unicron_core::TicketId {
    let (status, ticket) = post(
        app,
        "/api/tickets",
        json!({"title": format!("ready {change_id}"), "change_id": change_id}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    let id: unicron_core::TicketId = ticket["id"].as_str().unwrap().parse().unwrap();
    app.services
        .advance(id, unicron_core::Status::Ready)
        .await
        .unwrap();
    if approved {
        app.services.approve(id, "reviewer").await.unwrap();
    }
    if remove_plan {
        let plan = project
            .join("openspec/changes")
            .join(change_id)
            .join("verification-plan.json");
        std::fs::remove_file(&plan).unwrap();
    }
    let mut stored = app.services.tickets.get(id).await.unwrap().unwrap();
    stored.verification_plan = None;
    app.services.tickets.save(&mut stored).await.unwrap();
    let refusal = app
        .services
        .advance(id, unicron_core::Status::Implementing)
        .await
        .expect_err("missing plan refuses ready");
    assert_eq!(refusal.code, "gate_refused");
    id
}

/// Bounded ready remediation (design D4): an approved Ready ticket whose
/// refreshed DoR inputs still fail the gate publishes a Gatekeeper trigger for
/// Ready, and the same per-status throttle suppresses repeated ticks.
#[tokio::test]
async fn reconcile_triggers_bounded_gatekeeper_remediation_for_approved_refused_ready() {
    let (_dir, project) = tmp_project();
    write_remediable_ready_change(&project, "remediate-ready");
    let app = test_app(&project);
    let ticket_id =
        ready_ticket_with_refused_dor(&app, &project, "remediate-ready", true, true).await;

    let sink = Arc::new(RecordingTriggerSink::default());
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());

    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .unwrap();
    let triggers = sink.triggers();
    assert_eq!(triggers.len(), 1, "{triggers:?}");
    assert_eq!(triggers[0].ticket_id, ticket_id);
    assert_eq!(triggers[0].status, unicron_core::Status::Ready);
    assert_eq!(triggers[0].role, Some(ActorRole::Gatekeeper));

    // The remediation publication counts toward the Ready throttle: a second
    // tick with a positive interval must not republish the same ticket.
    sink.clear();
    reconcile_once(&services, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert!(
        sink.triggers().is_empty(),
        "unmet DoR remediation must honor the reconcile throttle: {:?}",
        sink.triggers()
    );
}

/// A Ready ticket without recorded human approval stays on the existing
/// proposal-approval escalation path; reconcile must not auto-trigger a
/// gatekeeper remediation for it.
#[tokio::test]
async fn reconcile_does_not_trigger_gatekeeper_remediation_without_approval() {
    let (_dir, project) = tmp_project();
    write_remediable_ready_change(&project, "unapproved-ready");
    let app = test_app(&project);
    let ticket_id =
        ready_ticket_with_refused_dor(&app, &project, "unapproved-ready", false, true).await;

    let sink = Arc::new(RecordingTriggerSink::default());
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());
    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .unwrap();

    assert!(
        sink.triggers().is_empty(),
        "unapproved Ready ticket must not receive a gatekeeper remediation: {:?}",
        sink.triggers()
    );
    let stored = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    assert_eq!(stored.status, unicron_core::Status::Ready);
    assert!(stored.approval.is_none());
}

/// When reconcile's ready-input refresh satisfies the DoR gate after the disk
/// plan is corrected, the normal status trigger (Implementer at Ready) flows
/// instead of a Gatekeeper remediation.
#[tokio::test]
async fn reconcile_refresh_that_meets_dor_publishes_normal_implementer_trigger() {
    let (_dir, project) = tmp_project();
    write_remediable_ready_change(&project, "corrected-ready");
    let app = test_app(&project);
    let ticket_id =
        ready_ticket_with_refused_dor(&app, &project, "corrected-ready", true, false).await;

    let sink = Arc::new(RecordingTriggerSink::default());
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());
    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .unwrap();

    let stored = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    assert!(
        stored.verification_plan.is_some(),
        "reconcile must refresh the corrected valid plan before judging the gate"
    );
    assert!(
        sink.triggers()
            .iter()
            .all(|trigger| trigger.role != Some(ActorRole::Gatekeeper)),
        "a satisfied DoR gate must not publish gatekeeper remediation: {:?}",
        sink.triggers()
    );

    // The refreshed ticket's updated_at is newer than this pass's now, so the
    // normal Ready trigger flows on the next tick as the ordinary Implementer
    // status trigger rather than a Gatekeeper remediation.
    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .unwrap();
    let triggers = sink.triggers();
    assert_eq!(triggers.len(), 1, "{triggers:?}");
    assert_eq!(triggers[0].ticket_id, ticket_id);
    assert_eq!(triggers[0].status, unicron_core::Status::Ready);
    assert_eq!(triggers[0].role, Some(ActorRole::Implementer));
    assert_ne!(triggers[0].role, Some(ActorRole::Gatekeeper));
}

/// Remediation publishes honor the same Gatekeeper pending-backlog guard as
/// the normal reconcile path.
#[tokio::test]
async fn reconcile_gatekeeper_remediation_respects_pending_backlog_limit() {
    let (_dir, project) = tmp_project();
    write_remediable_ready_change(&project, "backlogged-ready");
    let app = test_app(&project);
    let ticket_id =
        ready_ticket_with_refused_dor(&app, &project, "backlogged-ready", true, true).await;

    let metrics = QueueMetrics {
        consumers: vec![ConsumerMetrics {
            role: "gatekeeper".to_string(),
            pending: RECONCILE_ROLE_PENDING_LIMIT,
            ..ConsumerMetrics::default()
        }],
        ..QueueMetrics::default()
    };
    let sink = Arc::new(RecordingTriggerSink::with_queue_metrics(metrics));
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());
    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .unwrap();

    assert!(
        sink.triggers().is_empty(),
        "gatekeeper backlog at limit must suppress remediation: {:?}",
        sink.triggers()
    );
    assert_eq!(
        app.services
            .tickets
            .get(ticket_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        unicron_core::Status::Ready
    );
}

#[tokio::test]
async fn active_window_admission_admits_three_and_refuses_later_and_duplicate_steps() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let mut tickets = Vec::new();
    for (index, title) in [
        "first ordered work",
        "second ordered work",
        "third ordered work",
        "fourth ordered work",
    ]
    .into_iter()
    .enumerate()
    {
        let (status, ticket) = post(&app, "/api/tickets", json!({"title": title})).await;
        assert_eq!(status, StatusCode::CREATED, "{ticket}");
        assert_eq!(ticket["work_order"], json!(index + 1), "{ticket}");
        tickets.push(ticket);
    }
    let ids: Vec<unicron_core::TicketId> = tickets
        .iter()
        .map(|ticket| ticket["id"].as_str().unwrap().parse().unwrap())
        .collect();
    let stored: Vec<unicron_core::Ticket> = Vec::from_iter([
        app.services.tickets.get(ids[0]).await.unwrap().unwrap(),
        app.services.tickets.get(ids[1]).await.unwrap().unwrap(),
        app.services.tickets.get(ids[2]).await.unwrap().unwrap(),
        app.services.tickets.get(ids[3]).await.unwrap().unwrap(),
    ]);

    // The default active window is three unfinished non-blocked tickets.
    for ticket in &stored[..3] {
        WorkGate::ensure_ready(&app.services, ticket)
            .await
            .unwrap_or_else(|error| panic!("active-window ticket `{}`: {error}", ticket.id));
    }
    let refusal = WorkGate::ensure_ready(&app.services, &stored[3])
        .await
        .expect_err("ticket outside the active window must be refused");
    assert!(refusal.contains("out_of_order"), "{refusal}");
    assert!(
        refusal.contains(&ids[0].to_string()),
        "refusal names the active-window blocking tickets: {refusal}"
    );

    // A session opened for the first ticket's current status makes a
    // duplicate trigger for that same ticket/status non-admissible.
    let session = app
        .services
        .open_session(ids[0], None, None)
        .await
        .expect("open active-window session");
    assert_eq!(session.ticket_id, ids[0].to_string());
    let refusal = WorkGate::ensure_ready(&app.services, &stored[0])
        .await
        .expect_err("duplicate in-flight trigger must be refused");
    assert!(refusal.contains("step_in_flight"), "{refusal}");
}

/// The default active window publishes planner triggers and admits manual
/// sessions for the first three tickets in work order, while a fourth ticket
/// waits outside the window until a slot frees.
#[tokio::test]
async fn active_window_publishes_and_opens_only_the_first_three_tickets() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let sink = Arc::new(RecordingTriggerSink::default());
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());

    let mut ids = Vec::new();
    for title in ["one", "two", "three", "four"] {
        let summary = services
            .create_ticket(title, None, None, vec![], vec![])
            .await
            .expect("create active-window ticket");
        ids.push(summary.id.parse::<unicron_core::TicketId>().unwrap());
    }

    let trigger_ids: Vec<unicron_core::TicketId> = sink
        .triggers()
        .iter()
        .map(|trigger| trigger.ticket_id)
        .collect();
    assert_eq!(
        trigger_ids,
        ids[..3].to_vec(),
        "only the first three tickets in work order publish triggers"
    );

    for id in &ids[..3] {
        let session = services
            .open_session(*id, None, None)
            .await
            .unwrap_or_else(|error| panic!("active-window session for {id}: {error}"));
        assert_eq!(session.ticket_id, id.to_string());
    }
    let refusal = services
        .open_session(ids[3], None, None)
        .await
        .expect_err("fourth ticket session must be refused outside the active window");
    assert_eq!(refusal.code, "out_of_order", "{}", refusal.message);
    assert!(
        refusal.message.contains(&ids[0].to_string()),
        "{}",
        refusal.message
    );

    // A status publication for the out-of-window ticket stays suppressed.
    sink.clear();
    let stored_fourth = services.tickets.get(ids[3]).await.unwrap().unwrap();
    services.publish_status_trigger(&stored_fourth).await;
    assert!(
        sink.triggers().is_empty(),
        "outside-window status publication must not dispatch"
    );
}

/// Admission and status publication check the active window through the
/// repository's project-scoped active-window id query, never by loading the
/// full board and every ticket's event history.
#[tokio::test]
async fn admission_and_status_publication_use_scoped_active_window_query_without_listing() {
    struct CountingActiveWindowTickets {
        inner: Arc<dyn unicron_server::state::BoardTickets>,
        list_calls: Arc<AtomicUsize>,
        active_calls: Arc<AtomicUsize>,
    }

    impl unicron_server::state::BoardTickets for CountingActiveWindowTickets {
        fn save<'a>(
            &'a self,
            ticket: &'a mut unicron_core::Ticket,
        ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
            self.inner.save(ticket)
        }

        fn get(
            &self,
            id: unicron_core::TicketId,
        ) -> BoxFuture<'_, Result<Option<unicron_core::Ticket>, unicron_core::StorageError>>
        {
            self.inner.get(id)
        }

        fn list(
            &self,
        ) -> BoxFuture<'_, Result<Vec<unicron_core::Ticket>, unicron_core::StorageError>> {
            self.list_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.list()
        }

        fn active_unfinished_ticket_ids_in_project<'a>(
            &'a self,
            project: &'a str,
            include_unstamped: bool,
            limit: usize,
        ) -> BoxFuture<'a, Result<Vec<unicron_core::TicketId>, unicron_core::StorageError>>
        {
            self.active_calls.fetch_add(1, Ordering::SeqCst);
            self.inner
                .active_unfinished_ticket_ids_in_project(project, include_unstamped, limit)
        }
    }

    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (status, first) = post(&app, "/api/tickets", json!({"title": "first scoped work"})).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let (status, second) = post(&app, "/api/tickets", json!({"title": "second scoped work"})).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    let first_id: unicron_core::TicketId = first["id"].as_str().unwrap().parse().unwrap();
    let second_id: unicron_core::TicketId = second["id"].as_str().unwrap().parse().unwrap();
    let first_ticket = app.services.tickets.get(first_id).await.unwrap().unwrap();
    let second_ticket = app.services.tickets.get(second_id).await.unwrap().unwrap();

    let list_calls = Arc::new(AtomicUsize::new(0));
    let active_calls = Arc::new(AtomicUsize::new(0));
    let mut services = app.services.clone();
    services.active_ticket_limit = 1;
    let inner = services.tickets.clone();
    services.tickets = Arc::new(CountingActiveWindowTickets {
        inner,
        list_calls: list_calls.clone(),
        active_calls: active_calls.clone(),
    });
    let sink = Arc::new(RecordingTriggerSink::default());
    services.triggers = Some(sink.clone());

    WorkGate::ensure_ready(&services, &first_ticket)
        .await
        .expect("first active-window ticket is admissible");
    assert_eq!(active_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        list_calls.load(Ordering::SeqCst),
        0,
        "admission must not load the full board"
    );

    services.publish_status_trigger(&first_ticket).await;
    assert_eq!(active_calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        list_calls.load(Ordering::SeqCst),
        0,
        "status publication must not load the full board"
    );
    assert_eq!(
        sink.triggers().len(),
        1,
        "active-window ticket trigger published"
    );

    let refusal = WorkGate::ensure_ready(&services, &second_ticket)
        .await
        .expect_err("ticket outside the limit-1 active window must be refused");
    assert!(refusal.contains("out_of_order"), "{refusal}");
    assert_eq!(active_calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        list_calls.load(Ordering::SeqCst),
        0,
        "order refusal must not load the full board"
    );
}

#[tokio::test]
async fn work_gate_admission_persists_opened_session_before_release() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (status, created) = post(&app, "/api/tickets", json!({"title": "admission session"})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let ticket_id: unicron_core::TicketId = created["id"].as_str().unwrap().parse().unwrap();
    let ticket = app.services.tickets.get(ticket_id).await.unwrap().unwrap();

    let admission = WorkGate::ensure_ready(&app.services, &ticket)
        .await
        .expect("earliest ticket is admissible");
    let handle = SessionHandle {
        session_id: "admission-opened".to_string(),
        ticket_id,
        role: ActorRole::Planner,
        model: None,
        opened_at: chrono::Utc::now() + chrono::Duration::seconds(5),
    };
    admission
        .record_session_opened(&handle)
        .await
        .expect("recording the opened session while admission is held");
    let recorded = app
        .services
        .session_store
        .list_session_records_for_ticket(ticket_id)
        .await
        .expect("list sessions");
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].handle.session_id, "admission-opened");
    assert!(
        recorded[0]
            .last_step_at
            .is_some_and(|at| at > ticket.updated_at),
        "recording an opened session also claims its step marker under admission"
    );
    drop(admission);

    let refusal = WorkGate::ensure_ready(&app.services, &ticket)
        .await
        .expect_err("duplicate worker must see the persisted session");
    assert!(refusal.contains("step_in_flight"), "{refusal}");
}

#[tokio::test]
async fn work_gate_refuses_duplicate_ready_gatekeeper_and_implementer_sessions() {
    let (_dir, project) = tmp_project();
    let mut app = test_app(&project);
    // Role-scoped fallback keeps the Ready eligible-role check (Gatekeeper
    // remediation plus the default Implementer); ticket-scoped admission is
    // covered by `work_gate_refuses_duplicate_step_ticket_wide`.
    app.services.registry =
        unicron_server::state::SessionRegistry::with_scope(unicron_config::SessionScope::Role);
    let (status, created) = post(&app, "/api/tickets", json!({"title": "ready remediation"})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let ticket_id: unicron_core::TicketId = created["id"].as_str().unwrap().parse().unwrap();
    let mut stored = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    stored.status = unicron_core::Status::Ready;
    stored.updated_at = chrono::Utc::now() - chrono::Duration::seconds(60);
    app.services.tickets.save(&mut stored).await.unwrap();
    let ticket = app.services.tickets.get(ticket_id).await.unwrap().unwrap();

    // A session opened before the ticket's last update is not in flight.
    let old = SessionHandle {
        session_id: "old-gatekeeper".to_string(),
        ticket_id,
        role: ActorRole::Gatekeeper,
        model: None,
        opened_at: ticket.updated_at - chrono::Duration::seconds(60),
    };
    app.services
        .session_store
        .record_opened(&old)
        .await
        .unwrap();
    WorkGate::ensure_ready(&app.services, &ticket)
        .await
        .expect("an old session before updated_at is not in flight");

    // A Gatekeeper remediation session opened after updated_at is in flight
    // even though Ready's default role is Implementer.
    let gatekeeper = SessionHandle {
        session_id: "gatekeeper-remediation".to_string(),
        ticket_id,
        role: ActorRole::Gatekeeper,
        model: None,
        opened_at: ticket.updated_at + chrono::Duration::seconds(1),
    };
    app.services
        .session_store
        .record_opened(&gatekeeper)
        .await
        .unwrap();
    let refusal = WorkGate::ensure_ready(&app.services, &ticket)
        .await
        .expect_err("duplicate gatekeeper remediation must be refused");
    assert!(refusal.contains("step_in_flight"), "{refusal}");
    assert!(refusal.contains("gatekeeper"), "{refusal}");

    // Move updated_at past the gatekeeper session so an Implementer session
    // opened after it is the in-flight duplicate.
    let mut refreshed = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    refreshed.updated_at = gatekeeper.opened_at + chrono::Duration::seconds(1);
    app.services.tickets.save(&mut refreshed).await.unwrap();
    let implementer = SessionHandle {
        session_id: "implementer-open".to_string(),
        ticket_id,
        role: ActorRole::Implementer,
        model: None,
        opened_at: refreshed.updated_at + chrono::Duration::seconds(1),
    };
    app.services
        .session_store
        .record_opened(&implementer)
        .await
        .unwrap();
    let refusal = WorkGate::ensure_ready(&app.services, &refreshed)
        .await
        .expect_err("duplicate implementer work must be refused");
    assert!(refusal.contains("step_in_flight"), "{refusal}");
    assert!(refusal.contains("implementer"), "{refusal}");
}

#[tokio::test]
async fn work_gate_refuses_duplicate_step_ticket_wide_and_reuses_shared_session() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (_, created) = post(&app, "/api/tickets", json!({"title": "shared reuse"})).await;
    let ticket_id: unicron_core::TicketId = created["id"].as_str().unwrap().parse().unwrap();
    let mut ticket = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    ticket.status = unicron_core::Status::Implementing;
    ticket.updated_at = chrono::Utc::now() - chrono::Duration::seconds(60);
    app.services.tickets.save(&mut ticket).await.unwrap();
    let ticket = app.services.tickets.get(ticket_id).await.unwrap().unwrap();

    // An in-flight planner step (not the status's implementer role) blocks
    // implementation work ticket-wide.
    let planner = SessionHandle {
        session_id: "shared-planner".to_string(),
        ticket_id,
        role: ActorRole::Planner,
        model: Some("p/planner".to_string()),
        opened_at: ticket.updated_at + chrono::Duration::seconds(1),
    };
    app.services
        .session_store
        .record_opened(&planner)
        .await
        .unwrap();
    let refusal = WorkGate::ensure_ready(&app.services, &ticket)
        .await
        .expect_err("ticket-wide in-flight step must refuse duplicate work");
    assert!(refusal.contains("step_in_flight"), "{refusal}");
    assert!(refusal.contains("planner"), "{refusal}");

    // Once the step marker is before the last save, admission reuses the
    // shared ticket session regardless of role.
    let mut refreshed = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    refreshed.updated_at = planner.opened_at + chrono::Duration::seconds(1);
    app.services.tickets.save(&mut refreshed).await.unwrap();
    let refreshed = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    let admission = WorkGate::ensure_ready(&app.services, &refreshed)
        .await
        .expect("idle shared session is admissible");
    let reusable = WorkAdmission::reusable_session(admission.as_ref())
        .expect("ticket-scoped admission selects the shared session");
    assert_eq!(reusable.handle.session_id, "shared-planner");
    assert_eq!(reusable.current_role(), ActorRole::Planner);
    drop(admission);
}

#[tokio::test]
async fn admission_claims_reused_session_marker_and_in_flight_uses_marker_not_opened_at() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (_, created) = post(&app, "/api/tickets", json!({"title": "marker reuse"})).await;
    let ticket_id: unicron_core::TicketId = created["id"].as_str().unwrap().parse().unwrap();
    let ticket = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    let planner = ActorRole::Planner;

    // A session opened before the last save is reusable; admission claims its
    // step marker while holding the binding lock.
    let older = SessionHandle {
        session_id: "planner-reuse".to_string(),
        ticket_id,
        role: planner,
        model: Some("test/model".to_string()),
        opened_at: ticket.updated_at - chrono::Duration::seconds(10),
    };
    app.services
        .session_store
        .record_opened(&older)
        .await
        .unwrap();
    let admission = WorkGate::ensure_ready_for_role(&app.services, &ticket, planner)
        .await
        .expect("earliest ticket is admissible");
    let reusable = admission
        .reusable_session()
        .expect("latest open planner session selected");
    assert_eq!(reusable.handle.session_id, older.session_id);
    let claimed_marker = reusable
        .last_step_at
        .expect("admission returns the claimed marker");
    assert!(claimed_marker > ticket.updated_at);
    drop(admission);

    let records = app
        .services
        .session_store
        .list_session_records_for_ticket(ticket_id)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].handle.session_id, older.session_id);
    assert_eq!(records[0].last_step_at, Some(claimed_marker));
    assert!(
        records[0]
            .last_step_at
            .is_some_and(|at| at > ticket.updated_at),
        "the step marker was persisted for the reused session"
    );

    // A second admission sees the marker after updated_at and refuses the
    // duplicate even though the session's opened_at is old.
    let refusal = WorkGate::ensure_ready_for_role(&app.services, &ticket, planner)
        .await
        .expect_err("duplicate in-flight admission must be refused");
    assert!(refusal.contains("step_in_flight"), "{refusal}");

    // On a fresh ticket, a session opened after updated_at but with an older
    // explicit marker is not in flight: the marker wins over the legacy
    // opened_at fallback, and admission reuses and re-claims it.
    let (_, second_created) = post(&app, "/api/tickets", json!({"title": "marker wins"})).await;
    let second_id: unicron_core::TicketId = second_created["id"].as_str().unwrap().parse().unwrap();
    let second = app.services.tickets.get(second_id).await.unwrap().unwrap();
    let opened_late = SessionHandle {
        session_id: "planner-marker-wins".to_string(),
        ticket_id: second_id,
        role: planner,
        model: Some("test/model".to_string()),
        opened_at: second.updated_at + chrono::Duration::seconds(1),
    };
    app.services
        .session_store
        .record_opened(&opened_late)
        .await
        .unwrap();
    let prior_marker = second.updated_at - chrono::Duration::seconds(1);
    app.services
        .session_store
        .mark_step_started(&opened_late.session_id, prior_marker)
        .await
        .unwrap();
    let admission = WorkGate::ensure_ready_for_role(&app.services, &second, planner)
        .await
        .expect("an old marker does not hold the trigger despite late opened_at");
    let reused = admission
        .reusable_session()
        .expect("the marker-compatible session is reused");
    assert_eq!(reused.handle.session_id, opened_late.session_id);
    assert!(reused.last_step_at.is_some_and(|at| at > second.updated_at));
    drop(admission);
}

#[tokio::test]
async fn admission_refresh_reused_session_marker_after_entry_save() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (_, created) = post(&app, "/api/tickets", json!({"title": "ready refresh"})).await;
    let ticket_id: unicron_core::TicketId = created["id"].as_str().unwrap().parse().unwrap();
    let mut ticket = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    ticket.status = unicron_core::Status::Ready;
    ticket.updated_at = chrono::Utc::now() - chrono::Duration::seconds(60);
    app.services.tickets.save(&mut ticket).await.unwrap();
    let stored = app.services.tickets.get(ticket_id).await.unwrap().unwrap();

    let existing = SessionHandle {
        session_id: "ready-reused-implementer".to_string(),
        ticket_id,
        role: ActorRole::Implementer,
        model: Some("test/model".to_string()),
        opened_at: stored.updated_at - chrono::Duration::seconds(5),
    };
    app.services
        .session_store
        .record_opened(&existing)
        .await
        .unwrap();
    let admission = WorkGate::ensure_ready_for_role(&app.services, &stored, ActorRole::Implementer)
        .await
        .expect("Ready implementer ticket admits the reusable session");
    let claimed = admission
        .reusable_session()
        .expect("reusable session returned")
        .last_step_at
        .expect("admission claimed a step marker");

    // Simulate the Ready → Implementing entry save advancing ticket.updated_at
    // while admission is still held, then the runner refreshing the marker.
    let mut implementing = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    implementing.status = unicron_core::Status::Implementing;
    implementing.updated_at = claimed + chrono::Duration::milliseconds(1);
    app.services.tickets.save(&mut implementing).await.unwrap();
    let entry_saved = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    admission
        .refresh_reused_session(&existing.session_id)
        .await
        .expect("refreshing the reused session marker succeeds");
    drop(admission);

    let records = app
        .services
        .session_store
        .list_session_records_for_ticket(ticket_id)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert!(
        records[0]
            .last_step_at
            .is_some_and(|at| at > entry_saved.updated_at),
        "the refreshed marker is after the entry save: {} <= {}",
        records[0].last_step_at.unwrap(),
        entry_saved.updated_at
    );
    let refusal =
        WorkGate::ensure_ready_for_role(&app.services, &entry_saved, ActorRole::Implementer)
            .await
            .expect_err("duplicate admission must see the refreshed in-flight marker");
    assert!(refusal.contains("step_in_flight"), "{refusal}");
}

#[tokio::test]
async fn concurrent_ticket_creates_allocate_distinct_sequential_work_orders() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let mut events = app.services.fanout.subscribe();
    let services = app.services.clone();
    const COUNT: u64 = 16;
    let results = futures_util::future::join_all((0..COUNT).map(|index| {
        let services = services.clone();
        async move {
            let title = format!("concurrent ticket {index}");
            services
                .create_ticket(&title, None, None, vec![], vec![])
                .await
        }
    }))
    .await;
    let mut summaries = Vec::new();
    for result in results {
        summaries.push(result.expect("concurrent create succeeds"));
    }
    let mut ranks: Vec<u64> = summaries
        .iter()
        .map(|summary| summary.work_order.expect("work order"))
        .collect();
    ranks.sort_unstable();
    assert_eq!(
        ranks,
        (1..=COUNT).collect::<Vec<_>>(),
        "concurrent creates receive distinct sequential ranks"
    );
    let mut created_ids: Vec<String> = summaries.iter().map(|summary| summary.id.clone()).collect();
    created_ids.sort();
    created_ids.dedup();
    assert_eq!(created_ids.len(), COUNT as usize);

    let mut save_order = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let BoardEvent::TicketCreated { ticket_id, .. } = event {
            save_order.push(ticket_id);
        }
    }
    assert_eq!(
        save_order.len(),
        COUNT as usize,
        "one created event per ticket"
    );
    let mut persisted = services.tickets.list().await.unwrap();
    assert_eq!(persisted.len(), COUNT as usize);
    persisted.sort_by_key(|ticket| ticket.execution_order_key());
    let persisted_order: Vec<String> = persisted
        .iter()
        .map(|ticket| ticket.id.to_string())
        .collect();
    let persisted_ranks: Vec<u64> = persisted
        .iter()
        .map(|ticket| ticket.work_order.expect("persisted rank"))
        .collect();
    assert_eq!(persisted_ranks, (1..=COUNT).collect::<Vec<_>>());
    assert_eq!(
        persisted_order, save_order,
        "persisted rank order matches save/publication order"
    );
    for summary in &summaries {
        let id: unicron_core::TicketId = summary.id.parse().unwrap();
        let stored = services.tickets.get(id).await.unwrap().unwrap();
        assert_eq!(stored.work_order, summary.work_order);
    }
}

#[tokio::test]
async fn concurrent_insertions_do_not_reorder_already_admitted_work() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let first = app
        .services
        .create_ticket("admitted first", None, None, vec![], vec![])
        .await
        .unwrap();
    let first_id: unicron_core::TicketId = first.id.parse().unwrap();
    assert_eq!(first.work_order, Some(1));
    let session = app
        .services
        .open_session(first_id, None, None)
        .await
        .unwrap();
    assert_eq!(session.ticket_id, first_id.to_string());

    let mut services = app.services.clone();
    // Single-lane active window: inserted ranks wait behind the admitted
    // work-order rank 1 ticket.
    services.active_ticket_limit = 1;
    const EXTRA: u64 = 8;
    let results = futures_util::future::join_all((0..EXTRA).map(|index| {
        let services = services.clone();
        async move {
            let title = format!("inserted ticket {index}");
            services
                .create_ticket(&title, None, None, vec![], vec![])
                .await
        }
    }))
    .await;
    let mut inserted = Vec::new();
    for result in results {
        inserted.push(result.expect("inserted create succeeds"));
    }
    let mut ranks: Vec<u64> = inserted
        .iter()
        .map(|summary| summary.work_order.expect("rank"))
        .collect();
    ranks.sort_unstable();
    assert_eq!(ranks, (2..=EXTRA + 1).collect::<Vec<_>>());
    let stored_first = services.tickets.get(first_id).await.unwrap().unwrap();
    assert_eq!(
        stored_first.work_order,
        Some(1),
        "admitted ticket keeps its rank"
    );
    assert_eq!(stored_first.status, unicron_core::Status::Idea);
    let sessions = services
        .session_store
        .list_for_ticket(first_id)
        .await
        .unwrap();
    assert!(
        sessions
            .iter()
            .any(|handle| handle.session_id == session.session_id),
        "admitted ticket session remains recorded"
    );
    let later_id: unicron_core::TicketId = inserted[0].id.parse().unwrap();
    let later = services.tickets.get(later_id).await.unwrap().unwrap();
    let refusal = WorkGate::ensure_ready(&services, &later)
        .await
        .expect_err("inserted ticket must not be admitted before earlier work");
    assert!(refusal.contains("out_of_order"), "{refusal}");
    assert!(refusal.contains(&first_id.to_string()), "{refusal}");
}

#[tokio::test]
async fn blocked_ticket_does_not_pause_later_and_resume_wakes_it() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (_, first) = post(&app, "/api/tickets", json!({"title": "first paused work"})).await;
    let (_, second) = post(
        &app,
        "/api/tickets",
        json!({"title": "second waiting work"}),
    )
    .await;
    let first_id: unicron_core::TicketId = first["id"].as_str().unwrap().parse().unwrap();
    let second_id: unicron_core::TicketId = second["id"].as_str().unwrap().parse().unwrap();

    let sink = Arc::new(RecordingTriggerSink::default());
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());
    sink.clear();

    let blocked = services
        .escalate(
            first_id,
            unicron_core::Escalation::new(
                unicron_core::EscalationCase::FailingTests,
                "pause this ticket only",
            ),
        )
        .await
        .expect("escalate first");
    assert_eq!(blocked.status, "blocked");

    // Blocked tickets do not occupy active-window slots or stall later work:
    // the later ticket is admissible and is woken when the slot frees.
    let second_ticket = services.tickets.get(second_id).await.unwrap().unwrap();
    WorkGate::ensure_ready(&services, &second_ticket)
        .await
        .expect("later ticket stays admissible past a blocked earlier ticket");
    let triggers = sink.triggers();
    assert!(
        triggers
            .iter()
            .any(|trigger| trigger.ticket_id == second_id),
        "blocking the earlier ticket wakes the later active-window ticket: {triggers:?}"
    );

    // Reconcile also dispatches the later ticket past the blocked one.
    sink.clear();
    let mut second_stored = services.tickets.get(second_id).await.unwrap().unwrap();
    second_stored.updated_at = chrono::Utc::now() - chrono::Duration::seconds(3600);
    services.tickets.save(&mut second_stored).await.unwrap();
    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .unwrap();
    assert!(
        sink.triggers()
            .iter()
            .any(|trigger| trigger.ticket_id == second_id),
        "reconcile dispatches the later ticket past the blocked one: {:?}",
        sink.triggers()
    );

    // Resuming the blocked ticket publishes its resumed status trigger and
    // both tickets remain in the active window.
    sink.clear();
    let resumed = services.resume(first_id).await.expect("resume first");
    assert_eq!(resumed.status, "idea");
    let triggers = sink.triggers();
    assert!(
        triggers
            .iter()
            .any(|trigger| trigger.ticket_id == first_id
                && trigger.status == unicron_core::Status::Idea),
        "resuming the blocked ticket must publish its trigger: {triggers:?}"
    );
    let second_ticket = services.tickets.get(second_id).await.unwrap().unwrap();
    WorkGate::ensure_ready(&services, &second_ticket)
        .await
        .expect("both resumed and later tickets fit the active window");
}

#[tokio::test]
async fn reconcile_processes_active_window_and_skips_done_after_wake() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (_, first) = post(
        &app,
        "/api/tickets",
        json!({"title": "first reconcile work"}),
    )
    .await;
    let (_, second) = post(
        &app,
        "/api/tickets",
        json!({"title": "second reconcile work"}),
    )
    .await;
    let first_id: unicron_core::TicketId = first["id"].as_str().unwrap().parse().unwrap();
    let second_id: unicron_core::TicketId = second["id"].as_str().unwrap().parse().unwrap();
    for ticket_id in [first_id, second_id] {
        let mut ticket = app.services.tickets.get(ticket_id).await.unwrap().unwrap();
        ticket.updated_at = chrono::Utc::now() - chrono::Duration::seconds(3600);
        app.services.tickets.save(&mut ticket).await.unwrap();
    }

    let sink = Arc::new(RecordingTriggerSink::with_queue_metrics(
        QueueMetrics::default(),
    ));
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());
    reconcile_once(&services, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    let triggers = sink.triggers();
    assert_eq!(
        triggers.len(),
        2,
        "both active-window tickets reconcile in work order: {triggers:?}"
    );
    assert_eq!(triggers[0].ticket_id, first_id);
    assert_eq!(triggers[1].ticket_id, second_id);

    // Finishing the first ticket leaves only the second in the active window
    // on the next reconcile pass; the Done ticket is skipped.
    let mut first_ticket = services.tickets.get(first_id).await.unwrap().unwrap();
    first_ticket.status = unicron_core::Status::Done;
    services.tickets.save(&mut first_ticket).await.unwrap();
    let mut second_ticket = services.tickets.get(second_id).await.unwrap().unwrap();
    second_ticket.updated_at = chrono::Utc::now() - chrono::Duration::seconds(3600);
    services.tickets.save(&mut second_ticket).await.unwrap();
    sink.clear();
    reconcile_once(&services, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    let triggers = sink.triggers();
    assert_eq!(
        triggers.len(),
        1,
        "remaining active-window ticket reconciles after Done: {triggers:?}"
    );
    assert_eq!(triggers[0].ticket_id, second_id);
}

#[tokio::test]
async fn done_wake_refills_active_window_without_duplicating_in_flight_work() {
    let (_dir, project) = tmp_project();
    let app = test_app(&project);
    let (_, first) = post(&app, "/api/tickets", json!({"title": "first waker"})).await;
    let (_, second) = post(&app, "/api/tickets", json!({"title": "second waker"})).await;
    let (_, third) = post(&app, "/api/tickets", json!({"title": "third waker"})).await;
    let (_, fourth) = post(&app, "/api/tickets", json!({"title": "fourth waker"})).await;
    let ids: Vec<unicron_core::TicketId> = [first, second, third, fourth]
        .iter()
        .map(|ticket| ticket["id"].as_str().unwrap().parse().unwrap())
        .collect();
    let first_id = ids[0];
    let second_id = ids[1];
    let fourth_id = ids[3];

    let sink = Arc::new(RecordingTriggerSink::default());
    let mut services = app.services.clone();
    services.triggers = Some(sink.clone());

    // Model the production runner's direct repository save of a Done ticket.
    let mut first_ticket = services.tickets.get(first_id).await.unwrap().unwrap();
    first_ticket.status = unicron_core::Status::Done;
    services.tickets.save(&mut first_ticket).await.unwrap();

    // Only a Done (or Blocked) completed ticket wakes eligible work.
    let second_ticket = services.tickets.get(second_id).await.unwrap().unwrap();
    assert_eq!(
        services
            .wake_next_ordered_ticket_after_done(&second_ticket)
            .await
            .unwrap(),
        None
    );
    assert!(
        sink.triggers().is_empty(),
        "a non-Done/non-Blocked ticket must not wake work"
    );

    // Mark the remaining already-active tickets as in flight with open
    // sessions; waking after Done must not duplicate their triggers and only
    // the newly admitted fourth ticket receives a trigger.
    for id in [ids[1], ids[2]] {
        services
            .open_session(id, None, None)
            .await
            .expect("open in-flight session");
    }
    assert_eq!(
        services
            .wake_next_ordered_ticket_after_done(&first_ticket)
            .await
            .unwrap(),
        Some(fourth_id)
    );
    let triggers = sink.triggers();
    assert_eq!(triggers.len(), 1, "{triggers:?}");
    assert_eq!(triggers[0].ticket_id, fourth_id);
    assert_eq!(triggers[0].status, unicron_core::Status::Idea);
    assert_eq!(triggers[0].role, Some(ActorRole::Planner));

    // Verify the active binding is respected.
    sink.clear();
    let other = tempfile::tempdir().unwrap();
    services.project.set(Some(other.path().to_path_buf()));
    assert_eq!(
        services
            .wake_next_ordered_ticket_after_done(&first_ticket)
            .await
            .unwrap(),
        None
    );
    assert!(
        sink.triggers().is_empty(),
        "a ticket in an inactive project must not wake its next work"
    );

    // Without a trigger sink there is no wake publication.
    services.project.set(Some(project.clone()));
    let mut no_sink = services.clone();
    no_sink.triggers = None;
    assert_eq!(
        no_sink
            .wake_next_ordered_ticket_after_done(&first_ticket)
            .await
            .unwrap(),
        None
    );
    assert!(sink.triggers().is_empty());
}
