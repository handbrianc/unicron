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
    Actor, ActorRole, EscalationCase, EventKind, SessionHandle, Status, Ticket, TicketId,
    WorkTrigger,
};
use unicron_opencode_client::OpenCodeClient;
use unicron_server::bootstrap::{BootstrapError, BootstrapReport, ProjectBootstrapper};
use unicron_server::events::InMemoryFanout;
use unicron_server::real::reconcile_once;
use unicron_server::serve::build_router;
use unicron_server::state::{
    AppServices, FactoryStateRecords, ProjectHandle, SessionRegistry, TriggerSink,
};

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
        project: ProjectHandle::new(Some(project.to_path_buf())),
        boot_binding: Some(project.to_path_buf()),
        binding_lock: Default::default(),
        projects_root: None,
        triggers: Some(triggers.clone()),
        project_bootstrapper: Arc::new(TestBootstrap),
        bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        prd_proof_verifier: Some(Arc::new(unicron_server::prd::StructuralPrdProofVerifier)),
        best_practices_library: None,
        active_ticket_limit: 3,
        terminal_env_override: None,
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

/// A factory-state double that can hold ticket creation's auto-approval
/// setting read open until the test releases it, so the binding lock's
/// serialization with the settings setter can be observed deterministically.
struct BlockingFactoryState {
    inner: InMemoryFactoryStateStore,
    read_started: Arc<tokio::sync::Semaphore>,
    release_read: Arc<tokio::sync::Semaphore>,
}

impl FactoryStateRecords for BlockingFactoryState {
    fn get_active(&self) -> BoxFuture<'_, Result<Option<String>, unicron_core::StorageError>> {
        Box::pin(unicron_core::ports::FactoryStateStore::get_active(
            &self.inner,
        ))
    }

    fn set_active<'a>(
        &'a self,
        path: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), unicron_core::StorageError>> {
        Box::pin(unicron_core::ports::FactoryStateStore::set_active(
            &self.inner,
            path,
        ))
    }

    fn get_auto_approve_proposals(
        &self,
    ) -> BoxFuture<'_, Result<bool, unicron_core::StorageError>> {
        Box::pin(async move {
            self.read_started.add_permits(1);
            let _permit = self
                .release_read
                .acquire()
                .await
                .expect("release semaphore stays open");
            unicron_core::ports::FactoryStateStore::get_auto_approve_proposals(&self.inner).await
        })
    }

    fn set_auto_approve_proposals(
        &self,
        enabled: bool,
    ) -> BoxFuture<'_, Result<(), unicron_core::StorageError>> {
        Box::pin(
            unicron_core::ports::FactoryStateStore::set_auto_approve_proposals(
                &self.inner,
                enabled,
            ),
        )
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
    assert_eq!(
        settings,
        json!({
            "auto_approve_proposals": false,
            "terminal_enabled": true,
            "terminal_opt_out": false,
            "terminal_env_override": null
        })
    );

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

    // Blocked proposal-approval ticket, prior status Proposed. It is created
    // first so it is earliest in the project's strict work order and its
    // resumed trigger is published after the sweep.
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

    // Pending proposal ticket, created while the setting is off. It is later
    // in work order so its transition does not publish a trigger.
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
    pending.work_order = Some(1);
    let pending_id = pending.id;
    app.services.tickets.save(&mut pending).await.unwrap();

    let mut blocked =
        Ticket::for_openspec_change("Safety net blocked", "safety-blocked", "proposal text");
    blocked.project = Some(project.to_string_lossy().into_owned());
    blocked.work_order = Some(2);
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

    // The blocked proposal-approval ticket resumes alongside the active
    // pending ticket because the active-ticket window has spare capacity;
    // it does not wait for the active window to become empty.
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

#[tokio::test]
async fn reconcile_approves_blocked_proposal_but_defers_resume_when_window_is_full() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let (status, updated) = post(
        &app,
        "/api/settings",
        json!({"auto_approve_proposals": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");

    // Fill the active window to the limit with unfinished, non-blocked work.
    let mut active_ids = Vec::new();
    for rank in 1..=3 {
        let mut active = Ticket::for_openspec_change(
            format!("Active {rank}"),
            format!("active-{rank}"),
            "proposal text",
        );
        active.project = Some(project.to_string_lossy().into_owned());
        active.work_order = Some(rank);
        active_ids.push(active.id);
        app.services.tickets.save(&mut active).await.unwrap();
    }

    let mut blocked =
        Ticket::for_openspec_change("Blocked full window", "blocked-full", "proposal text");
    blocked.project = Some(project.to_string_lossy().into_owned());
    blocked.work_order = Some(4);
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

    // The approval is recorded immediately, but resuming work is deferred
    // while the active window is full so the active limit is not exceeded.
    let mut blocked_stored = app.services.tickets.get(blocked_id).await.unwrap().unwrap();
    assert_eq!(blocked_stored.status, Status::Blocked);
    assert_automatic_approval(&blocked_stored);
    let triggers = app.triggers.triggers();
    assert!(
        !triggers
            .iter()
            .any(|trigger| trigger.ticket_id == blocked_id),
        "a blocked ticket at full capacity must not publish resumed work: {triggers:?}"
    );

    // Freeing a slot lets the next reconcile resume it.
    let active_id = active_ids[0];
    let mut finished = app.services.tickets.get(active_id).await.unwrap().unwrap();
    finished.status = Status::Done;
    app.services.tickets.save(&mut finished).await.unwrap();
    app.triggers.clear();
    reconcile_once(&app.services, Duration::from_secs(60))
        .await
        .unwrap();

    blocked_stored = app.services.tickets.get(blocked_id).await.unwrap().unwrap();
    assert_eq!(blocked_stored.status, Status::Proposed);
    assert!(blocked_stored.blocked.is_none());
    let triggers = app.triggers.triggers();
    assert!(
        triggers.iter().any(|trigger| {
            trigger.ticket_id == blocked_id
                && trigger.status == Status::Proposed
                && trigger.role == Some(ActorRole::Gatekeeper)
        }),
        "expected resumed ticket to publish its trigger once capacity frees, got {triggers:?}"
    );
}

#[tokio::test]
async fn reconcile_defers_auto_approval_while_the_governing_step_is_in_flight() {
    let (_dir, project) = project();
    let app = test_app(&project);
    let (status, updated) = post(
        &app,
        "/api/settings",
        json!({"auto_approve_proposals": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");

    let mut pending =
        Ticket::for_openspec_change("In-flight pending", "inflight-pending", "proposal text");
    pending.project = Some(project.to_string_lossy().into_owned());
    let old_updated = chrono::Utc::now() - chrono::Duration::minutes(10);
    pending.updated_at = old_updated;
    let pending_id = pending.id;
    app.services.tickets.save(&mut pending).await.unwrap();
    app.services
        .session_store
        .record_opened(&SessionHandle {
            session_id: "gatekeeper-in-flight".to_string(),
            ticket_id: pending_id,
            role: ActorRole::Gatekeeper,
            model: None,
            opened_at: chrono::Utc::now() - chrono::Duration::minutes(5),
        })
        .await
        .unwrap();

    app.triggers.clear();
    reconcile_once(&app.services, Duration::ZERO).await.unwrap();
    let stored = app.services.tickets.get(pending_id).await.unwrap().unwrap();
    assert!(
        stored.approval.is_none(),
        "auto-approval must wait for the in-flight step"
    );
    assert_eq!(
        stored.updated_at, old_updated,
        "deferred approval must not advance updated_at"
    );
    assert!(
        app.triggers.triggers().is_empty(),
        "no duplicate trigger while the step session is in flight"
    );

    // A later pass still waits on the same unchanged last save.
    reconcile_once(&app.services, Duration::ZERO).await.unwrap();
    assert!(app.triggers.triggers().is_empty());

    // The runner's end-of-step save advances updated_at past the session; the
    // next reconcile passes approve, then re-derive the work trigger once the
    // approval timestamp is older than the pass clock.
    let mut finished = stored;
    finished.updated_at = chrono::Utc::now();
    app.services.tickets.save(&mut finished).await.unwrap();
    reconcile_once(&app.services, Duration::ZERO).await.unwrap();
    let stored = app.services.tickets.get(pending_id).await.unwrap().unwrap();
    assert_automatic_approval(&stored);
    reconcile_once(&app.services, Duration::ZERO).await.unwrap();
    assert!(
        app.triggers
            .triggers()
            .iter()
            .any(|trigger| trigger.ticket_id == pending_id),
        "expected the approved ticket's work trigger, got {:?}",
        app.triggers.triggers()
    );
}

#[tokio::test]
async fn toggle_on_sweep_defers_auto_approval_while_a_step_is_in_flight() {
    let (_dir, project) = project();
    let app = test_app(&project);

    let mut pending =
        Ticket::for_openspec_change("In-flight sweep", "inflight-sweep", "proposal text");
    pending.project = Some(project.to_string_lossy().into_owned());
    let old_updated = chrono::Utc::now() - chrono::Duration::minutes(10);
    pending.updated_at = old_updated;
    let pending_id = pending.id;
    app.services.tickets.save(&mut pending).await.unwrap();
    app.services
        .session_store
        .record_opened(&SessionHandle {
            session_id: "sweep-gatekeeper-in-flight".to_string(),
            ticket_id: pending_id,
            role: ActorRole::Gatekeeper,
            model: None,
            opened_at: chrono::Utc::now() - chrono::Duration::minutes(5),
        })
        .await
        .unwrap();

    app.triggers.clear();
    let (status, updated) = post(
        &app,
        "/api/settings",
        json!({"auto_approve_proposals": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    let stored = app.services.tickets.get(pending_id).await.unwrap().unwrap();
    assert!(
        stored.approval.is_none(),
        "the toggle-on sweep must defer approval for an in-flight step"
    );
    assert_eq!(
        stored.updated_at, old_updated,
        "the sweep must not advance updated_at for a deferred ticket"
    );

    // A subsequent reconcile pass must not mistake the still-running session
    // for a finished step and queue duplicate work.
    reconcile_once(&app.services, Duration::ZERO).await.unwrap();
    assert!(
        app.triggers.triggers().is_empty(),
        "no duplicate trigger for the deferred in-flight ticket"
    );
    let stored = app.services.tickets.get(pending_id).await.unwrap().unwrap();
    assert!(stored.approval.is_none());
}

#[tokio::test]
async fn ticket_creation_serializes_the_auto_approval_read_with_disable() {
    let (_dir, project) = project();
    write_proposal(&project, "race-created");
    let app = test_app(&project);

    let read_started = Arc::new(tokio::sync::Semaphore::new(0));
    let release_read = Arc::new(tokio::sync::Semaphore::new(0));
    let inner = InMemoryFactoryStateStore::new();
    unicron_core::ports::FactoryStateStore::set_auto_approve_proposals(&inner, true)
        .await
        .unwrap();
    let mut services = app.services.clone();
    services.factory_state = Arc::new(BlockingFactoryState {
        inner,
        read_started: read_started.clone(),
        release_read: release_read.clone(),
    });

    let create_services = services.clone();
    let create = tokio::spawn(async move {
        create_services
            .create_ticket(
                "Race created",
                Some("race-created"),
                None,
                Vec::new(),
                Vec::new(),
            )
            .await
    });
    read_started.acquire().await.unwrap().forget();

    let disable_services = services.clone();
    let mut disable =
        tokio::spawn(async move { disable_services.set_auto_approve_proposals(false).await });
    let blocked = tokio::time::timeout(Duration::from_millis(100), &mut disable).await;
    let disable_completed_while_reading = blocked.is_ok();
    release_read.add_permits(1);
    let summary = create.await.unwrap().unwrap();
    let disable_result = if disable_completed_while_reading {
        blocked.unwrap().unwrap().unwrap()
    } else {
        disable.await.unwrap().unwrap()
    };
    assert!(
        !disable_completed_while_reading,
        "the settings setter completed while ticket creation held the auto-approval read"
    );
    assert!(!disable_result.auto_approve_proposals);
    let id: TicketId = summary.id.parse().expect("ticket id");
    let stored = services.tickets.get(id).await.unwrap().unwrap();
    assert_automatic_approval(&stored);
}
