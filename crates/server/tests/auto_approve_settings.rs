//! Integration tests for the proposal auto-approval setting and automatic
//! approval behavior (change prd-ticket-quality-and-auto-approve, design
//! D1/D2): settings API persistence, automatic approval on ticket creation
//! and drafted-proposal attachment, the sweep on toggle-on (including
//! approving and resuming `proposal_approval` blocks), honest system-actor
//! attribution, and the reconcile safety net.

#![cfg(feature = "ssr")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::future::BoxFuture;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use unicron_core::memory::{
    InMemoryEscalationStore, InMemoryFactoryStateStore, InMemorySessionGateway,
    InMemorySessionStore, InMemoryTicketRepository, InMemoryTranscriptStore,
};
use unicron_core::ticket::AUTO_APPROVAL_IDENTITY;
use unicron_core::{
    Actor, ActorRole, EscalationCase, EventKind, Status, Ticket, TicketId, WorkTrigger,
};
use unicron_opencode_client::OpenCodeClient;
use unicron_server::bootstrap::{BootstrapError, BootstrapReport, ProjectBootstrapper};
use unicron_server::events::InMemoryFanout;
use unicron_server::real::reconcile_once;
use unicron_server::serve::build_router;
use unicron_server::state::{AppServices, ProjectHandle, SessionRegistry, TriggerSink};

#[derive(Default)]
struct TestBootstrap;

impl ProjectBootstrapper for TestBootstrap {
    fn ensure<'a>(
        &'a self,
        _project: &'a Path,
    ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
        Box::pin(async { Ok(BootstrapReport::default()) })
    }
}

#[derive(Default)]
struct RecordingSink(Mutex<Vec<WorkTrigger>>);

impl RecordingSink {
    fn triggers(&self) -> Vec<WorkTrigger> {
        self.0.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

impl TriggerSink for RecordingSink {
    fn publish_trigger(&self, trigger: WorkTrigger) {
        self.0.lock().unwrap().push(trigger);
    }
}

struct TestApp {
    router: axum::Router,
    services: AppServices,
    triggers: Arc<RecordingSink>,
}

fn test_app(project: &Path) -> TestApp {
    let triggers = Arc::new(RecordingSink::default());
    let services = AppServices {
        tickets: Arc::new(InMemoryTicketRepository::new()),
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
        project: ProjectHandle::new(Some(project.to_path_buf())),
        boot_binding: Some(project.to_path_buf()),
        binding_lock: Default::default(),
        projects_root: None,
        triggers: Some(triggers.clone()),
        project_bootstrapper: Arc::new(TestBootstrap),
        bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        prd_proof_verifier: Some(Arc::new(unicron_server::prd::StructuralPrdProofVerifier)),
        best_practices_library: None,
        terminal_enabled: false,
        terminal_allowed_hosts: Vec::new(),
        host_tools: Arc::new(unicron_server::hosttools::DirectHostToolBackend::new()),
    };
    let router = build_router(services.clone());
    TestApp {
        router,
        services,
        triggers,
    }
}

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    (dir, path)
}

fn write_proposal(project: &Path, change_id: &str) {
    let dir = project.join("openspec/changes").join(change_id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("proposal.md"),
        "# Proposal\n\nShip the requested capability.\n",
    )
    .unwrap();
}

async fn get(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let response = app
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

async fn post(app: &TestApp, uri: &str, body: Value) -> (StatusCode, Value) {
    let response = app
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

fn ticket_id(ticket: &Value) -> TicketId {
    ticket["id"]
        .as_str()
        .expect("ticket id")
        .parse()
        .expect("valid ticket uuid")
}

fn assert_automatic_approval(ticket: &Ticket) {
    let approval = ticket.approval.as_ref().expect("approval recorded");
    assert_eq!(approval.approved_by, AUTO_APPROVAL_IDENTITY);
    let event = ticket
        .events
        .iter()
        .rev()
        .find(|event| matches!(event.kind, EventKind::ProposalApproved { .. }))
        .expect("proposal approved event");
    assert_eq!(event.actor, Actor::system());
    assert_eq!(event.actor.role, ActorRole::System);
    assert_ne!(event.actor.role, ActorRole::Human);
    assert!(matches!(
        &event.kind,
        EventKind::ProposalApproved { approved_by } if approved_by == AUTO_APPROVAL_IDENTITY
    ));
}

#[tokio::test]
async fn settings_default_false_and_post_persists_the_toggle() {
    let (_dir, project) = project();
    let app = test_app(&project);

    let (status, settings) = get(&app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings, json!({"auto_approve_proposals": false}));

    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["auto_approve_proposals"], false);

    let (status, updated) = post(
        &app,
        "/api/settings",
        json!({"auto_approve_proposals": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["auto_approve_proposals"], true);

    let (status, settings) = get(&app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["auto_approve_proposals"], true);
    let (status, board) = get(&app, "/api/board").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    assert_eq!(board["auto_approve_proposals"], true);

    let (status, updated) = post(
        &app,
        "/api/settings",
        json!({"auto_approve_proposals": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["auto_approve_proposals"], false);
    let (status, settings) = get(&app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["auto_approve_proposals"], false);
}

#[tokio::test]
async fn enabled_setting_auto_approves_a_ticket_created_with_a_proposal() {
    let (_dir, project) = project();
    write_proposal(&project, "auto-created");
    let app = test_app(&project);

    let (status, updated) = post(
        &app,
        "/api/settings",
        json!({"auto_approve_proposals": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");

    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "Auto approved", "change_id": "auto-created"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["status"], "proposed");
    let id = ticket_id(&ticket);

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["approved"], true, "{detail}");

    let stored = app.services.tickets.get(id).await.unwrap().unwrap();
    assert_automatic_approval(&stored);
}

#[tokio::test]
async fn disabled_setting_leaves_the_ticket_unapproved_until_a_human_approves() {
    let (_dir, project) = project();
    write_proposal(&project, "human-approval");
    let app = test_app(&project);

    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "Needs human approval", "change_id": "human-approval"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["status"], "proposed");
    let id = ticket_id(&ticket);

    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["approved"], false, "{detail}");
    let stored = app.services.tickets.get(id).await.unwrap().unwrap();
    assert!(stored.approval.is_none());

    let (status, approved) = post(
        &app,
        &format!("/api/tickets/{id}/approve"),
        json!({"approved_by": "alice"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    let (status, detail) = get(&app, &format!("/api/tickets/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["approved"], true, "{detail}");
    let stored = app.services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(stored.approval.as_ref().unwrap().approved_by, "alice");
    let event = stored.events.last().expect("human approval event");
    assert_eq!(event.actor, Actor::human("alice"));
}

#[tokio::test]
async fn enabling_the_setting_sweeps_pending_and_resumes_blocked_proposals() {
    let (_dir, project) = project();
    write_proposal(&project, "sweep-pending");
    write_proposal(&project, "sweep-blocked");
    let app = test_app(&project);

    // Pending proposal ticket, created while the setting is off.
    let (status, pending) = post(
        &app,
        "/api/tickets",
        json!({"title": "Pending sweep", "change_id": "sweep-pending"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{pending}");
    let pending_id = ticket_id(&pending);
    let pending_stored = app.services.tickets.get(pending_id).await.unwrap().unwrap();
    assert!(pending_stored.approval.is_none());

    // Blocked proposal-approval ticket, prior status Proposed.
    let (status, blocked) = post(
        &app,
        "/api/tickets",
        json!({"title": "Blocked sweep", "change_id": "sweep-blocked"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{blocked}");
    let blocked_id = ticket_id(&blocked);
    let (status, escalated) = post(
        &app,
        &format!("/api/tickets/{blocked_id}/escalate"),
        json!({"case": "proposal_approval", "reason": "proposal awaits approval"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{escalated}");
    assert_eq!(escalated["status"], "blocked");
    let blocked_stored = app.services.tickets.get(blocked_id).await.unwrap().unwrap();
    assert_eq!(blocked_stored.status, Status::Blocked);
    assert_eq!(
        blocked_stored.blocked.as_ref().unwrap().case,
        EscalationCase::ProposalApproval
    );
    assert_eq!(
        blocked_stored.blocked.as_ref().unwrap().prior_status,
        Status::Proposed
    );

    // A ticket from another project must stay untouched by the sweep.
    let mut other = Ticket::for_openspec_change(
        "Other project ticket",
        "other-change",
        "proposal text from another project",
    );
    other.project = Some("/projects/other".to_string());
    app.services.tickets.save(&mut other).await.unwrap();

    app.triggers.clear();
    let (status, updated) = post(
        &app,
        "/api/settings",
        json!({"auto_approve_proposals": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");

    let pending_stored = app.services.tickets.get(pending_id).await.unwrap().unwrap();
    assert_eq!(pending_stored.status, Status::Proposed);
    assert_automatic_approval(&pending_stored);

    let blocked_stored = app.services.tickets.get(blocked_id).await.unwrap().unwrap();
    assert_eq!(blocked_stored.status, Status::Proposed);
    assert!(blocked_stored.blocked.is_none());
    assert_automatic_approval(&blocked_stored);
    let events: Vec<&EventKind> = blocked_stored.events.iter().map(|e| &e.kind).collect();
    assert!(events.iter().any(|kind| matches!(
        kind,
        EventKind::EscalationResolved {
            case: EscalationCase::ProposalApproval,
            resumed_to: Status::Proposed,
        }
    )));

    // Resuming republishes the prior status's work trigger.
    let triggers = app.triggers.triggers();
    assert!(
        triggers.iter().any(|trigger| {
            trigger.ticket_id == blocked_id
                && trigger.status == Status::Proposed
                && trigger.role == Some(ActorRole::Gatekeeper)
        }),
        "expected a resumed-work trigger for the blocked ticket, got {triggers:?}"
    );

    let other_stored = app.services.tickets.get(other.id).await.unwrap().unwrap();
    assert!(
        other_stored.approval.is_none(),
        "the sweep must skip tickets outside the active project"
    );
}

#[tokio::test]
async fn attach_drafted_proposal_records_automatic_approval_when_enabled() {
    let (_dir, project) = project();
    let app = test_app(&project);

    let (status, updated) = post(
        &app,
        "/api/settings",
        json!({"auto_approve_proposals": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");

    // The change has no proposal on disk yet, so the ticket starts in idea.
    let (status, ticket) = post(
        &app,
        "/api/tickets",
        json!({"title": "Planner draft", "change_id": "draft-later"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ticket}");
    assert_eq!(ticket["status"], "idea");
    let id = ticket_id(&ticket);

    // The planner drafts the proposal into the change directory.
    write_proposal(&project, "draft-later");
    assert!(
        app.services.attach_drafted_proposal(id).await.unwrap(),
        "the drafted proposal attaches"
    );

    let stored = app.services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(stored.status, Status::UxResearcher);
    assert_automatic_approval(&stored);
}

#[tokio::test]
async fn reconcile_safety_net_approves_and_resumes_when_enabled() {
    let (_dir, project) = project();
    let app = test_app(&project);

    let (status, updated) = post(
        &app,
        "/api/settings",
        json!({"auto_approve_proposals": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");

    // Simulate tickets that acquired proposals while the setting was on and
    // were saved without going through the create/attach paths.
    let mut pending =
        Ticket::for_openspec_change("Safety net pending", "safety-pending", "proposal text");
    pending.project = Some(project.to_string_lossy().into_owned());
    let pending_id = pending.id;
    app.services.tickets.save(&mut pending).await.unwrap();

    let mut blocked =
        Ticket::for_openspec_change("Safety net blocked", "safety-blocked", "proposal text");
    blocked.project = Some(project.to_string_lossy().into_owned());
    let blocked_id = blocked.id;
    app.services.tickets.save(&mut blocked).await.unwrap();
    let (status, escalated) = post(
        &app,
        &format!("/api/tickets/{blocked_id}/escalate"),
        json!({"case": "proposal_approval", "reason": "proposal awaits approval"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{escalated}");
    assert_eq!(escalated["status"], "blocked");

    app.triggers.clear();
    reconcile_once(&app.services, Duration::from_secs(60))
        .await
        .unwrap();

    let pending_stored = app.services.tickets.get(pending_id).await.unwrap().unwrap();
    assert_eq!(pending_stored.status, Status::Proposed);
    assert_automatic_approval(&pending_stored);

    let blocked_stored = app.services.tickets.get(blocked_id).await.unwrap().unwrap();
    assert_eq!(blocked_stored.status, Status::Proposed);
    assert!(blocked_stored.blocked.is_none());
    assert_automatic_approval(&blocked_stored);
    let triggers = app.triggers.triggers();
    assert!(
        triggers.iter().any(|trigger| {
            trigger.ticket_id == blocked_id
                && trigger.status == Status::Proposed
                && trigger.role == Some(ActorRole::Gatekeeper)
        }),
        "expected reconcile's resumed ticket to republish its trigger, got {triggers:?}"
    );
}
