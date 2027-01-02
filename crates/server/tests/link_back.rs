//! Integration tests for the drafted-proposal link-back (design D3):
//! `AppServices::attach_drafted_proposal` (task 5.1) and the reconcile hook
//! that runs it (task 5.2) — over the in-memory harness and a real
//! [`RoleRunner`] on an in-memory work queue, no NATS or Postgres.
//!
//! The runner has no filesystem access by design, so the tests stand in for
//! the agent: they write `proposal.md` into the temp project's change
//! directory the way the planner would, then drive the attach / reconcile.

#![cfg(feature = "ssr")]

use std::path::Path;
use std::sync::{Arc, Mutex};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use unicron_config::{Config, DefaultsConfig, ProjectConfig, RolesConfig};
use unicron_core::memory::{
    InMemoryEscalationStore, InMemoryFactoryStateStore, InMemorySessionGateway,
    InMemorySessionStore, InMemoryTicketRepository, InMemoryTranscriptStore, InMemoryWorkQueue,
};
use unicron_core::{
    ActionOutcome, Actor, ActorRole, GateKind, QueueError, SessionHandle, Status, StorageError,
    Ticket, TicketId, TicketRepository, TranscriptEntry, WorkQueue, WorkTrigger,
};
use unicron_opencode_client::OpenCodeClient;
use unicron_orchestrator::{
    CollectorFanout, RoleModels, RoleRunner, RunnerOptions, StubSessionGateway,
};
use unicron_server::bootstrap::{BootstrapError, BootstrapReport, ProjectBootstrapper};
use unicron_server::events::InMemoryFanout;
use unicron_server::real::reconcile_once;
use unicron_server::state::{AppServices, ProjectHandle, SessionRegistry, TriggerSink};

struct ReadyBootstrapper;

impl ProjectBootstrapper for ReadyBootstrapper {
    fn ensure<'a>(
        &'a self,
        _project: &'a Path,
    ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
        Box::pin(async { Ok(BootstrapReport::default()) })
    }
}

struct FailingBootstrapper;

impl ProjectBootstrapper for FailingBootstrapper {
    fn ensure<'a>(
        &'a self,
        _project: &'a Path,
    ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
        Box::pin(async {
            Err(BootstrapError::new(
                unicron_server::bootstrap::BootstrapStep::GitInit,
                "git init failed",
            ))
        })
    }
}

/// The proposal the "planner" drafts (the gate only checks presence).
const DRAFTED_PROPOSAL: &str = "# Proposal\n\nINVEST: add cookie-based login as one deliverable\n";

// --- shared in-memory ports -------------------------------------------------

/// `RoleRunner` takes its queue by value (`Q: WorkQueue`) and core ships no
/// `Arc` blanket, so this thin delegating wrapper lets the runner, the
/// board's trigger sink, and the test's assertions drive ONE
/// [`InMemoryWorkQueue`] — the sharing the NATS wiring gets for free.
#[derive(Clone)]
struct SharedQueue(Arc<InMemoryWorkQueue>);

impl WorkQueue for SharedQueue {
    async fn publish(&self, trigger: WorkTrigger) -> Result<(), QueueError> {
        self.0.publish(trigger).await
    }

    async fn receive(&self) -> Result<Option<WorkTrigger>, QueueError> {
        self.0.receive().await
    }
}

/// The board's trigger sink for the full-loop test: forwards every trigger
/// into the runner's queue — what `NatsTriggerSink` does over JetStream in
/// the real stack. The sink port is sync while the queue's `publish` is
/// async; the in-memory publish never yields, so one synchronous poll
/// completes it (guarded loudly below, should that ever stop holding).
struct QueueBridge(Arc<InMemoryWorkQueue>);

impl TriggerSink for QueueBridge {
    fn publish_trigger(&self, trigger: WorkTrigger) {
        self.0
            .publish(trigger)
            .now_or_never()
            .expect("the in-memory queue's publish completes in one poll")
            .expect("the in-memory queue accepts every trigger");
    }
}

/// A trigger-sink collector (the in-memory harness has no lane): records
/// every published trigger so a test can assert what a status change
/// delegated to.
#[derive(Default)]
struct RecordingSink(Mutex<Vec<WorkTrigger>>);

impl RecordingSink {
    fn triggers(&self) -> Vec<WorkTrigger> {
        self.0.lock().expect("sink lock").clone()
    }
}

impl TriggerSink for RecordingSink {
    fn publish_trigger(&self, trigger: WorkTrigger) {
        self.0.lock().expect("sink lock").push(trigger);
    }
}

/// Same seam as the queue: `RoleRunner` takes its repository by value
/// (`R: TicketRepository`), so a delegating wrapper shares ONE
/// [`InMemoryTicketRepository`] between the runner and the board's ports
/// (the server's own port mirrors delegate the same way).
#[derive(Clone)]
struct SharedRepo(Arc<InMemoryTicketRepository>);

impl TicketRepository for SharedRepo {
    async fn save(&self, ticket: &mut Ticket) -> Result<(), StorageError> {
        self.0.save(ticket).await
    }

    async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
        self.0.get(id).await
    }

    async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
        self.0.list().await
    }
}

// --- harness ----------------------------------------------------------------

/// The in-memory `AppServices` (the `in_memory` harness's ports) with the
/// project rooted at `project` and a caller-chosen trigger sink.
fn services_with(
    project: &Path,
    repo: SharedRepo,
    triggers: Option<Arc<dyn TriggerSink>>,
) -> AppServices {
    AppServices {
        tickets: Arc::new(repo),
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
        triggers,
        project_bootstrapper: Arc::new(ReadyBootstrapper),
        bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        prd_proof_verifier: Some(Arc::new(unicron_server::prd::StructuralPrdProofVerifier)),
        best_practices_library: None,
        active_ticket_limit: 3,
        terminal_env_override: Some(false),
        terminal_allowed_hosts: Vec::new(),
        host_tools: Arc::new(unicron_server::hosttools::DirectHostToolBackend::new()),
    }
}

/// A minimal orchestrator config: the default model so every role resolves
/// (the runner refuses a step whose role has no model).
fn runner_models() -> RoleModels {
    let config = Config {
        project: ProjectConfig::default(),
        defaults: DefaultsConfig {
            model: Some("test-provider/test-model".to_string()),
            selection_model: None,
        },
        roles: RolesConfig::default(),
        ..Config::default()
    };
    RoleModels::from_config(&config).expect("models resolve")
}

/// Write a runnable unit+integration verification plan into a change
/// directory (the Definition of Ready's verification-plan artifact).
fn write_verification_plan(change_dir: &Path) {
    std::fs::write(
        change_dir.join("environment-preflight.json"),
        r#"{
            "schema": "1",
            "environment": "execution environment probed: cargo and test harness available",
            "tools": [{
                "name": "cargo",
                "available": true,
                "path": "/usr/bin/cargo",
                "version": "cargo 1.97.0",
                "probe_command": "cargo --version",
                "exit_code": 0,
                "probe_output": "cargo 1.97.0"
            }],
            "missing_required": []
        }"#,
    )
    .expect("environment preflight");
    std::fs::write(
        change_dir.join("verification-plan.json"),
        r#"{
            "browser_facing": false,
            "unit": {
                "command": "cargo test --lib",
                "runnable": true,
                "evidence": "cargo test --lib dry-run succeeded in the execution environment (environment-preflight.json)",
                "test_paths": ["tests/unit.rs"]
            },
            "integration": {
                "command": "cargo test --test integration",
                "runnable": true,
                "evidence": "integration harness runs in the execution environment (environment-preflight.json)",
                "test_paths": ["tests/integration.rs"]
            },
            "environment": "execution environment probed: cargo and test harness available"
        }"#,
    )
    .expect("verification plan");
}

/// The stub planner transcript: the step completed (the verdict line the
/// runner parses at the end of the last assistant message).
fn planner_transcript() -> Vec<TranscriptEntry> {
    vec![TranscriptEntry {
        speaker: "assistant".to_string(),
        content: "Drafted the proposal.\n\nunicron-verdict: ok".to_string(),
        at: unicron_core::time::now(),
        model: None,
        previous_model: None,
        tools: Vec::new(),
    }]
}

// --- 5.1: AppServices::attach_drafted_proposal ------------------------------

/// The link-back happy path: a raw idea whose change was reserved at
/// creation (no proposal.md yet) picks up the planner's draft from disk,
/// advances to its lifecycle successor `ux_researcher`, and publishes the
/// `ux_researcher` trigger.
#[tokio::test]
async fn attach_drafted_proposal_links_the_draft_and_advances_to_ux_researcher() {
    let dir = tempfile::tempdir().expect("tempdir");
    let change_dir = dir.path().join("openspec/changes/draft-me");
    std::fs::create_dir_all(&change_dir).expect("change dir");

    let sink = Arc::new(RecordingSink::default());
    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        Some(sink.clone()),
    );

    // Creation: the change id is reserved without a proposal — the ticket
    // starts in idea with the missing-proposal link.
    let summary = services
        .create_ticket("draft me", Some("draft-me"), None, Vec::new(), Vec::new())
        .await
        .expect("create");
    assert_eq!(summary.status, "idea");
    assert_eq!(summary.change_id.as_deref(), Some("draft-me"));
    assert!(!summary.has_proposal);
    let id: TicketId = summary.id.parse().expect("uuid id");
    let stored = services
        .tickets
        .get(id)
        .await
        .expect("get")
        .expect("stored");
    let link = stored.openspec.as_ref().expect("change linked at creation");
    assert_eq!(link.change_id, "draft-me");
    assert!(link.proposal.is_none());

    // The planner drafts the proposal (and supplemental docs) into the
    // change directory — the file write nothing links back on its own.
    std::fs::write(change_dir.join("proposal.md"), DRAFTED_PROPOSAL).expect("draft");
    std::fs::write(change_dir.join("design.md"), "## Design\n\nthe design\n").expect("design");
    std::fs::write(change_dir.join("notes.md"), "notes\n").expect("notes");

    assert!(
        services.attach_drafted_proposal(id).await.expect("attach"),
        "the draft on disk must attach"
    );

    let stored = services
        .tickets
        .get(id)
        .await
        .expect("get")
        .expect("stored");
    assert_eq!(stored.status, Status::UxResearcher);
    let link = stored.openspec.expect("link");
    assert_eq!(link.proposal.as_deref(), Some(DRAFTED_PROPOSAL));
    assert_eq!(
        link.supplemental_docs,
        vec!["design.md".to_string(), "notes.md".to_string()]
    );
    // The drafted change provides the DoR inputs: the design doc seeds the
    // current-state documentation.
    assert_eq!(
        stored.current_state_doc.as_deref(),
        Some("## Design\n\nthe design\n")
    );
    // The status change delegated to the next lifecycle status's agent.
    assert!(
        sink.triggers()
            .iter()
            .any(|trigger| trigger.ticket_id == id && trigger.status == Status::UxResearcher),
        "{:?}",
        sink.triggers()
    );
}

/// Nothing to do: no draft on disk, no linked change, or the proposal text
/// already present — the ticket keeps its status and publishes nothing new.
#[tokio::test]
async fn attach_drafted_proposal_reports_nothing_to_do_without_a_draft() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("openspec/changes/no-draft")).expect("change dir");
    // A prepared change (proposal on disk) — its ticket starts proposed.
    let prepared = dir.path().join("openspec/changes/already-there");
    std::fs::create_dir_all(&prepared).expect("change dir");
    std::fs::write(prepared.join("proposal.md"), "# Proposal\n\nready-made\n").expect("proposal");

    let sink = Arc::new(RecordingSink::default());
    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        Some(sink.clone()),
    );

    let no_draft = services
        .create_ticket("no draft", Some("no-draft"), None, Vec::new(), Vec::new())
        .await
        .expect("create");
    let raw_idea = services
        .create_ticket("raw idea", None, None, Vec::new(), Vec::new())
        .await
        .expect("create");
    let proposed = services
        .create_ticket(
            "already there",
            Some("already-there"),
            None,
            Vec::new(),
            Vec::new(),
        )
        .await
        .expect("create");
    let no_draft_id: TicketId = no_draft.id.parse().expect("uuid");
    let raw_id: TicketId = raw_idea.id.parse().expect("uuid");
    let proposed_id: TicketId = proposed.id.parse().expect("uuid");
    assert_eq!(proposed.status, "proposed");

    let triggers_before = sink.triggers().len();

    // The linked idea ticket without a draft on disk.
    assert!(
        !services
            .attach_drafted_proposal(no_draft_id)
            .await
            .expect("attach"),
        "no proposal.md on disk: nothing to do"
    );
    // The raw idea's reserved change (`raw-idea`, derived from the title at
    // creation) has no draft on disk either — the link-back finds nothing.
    assert!(
        !services
            .attach_drafted_proposal(raw_id)
            .await
            .expect("attach"),
        "no draft on disk: nothing to do"
    );
    // The proposed ticket already carries the proposal text (and is not in
    // idea).
    assert!(
        !services
            .attach_drafted_proposal(proposed_id)
            .await
            .expect("attach"),
        "proposal already present: nothing to do"
    );
    // An unknown ticket is an error, not "nothing to do".
    assert!(
        services
            .attach_drafted_proposal(TicketId::now_v7())
            .await
            .is_err()
    );

    // No status change anywhere: no new trigger was published.
    assert_eq!(
        sink.triggers().len(),
        triggers_before,
        "no delegation without a draft: {:?}",
        sink.triggers()
    );
    let stored = services
        .tickets
        .get(no_draft_id)
        .await
        .expect("get")
        .expect("stored");
    assert_eq!(stored.status, Status::Idea);
    assert!(stored.openspec.as_ref().expect("link").proposal.is_none());
}

// --- 5.2: the reconcile hook ------------------------------------------------

/// The full loop without NATS/Postgres: creation publishes the planner
/// triggers through the sink bridge, the runner's steps complete and record
/// the proposal-gate refusals, the agent's draft lands on disk, and one
/// reconcile tick attaches it and delegates to `ux_researcher` — while the
/// no-draft control stays in idea with no planner re-trigger.
#[tokio::test]
async fn reconcile_attaches_the_drafted_proposal_and_delegates_to_ux_researcher() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("openspec/changes/draft-me")).expect("change dir");
    std::fs::create_dir_all(dir.path().join("openspec/changes/no-draft")).expect("change dir");

    let repo = SharedRepo(Arc::new(InMemoryTicketRepository::new()));
    let queue = Arc::new(InMemoryWorkQueue::new());
    let mut services = services_with(
        dir.path(),
        repo.clone(),
        Some(Arc::new(QueueBridge(queue.clone()))),
    );
    // Single active-window slot keeps the later control ticket waiting while
    // the drafted ticket is worked, the old single-lane ordering scenario.
    services.active_ticket_limit = 1;

    let gateway = StubSessionGateway::new();
    gateway.set_transcript(planner_transcript());
    let runner = RoleRunner::new(
        SharedQueue(queue.clone()),
        repo.clone(),
        gateway,
        CollectorFanout::new(),
        runner_models(),
        RunnerOptions::default(),
    );

    // Two linked idea tickets; strict work order publishes a planner trigger
    // only for the earliest ticket. The later control waits untouched.
    let drafted = services
        .create_ticket("draft me", Some("draft-me"), None, Vec::new(), Vec::new())
        .await
        .expect("create");
    let control = services
        .create_ticket("control", Some("no-draft"), None, Vec::new(), Vec::new())
        .await
        .expect("create");
    let drafted_id: TicketId = drafted.id.parse().expect("uuid");
    let control_id: TicketId = control.id.parse().expect("uuid");
    assert_eq!(
        queue.len(),
        1,
        "only the earliest created ticket is triggered"
    );

    // The planner runs for the earliest ticket: the step completes, the
    // advance attempt hits the proposal gate (no proposal yet) and records
    // the refusal — the ticket stays idea.
    assert!(runner.run_once().await.expect("run"));
    assert!(queue.is_empty(), "the planner trigger was consumed");
    let stored = services
        .tickets
        .get(drafted_id)
        .await
        .expect("get")
        .expect("stored");
    assert_eq!(
        stored.status,
        Status::Idea,
        "the recorded refusal kept the ticket in idea"
    );
    let refusal = stored
        .latest_gate_result(GateKind::Proposal)
        .expect("the advance attempt evaluated the proposal gate");
    assert!(!refusal.approved);
    let control_stored = services
        .tickets
        .get(control_id)
        .await
        .expect("get")
        .expect("stored");
    assert_eq!(control_stored.status, Status::Idea);
    assert!(
        control_stored
            .latest_gate_result(GateKind::Proposal)
            .is_none(),
        "a later ticket receives no planner step while an earlier ticket is unfinished"
    );

    // The agent "writes" the draft for the drafted ticket's change — the
    // file lands on disk unnoticed by the runner.
    std::fs::write(
        dir.path().join("openspec/changes/draft-me/proposal.md"),
        DRAFTED_PROPOSAL,
    )
    .expect("draft");
    std::fs::write(
        dir.path().join("openspec/changes/draft-me/tasks.md"),
        "- [ ] Implement\n",
    )
    .expect("tasks");
    std::fs::write(
        dir.path().join("openspec/changes/draft-me/design.md"),
        "Design\n",
    )
    .expect("design");
    write_verification_plan(&dir.path().join("openspec/changes/draft-me"));

    // One reconcile tick: the drafted ticket links back and advances; the
    // control keeps waiting for human input (design D6).
    reconcile_once(&services, std::time::Duration::from_secs(2))
        .await
        .expect("reconcile");

    let drafted = services
        .tickets
        .get(drafted_id)
        .await
        .expect("get")
        .expect("stored");
    assert_eq!(drafted.status, Status::UxResearcher);
    assert_eq!(
        drafted.openspec.as_ref().expect("link").proposal.as_deref(),
        Some(DRAFTED_PROPOSAL)
    );
    assert!(drafted.atomicity.as_ref().expect("atomicity").atomic);
    assert!(
        drafted
            .atomicity
            .as_ref()
            .unwrap()
            .rationale
            .contains("tasks.md")
    );
    let plan = drafted
        .verification_plan
        .as_ref()
        .expect("the change's verification plan attached");
    assert_eq!(
        plan.unit.as_ref().map(|unit| unit.command.as_str()),
        Some("cargo test --lib")
    );
    assert!(plan.unit.as_ref().is_some_and(|unit| unit.runnable));
    let control = services
        .tickets
        .get(control_id)
        .await
        .expect("get")
        .expect("stored");
    assert_eq!(control.status, Status::Idea, "no draft: the control waits");

    // The queue holds exactly the ux_researcher trigger — no planner
    // re-trigger for the control (its refusal keeps it skipped).
    let trigger = queue
        .receive()
        .await
        .expect("queue receive")
        .expect("the ux_researcher trigger was published");
    assert_eq!(trigger.ticket_id, drafted_id);
    assert_eq!(trigger.status, Status::UxResearcher);
    assert_eq!(trigger.role, Some(ActorRole::UxResearcher));
    assert!(queue.is_empty(), "no planner re-trigger for the control");

    for status in [Status::ProductDesigner, Status::Proposed, Status::Ready] {
        services
            .advance(drafted_id, status)
            .await
            .expect("lifecycle advances to ready");
    }
    assert!(
        services
            .advance(drafted_id, Status::Implementing)
            .await
            .is_err()
    );
    services
        .approve(drafted_id, "reviewer")
        .await
        .expect("approve");
    services
        .advance(drafted_id, Status::Implementing)
        .await
        .expect("approved draft meets Definition of Ready");
}

#[tokio::test]
async fn reconcile_waits_for_current_planner_completion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let change = dir.path().join("openspec/changes/draft");
    std::fs::create_dir_all(&change).expect("change dir");
    let sink = Arc::new(RecordingSink::default());
    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        Some(sink.clone()),
    );
    let summary = services
        .create_ticket("draft", Some("draft"), None, vec![], vec![])
        .await
        .expect("create");
    let id: TicketId = summary.id.parse().expect("id");
    services
        .advance(id, Status::UxResearcher)
        .await
        .expect_err("no proposal");
    std::fs::write(change.join("proposal.md"), DRAFTED_PROPOSAL).expect("draft");

    reconcile_once(&services, std::time::Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(
        services.tickets.get(id).await.unwrap().unwrap().status,
        Status::Idea
    );
    assert_eq!(sink.triggers().len(), 1);

    let mut ticket = services.tickets.get(id).await.unwrap().unwrap();
    ticket.record_agent_action(
        Actor::agent(ActorRole::Planner, "old"),
        "draft proposal",
        ActionOutcome::Succeeded,
    );
    unicron_core::escalate(
        &mut ticket,
        unicron_core::Escalation::new(unicron_core::EscalationCase::InitialArchitecture, "waiting"),
        Actor::system(),
    )
    .unwrap();
    unicron_core::resume(&mut ticket, Actor::human("reviewer")).unwrap();
    ticket.record_agent_action(
        Actor::agent(ActorRole::Planner, "failed"),
        "draft proposal",
        ActionOutcome::Failed,
    );
    services.tickets.save(&mut ticket).await.unwrap();
    reconcile_once(&services, std::time::Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(
        services.tickets.get(id).await.unwrap().unwrap().status,
        Status::Idea
    );

    ticket.record_agent_action(
        Actor::agent(ActorRole::Planner, "completed"),
        "draft proposal",
        ActionOutcome::Succeeded,
    );
    ticket.record_agent_action(
        Actor::agent(ActorRole::Planner, "later-failure"),
        "draft proposal",
        ActionOutcome::Failed,
    );
    services.tickets.save(&mut ticket).await.unwrap();
    reconcile_once(&services, std::time::Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(
        services.tickets.get(id).await.unwrap().unwrap().status,
        Status::Idea
    );

    std::fs::write(change.join("tasks.md"), "- [ ] Task\n").unwrap();
    ticket.record_agent_action(
        Actor::agent(ActorRole::Planner, "current"),
        "draft proposal",
        ActionOutcome::Succeeded,
    );
    services.tickets.save(&mut ticket).await.unwrap();
    reconcile_once(&services, std::time::Duration::from_secs(2))
        .await
        .unwrap();
    let ticket = services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(ticket.status, Status::UxResearcher);
    assert!(ticket.atomicity.unwrap().rationale.contains("tasks.md"));
    assert_eq!(sink.triggers().len(), 2);
}

#[tokio::test]
async fn checklist_still_provides_task_breakdown_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let change = dir.path().join("openspec/changes/existing");
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(change.join("proposal.md"), DRAFTED_PROPOSAL).unwrap();
    std::fs::write(change.join("checklist.md"), "- [ ] Task\n").unwrap();
    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        None,
    );
    let summary = services
        .create_ticket("existing", Some("existing"), None, vec![], vec![])
        .await
        .unwrap();
    let ticket = services
        .tickets
        .get(summary.id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(ticket.atomicity.unwrap().rationale.contains("checklist.md"));
}

#[tokio::test]
async fn design_notes_md_seeds_current_state_and_advances_to_implementing() {
    let dir = tempfile::tempdir().unwrap();
    let change = dir.path().join("openspec/changes/notes-only");
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(change.join("proposal.md"), DRAFTED_PROPOSAL).unwrap();
    std::fs::write(change.join("tasks.md"), "- [ ] Task\n").unwrap();
    std::fs::write(
        change.join("design-notes.md"),
        "# Design notes\n\nCurrent state.\n",
    )
    .unwrap();
    write_verification_plan(&change);

    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        None,
    );
    let summary = services
        .create_ticket("notes only", Some("notes-only"), None, vec![], vec![])
        .await
        .unwrap();
    assert_eq!(summary.status, "proposed");
    let id: TicketId = summary.id.parse().unwrap();
    let ticket = services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(
        ticket.current_state_doc.as_deref(),
        Some("# Design notes\n\nCurrent state.\n"),
        "the server derivation falls back to design-notes.md"
    );
    assert!(ticket.atomicity.unwrap().rationale.contains("tasks.md"));

    services.advance(id, Status::Ready).await.expect("ready");
    assert!(
        services.advance(id, Status::Implementing).await.is_err(),
        "the proposal is not yet human-approved"
    );
    services.approve(id, "reviewer").await.expect("approve");
    services
        .advance(id, Status::Implementing)
        .await
        .expect("current-state documentation from design-notes.md meets Definition of Ready");
}

#[tokio::test]
async fn design_md_is_preferred_over_design_notes_when_both_exist() {
    let dir = tempfile::tempdir().unwrap();
    let change = dir.path().join("openspec/changes/both");
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(change.join("proposal.md"), DRAFTED_PROPOSAL).unwrap();
    std::fs::write(change.join("tasks.md"), "- [ ] Task\n").unwrap();
    std::fs::write(change.join("design.md"), "# Design\n\nPreferred.\n").unwrap();
    std::fs::write(
        change.join("design-notes.md"),
        "# Design notes\n\nFallback.\n",
    )
    .unwrap();

    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        None,
    );
    let summary = services
        .create_ticket("both", Some("both"), None, vec![], vec![])
        .await
        .unwrap();
    let id: TicketId = summary.id.parse().unwrap();
    let ticket = services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(
        ticket.current_state_doc.as_deref(),
        Some("# Design\n\nPreferred.\n"),
        "design.md wins when both current-state docs exist"
    );
}

#[tokio::test]
async fn malformed_verification_plan_is_not_attached_and_keeps_other_ready_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let change = dir.path().join("openspec/changes/bad-plan");
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(change.join("proposal.md"), DRAFTED_PROPOSAL).unwrap();
    std::fs::write(change.join("tasks.md"), "- [ ] Task\n").unwrap();
    std::fs::write(change.join("design.md"), "Design\n").unwrap();
    std::fs::write(change.join("verification-plan.json"), "{not json").unwrap();

    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        None,
    );
    let summary = services
        .create_ticket("bad plan", Some("bad-plan"), None, vec![], vec![])
        .await
        .unwrap();
    let ticket = services
        .tickets
        .get(summary.id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(ticket.verification_plan.is_none());
    assert!(ticket.atomicity.is_some());
    assert_eq!(ticket.current_state_doc.as_deref(), Some("Design\n"));
    services
        .advance(summary.id.parse().unwrap(), Status::Ready)
        .await
        .unwrap();
    services
        .approve(summary.id.parse().unwrap(), "reviewer")
        .await
        .unwrap();
    let refusal = services
        .advance(summary.id.parse().unwrap(), Status::Implementing)
        .await
        .expect_err("missing plan refuses ready");
    assert_eq!(refusal.code, "gate_refused");
    assert!(
        refusal
            .unmet_criteria
            .iter()
            .any(|criterion| criterion.contains("verification plan")),
        "{refusal:?}"
    );
}

/// A ready ticket whose Definition of Ready was refused recovers when the
/// change's verification plan is corrected on disk: reconcile refreshes the
/// ready inputs and re-derives the ready work trigger.
#[tokio::test]
async fn reconcile_refreshes_ready_inputs_and_triggers_when_plan_is_corrected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let change = dir.path().join("openspec/changes/stuck-ready");
    std::fs::create_dir_all(&change).expect("change dir");
    std::fs::write(change.join("proposal.md"), DRAFTED_PROPOSAL).expect("proposal");
    std::fs::write(change.join("tasks.md"), "- [ ] Task\n").expect("tasks");
    std::fs::write(change.join("design.md"), "# Design\n").expect("design");

    let sink = Arc::new(RecordingSink::default());
    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        Some(sink.clone()),
    );
    let summary = services
        .create_ticket("stuck ready", Some("stuck-ready"), None, vec![], vec![])
        .await
        .expect("create");
    let id: TicketId = summary.id.parse().expect("id");
    services.advance(id, Status::Ready).await.expect("ready");
    services.approve(id, "reviewer").await.expect("approve");
    let refusal = services
        .advance(id, Status::Implementing)
        .await
        .expect_err("missing plan refuses ready");
    assert_eq!(refusal.code, "gate_refused");
    let before = services.tickets.get(id).await.unwrap().unwrap();
    assert!(before.verification_plan.is_none());

    // The corrected plan uses the agent's camelCase aliases and nested
    // environment object, which the tolerant reader parses.
    std::fs::write(
        change.join("environment-preflight.json"),
        r#"{
            "schema": "1",
            "environment": "test-host probed: cargo available",
            "tools": [{
                "name": "cargo",
                "available": true,
                "path": "/usr/bin/cargo",
                "version": "cargo 1.97.0",
                "probe_command": "cargo --version",
                "exit_code": 0,
                "probe_output": "cargo 1.97.0"
            }],
            "missing_required": []
        }"#,
    )
    .expect("write corrected preflight");
    std::fs::write(
        change.join("verification-plan.json"),
        r#"{
            "browser_facing": false,
            "unit": {"command": "cargo test --lib", "runnable": true,
                     "capabilityEvidence": ["probe ok (environment-preflight.json)"], "testPaths": ["tests/unit.rs"]},
            "integration": {"command": "cargo test --test integration", "runnable": true,
                            "capabilityEvidence": "probe ok (environment-preflight.json)", "testPaths": ["tests/integration.rs"]},
            "environment": {"platform": "test-host", "probed": true}
        }"#,
    )
    .expect("write corrected plan");

    let triggers_before = sink.triggers().len();
    // First tick refreshes the ready inputs from disk (saving bumps
    // updated_at); the trigger lands on the following tick.
    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .expect("reconcile refresh");

    let after = services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(after.status, Status::Ready);
    let plan = after
        .verification_plan
        .as_ref()
        .expect("the corrected plan is attached");
    assert_eq!(
        plan.unit.as_ref().map(|suite| suite.command.as_str()),
        Some("cargo test --lib")
    );
    assert!(
        plan.environment.contains("test-host"),
        "{}",
        plan.environment
    );

    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .expect("reconcile trigger");
    let triggers = sink.triggers();
    assert_eq!(triggers.len(), triggers_before + 1, "{triggers:?}");
    let trigger = triggers.last().expect("new trigger");
    assert_eq!(trigger.ticket_id, id);
    assert_eq!(trigger.status, Status::Ready);
    assert_eq!(trigger.role, Some(ActorRole::Implementer));

    // Repeating reconcile with unchanged on-disk inputs does not churn the
    // ticket or republish a duplicate trigger.
    let version_before = services.tickets.get(id).await.unwrap().unwrap().version;
    reconcile_once(&services, std::time::Duration::from_secs(60))
        .await
        .expect("third reconcile");
    let stored = services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(
        stored.version, version_before,
        "unchanged inputs do not save"
    );
    assert_eq!(sink.triggers().len(), triggers.len());
}

#[tokio::test]
async fn preflight_read_failure_retains_diagnostic_and_not_found_clears_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let change = dir.path().join("openspec/changes/unreadable-preflight");
    std::fs::create_dir_all(&change).expect("change dir");
    std::fs::write(change.join("proposal.md"), DRAFTED_PROPOSAL).expect("proposal");
    std::fs::write(change.join("tasks.md"), "- [ ] Task\n").expect("tasks");
    std::fs::write(change.join("design.md"), "# Design\n").expect("design");
    write_verification_plan(&change);

    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        None,
    );
    let summary = services
        .create_ticket(
            "unreadable preflight",
            Some("unreadable-preflight"),
            None,
            vec![],
            vec![],
        )
        .await
        .expect("create");
    let id: TicketId = summary.id.parse().expect("id");
    let ticket = services.tickets.get(id).await.unwrap().unwrap();
    assert!(ticket.environment_preflight.is_some());
    assert!(ticket.environment_preflight_error.is_none());
    services.advance(id, Status::Ready).await.expect("ready");
    services.approve(id, "reviewer").await.expect("approve");

    // Present but invalid UTF-8: a non-NotFound read error must not be
    // mistaken for a missing artifact; DoR refuses with the read diagnostic.
    std::fs::write(
        change.join("environment-preflight.json"),
        [0xff, 0xfe, 0x00],
    )
    .unwrap();
    let refreshed = services
        .refresh_ready_inputs(id)
        .await
        .expect("refresh")
        .expect("clearing stale preflight with a diagnostic changes the ticket");
    assert!(refreshed.environment_preflight.is_none());
    let read_error = refreshed
        .environment_preflight_error
        .clone()
        .expect("invalid UTF-8 records a read diagnostic");
    assert!(
        read_error.contains("reading environment preflight")
            && read_error.contains("environment-preflight.json")
            && read_error.contains("UTF-8"),
        "unexpected read diagnostic: {read_error}"
    );
    let refusal = services
        .advance(id, Status::Implementing)
        .await
        .expect_err("DoR refuses without valid preflight");
    assert_eq!(refusal.code, "gate_refused");
    assert!(
        refusal.unmet_criteria.iter().any(|criterion| {
            criterion.contains("parse/validation error") && criterion.contains(&read_error)
        }),
        "refusal must retain the read diagnostic: {refusal:?}"
    );

    // A persisted parse error survives a subsequent non-NotFound read failure.
    std::fs::write(change.join("environment-preflight.json"), "{not json").unwrap();
    let parsed = services
        .refresh_ready_inputs(id)
        .await
        .expect("refresh")
        .expect("malformed preflight replaces the read diagnostic");
    let parse_error = parsed
        .environment_preflight_error
        .clone()
        .expect("malformed preflight records a parse error");
    assert!(parse_error.contains("malformed"), "{parse_error}");
    std::fs::write(change.join("environment-preflight.json"), [0xff, 0xfe]).unwrap();
    assert!(
        services.refresh_ready_inputs(id).await.unwrap().is_none(),
        "unchanged preserved parse error does not churn the ticket"
    );
    let stored = services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(
        stored.environment_preflight_error.as_deref(),
        Some(parse_error.as_str()),
        "non-NotFound read failure preserves the previously persisted parse error"
    );

    // Only NotFound (missing artifact) clears the recorded diagnostic.
    std::fs::remove_file(change.join("environment-preflight.json")).unwrap();
    let cleared = services
        .refresh_ready_inputs(id)
        .await
        .expect("refresh")
        .expect("removing the preflight clears its diagnostic");
    assert!(cleared.environment_preflight.is_none());
    assert!(cleared.environment_preflight_error.is_none());
}

/// While a Gatekeeper step for a refused Ready gate is in flight, reconcile
/// must not refresh the ticket's on-disk ready inputs: saving the refresh
/// advances `updated_at` past the session's `opened_at` and resets the
/// reconcile throttle, which would publish duplicate remediation triggers
/// during the same step.
#[tokio::test]
async fn reconcile_defers_ready_refresh_and_remediation_while_step_in_flight() {
    let dir = tempfile::tempdir().expect("tempdir");
    let change = dir.path().join("openspec/changes/in-flight-ready");
    std::fs::create_dir_all(&change).expect("change dir");
    std::fs::write(change.join("proposal.md"), DRAFTED_PROPOSAL).expect("proposal");
    std::fs::write(change.join("tasks.md"), "- [ ] Task\n").expect("tasks");
    std::fs::write(change.join("design.md"), "# Design\n").expect("design");

    let sink = Arc::new(RecordingSink::default());
    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        Some(sink.clone()),
    );
    let summary = services
        .create_ticket(
            "in-flight ready",
            Some("in-flight-ready"),
            None,
            vec![],
            vec![],
        )
        .await
        .expect("create");
    let id: TicketId = summary.id.parse().expect("id");
    services.advance(id, Status::Ready).await.expect("ready");
    services.approve(id, "reviewer").await.expect("approve");
    let refusal = services
        .advance(id, Status::Implementing)
        .await
        .expect_err("missing plan refuses ready");
    assert_eq!(refusal.code, "gate_refused");

    // First pass publishes the initial Gatekeeper remediation trigger and
    // records the throttle against the ticket's current updated_at.
    let triggers_before = sink.triggers().len();
    reconcile_once(&services, std::time::Duration::from_secs(60))
        .await
        .expect("initial remediation reconcile");
    let triggers = sink.triggers();
    assert_eq!(triggers.len(), triggers_before + 1, "{triggers:?}");
    let initial = triggers.last().expect("remediation trigger");
    assert_eq!(initial.ticket_id, id);
    assert_eq!(initial.status, Status::Ready);
    assert_eq!(initial.role, Some(ActorRole::Gatekeeper));

    let before = services.tickets.get(id).await.unwrap().unwrap();
    let opened_at = chrono::Utc::now();
    assert!(opened_at > before.updated_at);
    let handle = SessionHandle {
        session_id: "in-flight-gatekeeper-session".to_string(),
        ticket_id: id,
        role: ActorRole::Gatekeeper,
        model: None,
        opened_at,
    };
    services
        .session_store
        .record_opened(&handle)
        .await
        .expect("record open session");

    // A corrected ready input on disk would normally refresh and save the
    // ticket, bumping updated_at and resetting the reconcile throttle.
    std::fs::write(change.join("design.md"), "# Updated during active step\n")
        .expect("design update");

    reconcile_once(&services, std::time::Duration::from_secs(60))
        .await
        .expect("in-flight reconcile");

    let stored = services.tickets.get(id).await.unwrap().unwrap();
    assert_eq!(stored.version, before.version, "refresh is deferred");
    assert_eq!(
        stored.updated_at, before.updated_at,
        "updated_at stays stable while the step is in flight"
    );
    assert_eq!(
        stored.current_state_doc, before.current_state_doc,
        "on-disk artifact is not applied during an active step"
    );
    assert_eq!(
        sink.triggers().len(),
        triggers.len(),
        "no duplicate remediation trigger is published mid-step"
    );
}

#[tokio::test]
async fn reconcile_preserves_reviewer_atomicity_verdicts() {
    for actor in [
        Actor::human("reviewer"),
        Actor::agent(ActorRole::Gatekeeper, "review-session"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let change = dir.path().join("openspec/changes/reviewed");
        std::fs::create_dir_all(&change).unwrap();
        std::fs::write(change.join("proposal.md"), DRAFTED_PROPOSAL).unwrap();
        std::fs::write(change.join("tasks.md"), "- [ ] Task\n").unwrap();
        std::fs::write(change.join("design.md"), "Design\n").unwrap();
        write_verification_plan(&change);
        let sink = Arc::new(RecordingSink::default());
        let services = services_with(
            dir.path(),
            SharedRepo(Arc::new(InMemoryTicketRepository::new())),
            Some(sink.clone()),
        );
        let summary = services
            .create_ticket("reviewed", Some("reviewed"), None, vec![], vec![])
            .await
            .unwrap();
        let id = summary.id.parse().unwrap();
        services.advance(id, Status::Ready).await.unwrap();
        services.approve(id, "reviewer").await.unwrap();
        let mut ticket = services.tickets.get(id).await.unwrap().unwrap();
        ticket.record_atomicity(false, "split the proposal", actor);
        let verdict = ticket.atomicity.clone();
        services.tickets.save(&mut ticket).await.unwrap();
        let refusal = services
            .advance(id, Status::Implementing)
            .await
            .unwrap_err();
        assert_eq!(refusal.code, "gate_refused");

        std::fs::write(change.join("tasks.md"), "- [ ] Task\n- [ ] Another\n").unwrap();
        std::fs::write(change.join("design.md"), "Updated design\n").unwrap();
        let triggers_before = sink.triggers().len();
        for _ in 0..2 {
            reconcile_once(&services, std::time::Duration::from_secs(0))
                .await
                .unwrap();
        }
        let stored = services.tickets.get(id).await.unwrap().unwrap();
        assert_eq!(stored.atomicity, verdict);
        assert_eq!(
            stored.current_state_doc.as_deref(),
            Some("Updated design\n")
        );
        assert_eq!(stored.status, Status::Ready);
        let new_triggers = &sink.triggers()[triggers_before..];
        assert!(
            !new_triggers.is_empty(),
            "an approved refused-ready ticket triggers bounded gatekeeper remediation"
        );
        assert!(
            new_triggers
                .iter()
                .all(|trigger| trigger.status == Status::Ready
                    && trigger.role == Some(ActorRole::Gatekeeper)),
            "reconcile only publishes gatekeeper remediation triggers: {new_triggers:?}"
        );
        assert_eq!(
            services
                .advance(id, Status::Implementing)
                .await
                .unwrap_err()
                .code,
            "gate_refused"
        );
    }
}

#[tokio::test]
async fn ready_refresh_updates_only_system_atomicity_verdicts() {
    let dir = tempfile::tempdir().unwrap();
    let change = dir.path().join("openspec/changes/refresh-atomicity");
    std::fs::create_dir_all(&change).unwrap();
    std::fs::write(change.join("proposal.md"), DRAFTED_PROPOSAL).unwrap();
    std::fs::write(change.join("tasks.md"), "- [ ] Task\n").unwrap();
    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        None,
    );
    let summary = services
        .create_ticket("refresh", Some("refresh-atomicity"), None, vec![], vec![])
        .await
        .unwrap();
    let id = summary.id.parse().unwrap();
    services.advance(id, Status::Ready).await.unwrap();
    assert!(services.refresh_ready_inputs(id).await.unwrap().is_none());
    std::fs::write(change.join("tasks.md"), "- [ ] Task\n- [ ] Another\n").unwrap();
    let refreshed = services.refresh_ready_inputs(id).await.unwrap().unwrap();
    assert!(refreshed.atomicity.unwrap().rationale.contains("(2 lines"));
    let mut ticket = services.tickets.get(id).await.unwrap().unwrap();
    ticket.record_atomicity(true, "reviewed", Actor::human("reviewer"));
    let verdict = ticket.atomicity.clone();
    services.tickets.save(&mut ticket).await.unwrap();
    std::fs::write(change.join("tasks.md"), "- [ ] Task\n").unwrap();
    assert!(services.refresh_ready_inputs(id).await.unwrap().is_none());
    assert_eq!(
        services.tickets.get(id).await.unwrap().unwrap().atomicity,
        verdict
    );
}

#[tokio::test]
async fn concurrent_generated_ids_claim_distinct_directories() {
    let dir = tempfile::tempdir().unwrap();
    let services = services_with(
        dir.path(),
        SharedRepo(Arc::new(InMemoryTicketRepository::new())),
        None,
    );
    let results = futures_util::future::join_all(
        (0..32).map(|_| services.create_ticket("Same title", None, None, vec![], vec![])),
    )
    .await;
    let ids: std::collections::HashSet<_> = results
        .into_iter()
        .map(|result| result.expect("create").change_id.expect("change id"))
        .collect();
    assert_eq!(ids.len(), 32);
    for id in ids {
        assert!(dir.path().join("openspec/changes").join(id).is_dir());
    }
}

/// The reconcile loop refuses to re-derive a work trigger for a ticket whose
/// project bootstrap fails — existing projects must be backfilled before
/// work.
#[tokio::test]
async fn reconcile_refuses_trigger_when_project_bootstrap_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sink = Arc::new(RecordingSink::default());
    let repo = SharedRepo(Arc::new(InMemoryTicketRepository::new()));
    let mut services = services_with(dir.path(), repo, Some(sink.clone()));
    services.project_bootstrapper = Arc::new(FailingBootstrapper);

    let ticket = Ticket::new("waiting for bootstrap");
    let id = ticket.id;
    let mut saved = ticket;
    services
        .tickets
        .save(&mut saved)
        .await
        .expect("seed ticket");

    reconcile_once(&services, std::time::Duration::from_secs(0))
        .await
        .expect("reconcile");
    assert!(
        sink.triggers().is_empty(),
        "no trigger is published when project bootstrap fails"
    );
    let stored = services
        .tickets
        .get(id)
        .await
        .expect("get")
        .expect("ticket");
    assert_eq!(stored.status, Status::Idea);
}
