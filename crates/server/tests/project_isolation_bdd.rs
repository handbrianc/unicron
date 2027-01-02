//! Executable Gherkin scenarios for the project-isolation OpenSpec change,
//! bound to the server's in-memory stack. These cover the backend behaviors
//! that browser E2E cannot observe: unbound/creation/activation persistence,
//! activation rollback, legacy stamp fallback, the orchestrator work gate,
//! reconcile scoping, and per-project session addressing.

#![cfg(feature = "ssr")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use cucumber::{StatsWriter as _, World as _, given, then, when};
use futures_util::future::BoxFuture;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use unicron_core::memory::{
    InMemoryEscalationStore, InMemoryFactoryStateStore, InMemorySessionGateway,
    InMemorySessionStore, InMemoryTicketRepository, InMemoryTranscriptStore,
};
use unicron_core::ports::{FactoryStateStore, SessionHandle, SessionRequest};
use unicron_core::{GatewayError, SessionGateway, TicketId};
use unicron_opencode_client::OpenCodeClient;
use unicron_orchestrator::WorkGate;
use unicron_server::bootstrap::{
    BootstrapError, BootstrapReport, BootstrapStep, ProjectBootstrapper, SharedProjectBootstrapper,
};
use unicron_server::events::InMemoryFanout;
use unicron_server::real::reconcile_once;
use unicron_server::serve::build_router;
use unicron_server::state::{
    AgentSessions, AppServices, ProjectHandle, SessionRegistry, TriggerSink,
};

// --- deterministic test doubles ---------------------------------------------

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

#[derive(Default)]
struct RecordingTriggerSink(Mutex<Vec<unicron_core::WorkTrigger>>);

impl RecordingTriggerSink {
    fn triggers(&self) -> Vec<unicron_core::WorkTrigger> {
        self.0.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

impl TriggerSink for RecordingTriggerSink {
    fn publish_trigger(&self, trigger: unicron_core::WorkTrigger) {
        self.0.lock().unwrap().push(trigger);
    }
}

/// Wraps the in-memory session gateway and records every open request so the
/// scenario can assert which project directory a role session addressed.
#[derive(Default)]
struct RecordingSessions {
    inner: InMemorySessionGateway,
    requests: Mutex<Vec<SessionRequest>>,
}

impl RecordingSessions {
    fn requests(&self) -> Vec<SessionRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl AgentSessions for RecordingSessions {
    fn open(&self, request: SessionRequest) -> BoxFuture<'_, Result<SessionHandle, GatewayError>> {
        self.requests.lock().unwrap().push(request.clone());
        Box::pin(async move { SessionGateway::open(&self.inner, request).await })
    }

    fn send_prompt<'a>(
        &'a self,
        session_id: &'a str,
        prompt: String,
    ) -> BoxFuture<'a, Result<(), GatewayError>> {
        Box::pin(async move { SessionGateway::send_prompt(&self.inner, session_id, prompt).await })
    }

    fn close<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<(), GatewayError>> {
        Box::pin(async move { SessionGateway::close(&self.inner, session_id).await })
    }
}

// --- world ------------------------------------------------------------------

fn build_services(
    root: &Path,
    project: Option<PathBuf>,
    boot_binding: Option<PathBuf>,
    bootstrap: Arc<TestBootstrap>,
    factory_state: Arc<InMemoryFactoryStateStore>,
    sessions: Arc<RecordingSessions>,
    sink: Arc<RecordingTriggerSink>,
) -> AppServices {
    let project_bootstrapper: SharedProjectBootstrapper = bootstrap;
    let sessions: Arc<dyn AgentSessions> = sessions;
    let triggers: Arc<dyn TriggerSink> = sink;
    AppServices {
        tickets: Arc::new(InMemoryTicketRepository::new()),
        human_actions: Default::default(),
        sessions,
        session_store: Arc::new(InMemorySessionStore::new()),
        transcripts: Arc::new(InMemoryTranscriptStore::new()),
        escalations: Arc::new(InMemoryEscalationStore::new()),
        factory_state,
        fanout: InMemoryFanout::shared(64),
        client: Arc::new(OpenCodeClient::new("http://127.0.0.1:1").expect("client")),
        registry: SessionRegistry::new(),
        project: ProjectHandle::new(project.clone()),
        boot_binding,
        binding_lock: Default::default(),
        projects_root: Some(root.to_path_buf()),
        triggers: Some(triggers),
        project_bootstrapper,
        bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        prd_proof_verifier: Some(Arc::new(unicron_server::prd::StructuralPrdProofVerifier)),
        best_practices_library: None,
        active_ticket_limit: 3,
        terminal_env_override: Some(false),
        terminal_allowed_hosts: Vec::new(),
        host_tools: Arc::new(unicron_server::hosttools::DirectHostToolBackend::new()),
    }
}

#[derive(cucumber::World)]
struct IsolationWorld {
    root: tempfile::TempDir,
    services: AppServices,
    router: axum::Router,
    bootstrap: Arc<TestBootstrap>,
    factory_state: Arc<InMemoryFactoryStateStore>,
    sink: Arc<RecordingTriggerSink>,
    sessions: Arc<RecordingSessions>,
    projects: HashMap<String, PathBuf>,
    tickets: HashMap<String, TicketId>,
    active: Option<String>,
    bootstrap_before: usize,
    gate_error: Option<String>,
    refusal: Option<(StatusCode, Value)>,
    board: Option<Value>,
    attempted_project: Option<String>,
}

impl std::fmt::Debug for IsolationWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IsolationWorld")
            .field("projects", &self.projects)
            .field("tickets", &self.tickets)
            .field("active", &self.active)
            .finish()
    }
}

impl Default for IsolationWorld {
    fn default() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let bootstrap = Arc::new(TestBootstrap::default());
        let factory_state = Arc::new(InMemoryFactoryStateStore::new());
        let sink = Arc::new(RecordingTriggerSink::default());
        let sessions = Arc::new(RecordingSessions::default());
        let services = build_services(
            root.path(),
            None,
            None,
            bootstrap.clone(),
            factory_state.clone(),
            sessions.clone(),
            sink.clone(),
        );
        let router = build_router(services.clone());
        Self {
            root,
            services,
            router,
            bootstrap,
            factory_state,
            sink,
            sessions,
            projects: HashMap::new(),
            tickets: HashMap::new(),
            active: None,
            bootstrap_before: 0,
            gate_error: None,
            refusal: None,
            board: None,
            attempted_project: None,
        }
    }
}

impl IsolationWorld {
    fn project_dir(&self, alias: &str) -> PathBuf {
        self.projects
            .get(alias)
            .cloned()
            .unwrap_or_else(|| panic!("unknown project alias `{alias}`"))
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let response = self
            .router
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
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

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let response = self
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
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

    async fn board(&self) -> Value {
        let (status, body) = self.get("/api/board").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn create_project(&mut self, alias: &str) -> PathBuf {
        let (status, body) = self.post("/api/projects", json!({"name": alias})).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let dir = self.root.path().join(alias);
        self.projects.insert(alias.to_string(), dir.clone());
        self.active = Some(alias.to_string());
        dir
    }

    async fn activate_project(&mut self, alias: &str) {
        let (status, body) = self
            .post(&format!("/api/projects/{alias}/activate"), json!({}))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        self.active = Some(alias.to_string());
    }

    async fn create_ticket_in(&mut self, key: &str, title: &str) -> TicketId {
        let (status, body) = self.post("/api/tickets", json!({"title": title})).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id: TicketId = body["id"].as_str().unwrap().parse().unwrap();
        self.tickets.insert(key.to_string(), id);
        id
    }

    fn reboot_bound(&mut self, binding: PathBuf) {
        self.bootstrap = Arc::new(TestBootstrap::default());
        self.factory_state = Arc::new(InMemoryFactoryStateStore::new());
        self.sessions = Arc::new(RecordingSessions::default());
        self.sink = Arc::new(RecordingTriggerSink::default());
        self.services = build_services(
            self.root.path(),
            Some(binding.clone()),
            Some(binding),
            self.bootstrap.clone(),
            self.factory_state.clone(),
            self.sessions.clone(),
            self.sink.clone(),
        );
        self.router = build_router(self.services.clone());
        self.projects.clear();
        self.tickets.clear();
        self.active = None;
        self.bootstrap_before = 0;
        self.gate_error = None;
        self.refusal = None;
        self.board = None;
        self.attempted_project = None;
    }
}

// --- steps: setup and board reads -------------------------------------------

#[given(expr = "an unbound instance with a projects root containing project {string}")]
async fn unbound_with_project(world: &mut IsolationWorld, name: String) {
    let dir = world.root.path().join(&name);
    std::fs::create_dir(&dir).unwrap();
    world.projects.insert(name, dir);
    assert!(world.services.project.get().is_none());
}

#[given(expr = "a stored ticket stamped to project {string}")]
async fn stored_ticket(world: &mut IsolationWorld, name: String) {
    let dir = world.project_dir(&name);
    let mut ticket = unicron_core::Ticket::new("orphan");
    ticket.project = Some(dir.to_string_lossy().into_owned());
    world.services.tickets.save(&mut ticket).await.unwrap();
    world.tickets.insert("orphan".to_string(), ticket.id);
}

#[when(expr = "the board is read")]
async fn read_board(world: &mut IsolationWorld) {
    let (status, body) = world.get("/api/board").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    world.board = Some(body);
}

#[then(expr = "the board reports no active project and no tickets")]
async fn board_unbound(world: &mut IsolationWorld) {
    let board = world.board.as_ref().expect("board was read");
    assert!(board["project"].is_null(), "{board}");
    assert_eq!(board["tickets"], json!([]), "{board}");
}

#[then(expr = "the board lists project {string}")]
async fn board_lists_project(world: &mut IsolationWorld, name: String) {
    let board = world.board.as_ref().expect("board was read");
    let expected = world.project_dir(&name);
    let projects = board["projects"].as_array().expect("projects array");
    assert!(
        projects.iter().any(|project| {
            project["name"].as_str() == Some(name.as_str())
                && project["path"].as_str() == Some(expected.to_string_lossy().as_ref())
        }),
        "{board}"
    );
}

#[given(expr = "an unbound instance with a projects root")]
async fn unbound_instance(world: &mut IsolationWorld) {
    assert!(world.services.project.get().is_none());
}

#[given(expr = "project {string} created through the factory with a ticket")]
async fn project_with_ticket(world: &mut IsolationWorld, name: String) {
    let dir = world.create_project(&name).await;
    assert_eq!(
        world.factory_state.get_active().await.unwrap(),
        Some(dir.to_string_lossy().into_owned())
    );
    world.create_ticket_in(&name, "Alpha work").await;
}

#[when(expr = "project {string} is created through the factory")]
async fn create_project_step(world: &mut IsolationWorld, name: String) {
    world.create_project(&name).await;
}

#[then(expr = "the active project is {string}")]
async fn active_project_is(world: &mut IsolationWorld, name: String) {
    let expected = world.project_dir(&name);
    assert_eq!(world.services.project.get(), Some(expected.clone()));
    assert_eq!(
        world.factory_state.get_active().await.unwrap(),
        Some(expected.to_string_lossy().into_owned())
    );
    let board = world.board().await;
    assert_eq!(board["project"], expected.to_string_lossy().as_ref());
}

#[then(expr = "the board shows none of project {string}'s tickets")]
async fn board_hides_other_project(world: &mut IsolationWorld, name: String) {
    let id = *world.tickets.get(&name).expect("ticket recorded");
    let board = world.board().await;
    let tickets = board["tickets"].as_array().expect("tickets array");
    assert!(
        !tickets
            .iter()
            .any(|ticket| ticket["id"].as_str() == Some(id.to_string().as_str())),
        "{board}"
    );
}

#[then(expr = "reading project {string}'s ticket is refused with wrong_project")]
async fn detail_refused_wrong_project(world: &mut IsolationWorld, name: String) {
    let id = *world.tickets.get(&name).expect("ticket recorded");
    let (status, body) = world.get(&format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "wrong_project", "{body}");
    let message = body["message"].as_str().unwrap();
    let ticket_dir = world.project_dir(&name);
    let active = world.active.clone().expect("active project");
    let active_dir = world.project_dir(&active);
    assert!(
        message.contains(ticket_dir.to_string_lossy().as_ref()),
        "{body}"
    );
    assert!(
        message.contains(active_dir.to_string_lossy().as_ref()),
        "{body}"
    );
}

// --- steps: activation and persistence --------------------------------------

#[given(expr = "project {string} with a ticket exists, then project {string} becomes active")]
async fn project_then_activate(world: &mut IsolationWorld, first: String, second: String) {
    world.create_project(&first).await;
    world.create_ticket_in(&first, "Alpha work").await;
    world.create_project(&second).await;
}

#[when(expr = "the operator activates project {string}")]
async fn operator_activates(world: &mut IsolationWorld, name: String) {
    world.activate_project(&name).await;
}

#[then(expr = "project {string} is persisted and live as the active project")]
async fn project_persisted_and_live(world: &mut IsolationWorld, name: String) {
    let expected = world.project_dir(&name);
    assert_eq!(world.services.project.get(), Some(expected.clone()));
    assert_eq!(
        world.factory_state.get_active().await.unwrap(),
        Some(expected.to_string_lossy().into_owned())
    );
    let board = world.board().await;
    assert_eq!(board["project"], expected.to_string_lossy().as_ref());
}

#[then(expr = "the board shows project {string}'s ticket")]
async fn board_shows_ticket(world: &mut IsolationWorld, name: String) {
    let id = *world.tickets.get(&name).expect("ticket recorded");
    let board = world.board().await;
    let tickets = board["tickets"].as_array().expect("tickets array");
    assert!(
        tickets
            .iter()
            .any(|ticket| ticket["id"].as_str() == Some(id.to_string().as_str())),
        "{board}"
    );
}

#[given(expr = "project {string} is the active project")]
async fn project_is_active(world: &mut IsolationWorld, name: String) {
    world.create_project(&name).await;
}

#[given(expr = "project {string} exists on disk but its bootstrap fails")]
async fn project_bootstrap_fails(world: &mut IsolationWorld, name: String) {
    let dir = world.root.path().join(&name);
    std::fs::create_dir(&dir).unwrap();
    world.projects.insert(name, dir);
    world
        .bootstrap
        .fail(BootstrapStep::OpencodeInit, "beta bootstrap failed");
}

#[when(expr = "the operator activates project {string} through the factory")]
async fn activation_attempt(world: &mut IsolationWorld, name: String) {
    world.attempted_project = Some(name.clone());
    let (status, body) = world
        .post(&format!("/api/projects/{name}/activate"), json!({}))
        .await;
    world.refusal = Some((status, body));
}

#[then(expr = "activation is refused with project_bootstrap")]
async fn activation_refused_bootstrap(world: &mut IsolationWorld) {
    let (status, body) = world.refusal.as_ref().expect("activation response");
    assert_eq!(*status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["code"], "project_bootstrap", "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| message.contains("beta bootstrap failed")),
        "{body}"
    );
}

#[then(expr = "the active and persisted projects remain {string}")]
async fn active_and_persisted_remain(world: &mut IsolationWorld, name: String) {
    let expected = world.project_dir(&name);
    assert_eq!(world.services.project.get(), Some(expected.clone()));
    assert_eq!(
        world.factory_state.get_active().await.unwrap(),
        Some(expected.to_string_lossy().into_owned())
    );
}

#[when(expr = "the bootstrap failure is cleared and activation is retried")]
async fn clear_failure_and_retry(world: &mut IsolationWorld) {
    world.bootstrap.clear_failure();
    let name = world
        .attempted_project
        .clone()
        .expect("activation was attempted");
    let (status, body) = world
        .post(&format!("/api/projects/{name}/activate"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    world.active = Some(name);
}

#[then(expr = "project {string} becomes the active and persisted project")]
async fn project_becomes_active_persisted(world: &mut IsolationWorld, name: String) {
    let expected = world.project_dir(&name);
    assert_eq!(world.services.project.get(), Some(expected.clone()));
    assert_eq!(
        world.factory_state.get_active().await.unwrap(),
        Some(expected.to_string_lossy().into_owned())
    );
}

// --- steps: legacy rows -----------------------------------------------------

#[given(expr = "an instance booted bound to project {string} with a legacy ticket")]
async fn booted_with_legacy(world: &mut IsolationWorld, name: String) {
    let dir = world.root.path().join(&name);
    let change = dir.join("openspec/changes/legacy-change");
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(
        change.join("proposal.md"),
        "# Proposal\n\nin the boot project\n",
    )
    .unwrap();

    world.reboot_bound(dir.clone());
    world.projects.insert(name.clone(), dir);
    world.active = Some(name);

    let mut ticket = unicron_core::Ticket::new("legacy work");
    ticket.openspec = Some(unicron_core::OpenSpecLink {
        change_id: "legacy-change".to_string(),
        proposal: None,
        supplemental_docs: Vec::new(),
    });
    ticket.project = None;
    world.services.tickets.save(&mut ticket).await.unwrap();
    world.tickets.insert("legacy".to_string(), ticket.id);
}

#[when(expr = "project {string} becomes active")]
async fn project_becomes_active(world: &mut IsolationWorld, name: String) {
    if world.projects.contains_key(&name) {
        world.activate_project(&name).await;
    } else {
        world.create_project(&name).await;
    }
}

#[when(expr = "project {string} becomes active again")]
async fn project_becomes_active_again(world: &mut IsolationWorld, name: String) {
    assert!(
        world.projects.contains_key(&name),
        "project `{name}` must already exist"
    );
    world.activate_project(&name).await;
}

#[then(expr = "the legacy ticket is hidden and refused with wrong_project")]
async fn legacy_hidden_and_refused(world: &mut IsolationWorld) {
    let id = *world.tickets.get("legacy").expect("legacy ticket recorded");
    let board = world.board().await;
    let tickets = board["tickets"].as_array().expect("tickets array");
    assert!(
        !tickets
            .iter()
            .any(|ticket| ticket["id"].as_str() == Some(id.to_string().as_str())),
        "{board}"
    );

    let (status, body) = world.get(&format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "wrong_project", "{body}");
    let message = body["message"].as_str().unwrap();
    let boot_dir = world.project_dir("alpha");
    let active_dir = world.project_dir(&world.active.clone().expect("active project"));
    assert!(
        message.contains(boot_dir.to_string_lossy().as_ref()),
        "{body}"
    );
    assert!(
        message.contains(active_dir.to_string_lossy().as_ref()),
        "{body}"
    );
}

#[then(expr = "the legacy ticket reads the proposal from boot project {string}")]
async fn legacy_reads_boot_proposal(world: &mut IsolationWorld, name: String) {
    let id = *world.tickets.get("legacy").expect("legacy ticket recorded");
    let (status, body) = world.get(&format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["project"],
        world.project_dir(&name).to_string_lossy().as_ref()
    );
    assert!(
        body["proposal"]["content"]
            .as_str()
            .is_some_and(|content| content.contains("in the boot project")),
        "{body}"
    );
}

// --- steps: work gate, reconcile, and session addressing --------------------

#[given(expr = "project {string} has a ticket and project {string} is active")]
async fn project_ticket_and_other_active(
    world: &mut IsolationWorld,
    ticket_project: String,
    active_project: String,
) {
    world.create_project(&ticket_project).await;
    world.create_ticket_in(&ticket_project, "Alpha work").await;
    world.create_project(&active_project).await;
}

#[given(expr = "project {string} has a non-terminal ticket and project {string} is active")]
async fn non_terminal_ticket_other_active(
    world: &mut IsolationWorld,
    ticket_project: String,
    active_project: String,
) {
    world.create_project(&ticket_project).await;
    world.create_ticket_in(&ticket_project, "Alpha work").await;
    world.create_project(&active_project).await;
}

#[given(expr = "a ticket exists in active project {string}")]
async fn ticket_in_active_project(world: &mut IsolationWorld, name: String) {
    assert_eq!(world.active.as_deref(), Some(name.as_str()));
    world.create_ticket_in(&name, "Beta work").await;
}

#[when(expr = "the work gate checks the ticket from project {string}")]
async fn work_gate_checks(world: &mut IsolationWorld, name: String) {
    let id = *world.tickets.get(&name).expect("ticket recorded");
    let ticket = world.services.tickets.get(id).await.unwrap().unwrap();
    world.bootstrap_before = world.bootstrap.calls().len();
    let result = WorkGate::ensure_ready(&world.services, &ticket).await;
    world.gate_error = Some(result.expect_err("work gate refuses a non-active ticket"));
}

#[then(expr = "the step is refused with wrong_project naming both projects")]
async fn step_refused_wrong_project(world: &mut IsolationWorld) {
    let error = world.gate_error.as_ref().expect("gate result recorded");
    assert!(error.contains("wrong_project"), "{error}");
    let alpha_dir = world.project_dir("alpha");
    let beta_dir = world.project_dir("beta");
    assert!(
        error.contains(alpha_dir.to_string_lossy().as_ref()),
        "{error}"
    );
    assert!(
        error.contains(beta_dir.to_string_lossy().as_ref()),
        "{error}"
    );
}

#[then(expr = "no bootstrap work runs and no session opens")]
async fn no_bootstrap_no_session(world: &mut IsolationWorld) {
    assert_eq!(world.bootstrap.calls().len(), world.bootstrap_before);
    assert!(world.sessions.requests().is_empty());
    let id = *world.tickets.get("alpha").expect("ticket recorded");
    assert!(world.services.registry.list_for_ticket(&id).is_empty());
}

#[when(expr = "the reconciler runs")]
async fn reconciler_runs(world: &mut IsolationWorld) {
    world.sink.clear();
    world.bootstrap_before = world.bootstrap.calls().len();
    reconcile_once(&world.services, Duration::from_secs(0))
        .await
        .unwrap();
}

#[then(expr = "no trigger is derived for project {string}'s ticket")]
async fn no_trigger_for_project(world: &mut IsolationWorld, name: String) {
    let id = *world.tickets.get(&name).expect("ticket recorded");
    let triggers = world.sink.triggers();
    assert!(
        !triggers.iter().any(|trigger| trigger.ticket_id == id),
        "{triggers:?}"
    );
}

#[then(expr = "no bootstrap work runs for project {string}")]
async fn no_bootstrap_for_project(world: &mut IsolationWorld, _name: String) {
    assert_eq!(world.bootstrap.calls().len(), world.bootstrap_before);
}

#[when(expr = "the active ticket's agent session is opened")]
async fn active_ticket_session_opened(world: &mut IsolationWorld) {
    let active = world.active.clone().expect("active project");
    let id = *world
        .tickets
        .get(&active)
        .expect("active project ticket recorded");
    // Open a role session (not the status's default planner role, so the
    // reconcile trigger check below still sees the planner step as pending).
    let (status, body) = world
        .post(
            &format!("/api/tickets/{id}/sessions"),
            json!({"role": "implementer"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[then(expr = "a trigger is derived for project {string}'s ticket")]
async fn trigger_derived_for_project(world: &mut IsolationWorld, name: String) {
    let id = *world.tickets.get(&name).expect("ticket recorded");
    let triggers = world.sink.triggers();
    assert!(
        triggers.iter().any(|trigger| trigger.ticket_id == id),
        "{triggers:?}"
    );
}

#[then(expr = "the session request addresses project {string}'s directory")]
async fn session_request_addresses(world: &mut IsolationWorld, name: String) {
    let expected = world.project_dir(&name);
    let expected = expected.to_string_lossy().into_owned();
    let requests = world.sessions.requests();
    assert!(!requests.is_empty(), "no session request was recorded");
    assert!(
        requests
            .iter()
            .any(|request| request.directory.as_deref() == Some(expected.as_str())),
        "session request did not address `{expected}`"
    );
}

#[given(
    expr = "project {string} has a non-terminal ticket and reconcile ran while project {string} was active"
)]
async fn reconcile_ran_while_inactive(
    world: &mut IsolationWorld,
    ticket_project: String,
    active_project: String,
) {
    world.create_project(&ticket_project).await;
    world.create_ticket_in(&ticket_project, "Alpha work").await;
    world.create_project(&active_project).await;
    world.sink.clear();
    reconcile_once(&world.services, Duration::from_secs(0))
        .await
        .unwrap();
    assert!(
        world.sink.triggers().is_empty(),
        "reconcile must skip the inactive project's ticket"
    );
}

#[when(expr = "the operator activates project {string} again and reconcile runs")]
async fn reactivate_and_reconcile(world: &mut IsolationWorld, name: String) {
    world.activate_project(&name).await;
    world.sink.clear();
    world.bootstrap_before = world.bootstrap.calls().len();
    reconcile_once(&world.services, Duration::from_secs(0))
        .await
        .unwrap();
}

#[then(
    expr = "a trigger is derived for project {string}'s ticket and it addresses project {string}"
)]
async fn trigger_and_addressing(
    world: &mut IsolationWorld,
    ticket_project: String,
    address_project: String,
) {
    let id = *world.tickets.get(&ticket_project).expect("ticket recorded");
    let triggers = world.sink.triggers();
    assert!(
        triggers.iter().any(|trigger| trigger.ticket_id == id),
        "{triggers:?}"
    );
    let ticket = world.services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(
        world.services.ticket_project(&ticket),
        Some(world.project_dir(&address_project))
    );
}

#[tokio::test]
async fn project_isolation_runtime_scenarios() {
    let features = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/features");
    let writer = IsolationWorld::cucumber()
        .with_default_cli()
        .run(features)
        .await;
    assert!(
        !writer.execution_has_failed(),
        "project-isolation runtime BDD scenarios failed"
    );
}
