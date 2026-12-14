//! The persisted stack: Postgres ports + the NATS orchestrator lane.
//!
//! The only stack [`serve`](crate::serve) runs — board state lives in
//! Postgres, orchestration over the broker, and the in-memory
//! [`AppServices::in_memory`] stays the test harness. The construction is
//! its counterpart: the same [`AppServices`], real ports.
//!
//! Requires a configured Postgres and broker endpoint (`DATABASE_URL` /
//! `endpoints.postgres`, `NATS_URL` / `endpoints.nats`; the environment
//! wins) — missing endpoints and unreachable ones are startup errors. The
//! OpenCode endpoint comes from
//! `OPENCODE_BASE_URL`, optionally with basic auth via `OPENCODE_USERNAME` +
//! `OPENCODE_PASSWORD`.
//!
//! What runs beside the board:
//!
//! - the transcript mirror (binds runner sessions by title into the session
//!   store and persists their transcripts),
//! - one [`RoleRunner`] per factory role, each with its own durable NATS
//!   consumer (`factory.ticket.*.trigger.<role>`),
//! - the NATS → board bridge (the orchestrator's domain events on
//!   `factory.ticket.<id>.<event>` become board refetch hints),
//! - the reconcile loop: failed steps are never re-published by the runner
//!   (a failed verdict records the failure and waits), so pending work
//!   triggers are re-derived from ticket status on a timer (design D8:
//!   triggers are re-derivable; re-publishing costs latency, never
//!   correctness). Tickets whose next gate was refused are skipped — they
//!   wait for human input, except the proposal gate: there the loop links
//!   the planner's drafted `proposal.md` back onto the ticket and advances
//!   it (design D3).

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use async_nats::jetstream;
use futures_util::StreamExt;
use tracing::{debug, info, warn};
use unicron_config::{
    Config, ProcessEnv, ROLES, load_sidecar_instructions, pg_max_connections, runner_poll_ms,
};
use unicron_core::gate::{
    GateKind, GateResult, check_definition_of_done, check_definition_of_ready,
    check_proposal_present,
};
use unicron_core::pg::{
    PgEscalationStore, PgSessionStore, PgTicketRepository, PgTranscriptStore, connect,
    run_migrations,
};
use unicron_core::ports::SessionHandle;
use unicron_core::{
    ActionOutcome, ActorRole, DEFAULT_FAILURE_THRESHOLD, EventKind, NATS_SUBJECT_PREFIX, Status,
    Ticket, TicketId, WorkTrigger, machine,
};
use unicron_opencode_client::OpenCodeClient;
use unicron_orchestrator::{
    DEFAULT_RUNNER_POLL_MS, NatsEventFanout, NatsWorkQueue, OpenCodeSessionGateway, RoleModels,
    RoleRunner, RunnerOptions, SessionObserver, TranscriptMirror, trigger_subject,
};

use crate::dto::BoardEvent;
use crate::events::InMemoryFanout;
use crate::state::{AppServices, FANOUT_CAPACITY, SessionRegistry, TriggerSink};

/// The reconcile-loop interval override, in milliseconds.
const ENV_RECONCILE_MS: &str = "UNICRON_RECONCILE_MS";

// Basic-auth username for the OpenCode endpoint lives with the shared auth
// helper (`crate::state`); the spawned-instance password arrives as a
// parameter, the environment's as its fallback.

/// Default cadence for the reconcile loop.
const DEFAULT_RECONCILE_INTERVAL: Duration = Duration::from_secs(2);

/// Reconnect pause for the NATS bridge subscription.
const BRIDGE_BACKOFF: Duration = Duration::from_secs(1);

impl SessionObserver for SessionRegistry {
    fn session_bound(&self, handle: &unicron_core::SessionHandle) {
        self.insert(handle.clone());
    }

    fn session_closed(&self, session_id: &str) {
        self.mark_closed(session_id);
    }
}

/// The endpoints `serve` cannot run without, as operator-facing errors:
/// each missing endpoint is named with its configuration surface (an
/// environment variable or the `unicron.toml` section — `unicron init`
/// writes the working defaults). Checked before OpenCode provisioning — a
/// start that is about to fail on configuration must not spawn a server —
/// and again at the top of [`start`], which needs both.
pub fn require_endpoints(config: &Config) -> anyhow::Result<()> {
    if config.postgres_url().is_none() {
        anyhow::bail!(
            "no Postgres endpoint configured — set DATABASE_URL or add [endpoints] postgres to unicron.toml (`unicron init` writes the defaults)"
        );
    }
    if config.nats_url().is_none() {
        anyhow::bail!(
            "no broker endpoint configured — set NATS_URL or add [endpoints] nats to unicron.toml (`unicron init` writes the defaults)"
        );
    }
    Ok(())
}

/// Builds the real stack and spawns every backing task. Errors are fatal to
/// `serve`: the factory must not start half-up against missing backing
/// services.
pub async fn start(
    config: &Config,
    opencode_password: Option<&str>,
) -> anyhow::Result<AppServices> {
    require_endpoints(config)?;
    // The deployment knobs resolve before any backing service is touched:
    // a start that is about to fail on configuration must not connect,
    // migrate, or half-start the stack. An unparsable value is a startup
    // error naming the variable.
    let max_connections = pg_max_connections(&ProcessEnv)?;
    let poll_interval = runner_poll_ms(&ProcessEnv, DEFAULT_RUNNER_POLL_MS)?;
    let instructions = load_sidecar_instructions(config.sidecar_source())
        .map_err(|error| anyhow::anyhow!("loading configured bestpractices sidecar: {error}"))?;
    let database_url = config
        .postgres_url()
        .expect("require_endpoints validated the endpoints");
    let nats_url = config
        .nats_url()
        .expect("require_endpoints validated the endpoints");

    // The pool size is a deployment knob (`UNICRON_PG_MAX_CONNECTIONS`,
    // default `DEFAULT_PG_MAX_CONNECTIONS`): resolved here and passed into
    // core — core reads no environment.
    let pool = connect(database_url, max_connections)
        .await
        .with_context(|| format!("connecting to Postgres at {database_url}"))?;
    run_migrations(&pool)
        .await
        .context("running the database migrations")?;
    info!("postgres ports ready (migrations applied)");

    let nats = async_nats::connect(nats_url)
        .await
        .with_context(|| format!("connecting to NATS at {nats_url}"))?;

    let client = Arc::new(crate::state::apply_opencode_auth(
        OpenCodeClient::new(config.opencode_base_url())
            .map_err(|error| anyhow::anyhow!("invalid OpenCode endpoint: {error}"))?,
        opencode_password,
    ));

    let session_store = PgSessionStore::new(pool.clone());
    let services = AppServices {
        tickets: Arc::new(PgTicketRepository::new(pool.clone())),
        sessions: Arc::new(OpenCodeSessionGateway::new(
            (*client).clone(),
            config.project_path(),
        )),
        session_store: Arc::new(session_store.clone()),
        transcripts: Arc::new(PgTranscriptStore::new(pool.clone())),
        escalations: Arc::new(PgEscalationStore::new(pool.clone())),
        fanout: InMemoryFanout::shared(FANOUT_CAPACITY),
        client,
        registry: SessionRegistry::new(),
        project_path: config.project_path(),
        openchamber: config.openchamber_url().map(str::to_string),
        triggers: Some(Arc::new(NatsTriggerSink::new(nats.clone()))),
    };

    // The shutdown watch stays open for the process lifetime: the sender
    // lives in a pending task (a dropped sender would stop every runner).
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let _sender = shutdown_tx;
        std::future::pending::<()>().await;
    });

    // Transcript mirror: binds runner sessions (by title) into the session
    // store and persists their transcripts.
    let mirror = Arc::new(
        TranscriptMirror::new(
            (*services.client).clone(),
            session_store.clone(),
            PgTranscriptStore::new(pool.clone()),
        )
        .with_observer(Arc::new(services.registry.clone())),
    );
    for ticket in services
        .tickets
        .list()
        .await
        .context("listing tickets to restore live sessions")?
    {
        for handle in session_store
            .list_open_for_ticket(ticket.id)
            .await
            .with_context(|| format!("restoring live sessions for ticket {}", ticket.id))?
        {
            mirror
                .watch(&handle)
                .await
                .with_context(|| format!("restoring session {}", handle.session_id))?;
        }
    }
    mirror.spawn(shutdown_rx.clone());

    // One runner per factory role over its own durable queue consumer.
    let models = role_models(config)?;
    let options = RunnerOptions {
        instructions,
        poll_interval,
        failure_threshold: config
            .failure_threshold()
            .unwrap_or(DEFAULT_FAILURE_THRESHOLD),
        // The factory root: the planner's draft detection snapshots and
        // attaches against the same directory the agent sessions run in.
        factory_root: Some(services.project_path.clone()),
    };
    let fanout = NatsEventFanout::connect(nats_url)
        .await
        .map_err(|error| anyhow::anyhow!("connecting the event fan-out: {error}"))?;
    for role in ROLES {
        let queue = NatsWorkQueue::connect(nats_url, role)
            .await
            .map_err(|error| anyhow::anyhow!("connecting the {role} work queue: {error}"))?;
        let repo = PgTicketRepository::new(pool.clone());
        let gateway =
            OpenCodeSessionGateway::new((*services.client).clone(), services.project_path.clone());
        let runner = RoleRunner::new(
            queue,
            repo,
            gateway,
            fanout.clone(),
            models.clone(),
            options.clone(),
        );
        let shutdown = shutdown_rx.clone();
        tokio::spawn(async move { runner.run_loop(shutdown).await });
        info!(%role, "orchestrator runner started");
    }

    // The orchestrator's domain events become board refetch hints.
    tokio::spawn(nats_bridge(services.clone(), nats.clone()));

    // Failed steps wait: pending triggers are re-derived from ticket status.
    tokio::spawn(reconcile_loop(services.clone(), reconcile_interval()));

    crate::relay::spawn(services.clone());
    Ok(services)
}

/// Resolves the per-role models using the shared configuration layering.
fn role_models(config: &Config) -> anyhow::Result<RoleModels> {
    RoleModels::from_config(config).map_err(|error| anyhow::anyhow!("{error}"))
}

/// Publishes work triggers into the orchestrator's JetStream queue.
/// Fire-and-forget by design (the port contract): a lost trigger costs
/// latency, never correctness — the reconcile loop re-derives it.
struct NatsTriggerSink {
    context: jetstream::Context,
}

impl NatsTriggerSink {
    fn new(client: async_nats::Client) -> Self {
        Self {
            context: jetstream::new(client),
        }
    }
}

impl TriggerSink for NatsTriggerSink {
    fn publish_trigger(&self, trigger: WorkTrigger) {
        let context = self.context.clone();
        let subject = trigger_subject(&trigger);
        tokio::spawn(async move {
            let payload = match serde_json::to_vec(&trigger) {
                Ok(payload) => payload,
                Err(error) => {
                    warn!(%subject, "serializing the work trigger failed: {error}");
                    return;
                }
            };
            // JetStream publish: the awaited ack confirms durable acceptance
            // into the `unicron` stream (created by the runners' connects).
            if let Err(error) = context.publish(subject.clone(), payload.into()).await {
                warn!(%subject, "publishing the work trigger failed: {error}");
            }
        });
    }
}

/// The NATS → board bridge: the orchestrator's domain events
/// (`factory.ticket.<id>.<event>`) become board refetch hints. Work-trigger
/// subjects (`factory.ticket.<id>.trigger.<role>`) are not board events.
async fn nats_bridge(services: AppServices, client: async_nats::Client) {
    loop {
        let mut subscription = match client.subscribe(format!("{NATS_SUBJECT_PREFIX}>")).await {
            Ok(subscription) => subscription,
            Err(error) => {
                warn!("subscribing to the orchestrator lane failed: {error}; retrying");
                tokio::time::sleep(BRIDGE_BACKOFF).await;
                continue;
            }
        };
        while let Some(message) = subscription.next().await {
            match message.subject.as_str().split('.').collect::<Vec<_>>()[..] {
                ["factory", "ticket", _, "trigger", ..] => continue,
                ["factory", "ticket", id, ..] => {
                    let Ok(ticket_id) = id.parse::<TicketId>() else {
                        continue;
                    };
                    let Ok(Some(ticket)) = services.tickets.get(ticket_id).await else {
                        continue;
                    };
                    services.fanout.publish(BoardEvent::TicketUpdated {
                        ticket_id: ticket_id.to_string(),
                        status: ticket.status.to_string(),
                    });
                }
                _ => {}
            }
        }
        warn!("the orchestrator lane subscription ended; resubscribing");
    }
}

/// The reconcile-loop interval (`UNICRON_RECONCILE_MS`, default 2 s). The
/// interval must exceed one agent step's duration: a trigger published while
/// a step is in flight would queue a duplicate step.
fn reconcile_interval() -> Duration {
    std::env::var(ENV_RECONCILE_MS)
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_RECONCILE_INTERVAL)
}

/// Re-derives work triggers for quiet tickets (design D8: pending work
/// triggers are re-derivable from ticket status — the runner never
/// re-publishes after a failed step, so this loop is the retry mechanism).
///
/// Skipped:
/// - terminal statuses (done/blocked delegate nothing),
/// - tickets whose next gate was refused — they wait for human input (e.g.
///   the Definition of Ready's human approval) — except the proposal gate:
///   there the loop links the planner's drafted `proposal.md` back onto the
///   ticket and advances it (design D3, [`AppServices::attach_drafted_proposal`]),
/// - tickets touched within the interval: an agent is mid-step or a trigger
///   was just published; the debounce keeps one attempt in flight,
/// - tickets whose role opened a session since the last save: the step may
///   still be running (the runner saves the ticket only at step end).
async fn reconcile_loop(services: AppServices, interval: Duration) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if let Err(error) = reconcile_once(&services, interval).await {
            warn!("reconciling work triggers failed: {error}");
        }
    }
}

/// One reconcile pass over every ticket — the unit [`reconcile_loop`] runs
/// on its timer. Public so the integration tests can drive a single tick
/// against the in-memory harness.
pub async fn reconcile_once(
    services: &AppServices,
    interval: Duration,
) -> Result<(), unicron_core::StorageError> {
    let tickets = services.tickets.list().await?;
    let interval =
        chrono::Duration::from_std(interval).unwrap_or_else(|_| chrono::Duration::seconds(1));
    let now = chrono::Utc::now();
    for ticket in tickets {
        if matches!(ticket.status, Status::Done | Status::Blocked) {
            continue;
        }
        if let Some(next) = ticket.status.next_pipeline()
            && let Some(gate) = machine::gate_for(ticket.status, next)
            && let Some(result) = ticket.latest_gate_result(gate)
            && refused_gate_waits(gate, &ticket, result)
        {
            // The drafted-proposal link-back (design D3): the planner's step
            // completed and recorded this refusal — the runner has no
            // filesystem access by design, so the proposal.md it drafted
            // lands on disk unnoticed. Reconcile is the sanctioned "come
            // back later" path that already holds the project path: when the
            // refused gate is the proposal gate and the ticket links an
            // OpenSpec change, try to attach the draft. The method saves and
            // publishes itself (the status change delegates to the
            // gatekeeper) — nothing to publish here.
            if gate == GateKind::Proposal
                && ticket.openspec.is_some()
                && ticket
                    .events
                    .iter()
                    .rev()
                    .take_while(|event| !matches!(event.kind, EventKind::StatusChanged { .. }))
                    .find(|event| {
                        event.actor.role == ActorRole::Planner
                            && matches!(&event.kind, EventKind::AgentAction { action, .. }
                                if action == "draft proposal")
                    })
                    .is_some_and(|event| {
                        matches!(
                            event.kind,
                            EventKind::AgentAction {
                                outcome: ActionOutcome::Succeeded,
                                ..
                            }
                        )
                    })
            {
                match services.attach_drafted_proposal(ticket.id).await {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => {
                        warn!(
                            ticket = %ticket.id,
                            "attaching the drafted proposal failed: {error}"
                        );
                    }
                }
            }
            debug!(ticket = %ticket.id, %gate, "gate refused; the ticket waits for human input");
            continue;
        }
        if now.signed_duration_since(ticket.updated_at) < interval {
            continue;
        }
        let Some(role) = ticket.status.default_role() else {
            continue;
        };
        // A step for this status may still be in flight: the runner opens a
        // session at step start and saves the ticket only at step end, so a
        // session opened after the ticket's last save belongs to a step that
        // has not finished — re-publishing would queue a duplicate step, and
        // the completion wait makes multi-minute steps normal (a per-interval
        // age check would pile up duplicate triggers). Age alone cannot
        // distinguish a crashed step from a live or unconfirmed run.
        let step_in_flight = step_is_in_flight(
            role,
            ticket.updated_at,
            services.session_store.list_for_ticket(ticket.id).await?,
        );
        if step_in_flight {
            debug!(ticket = %ticket.id, %role, "step session is in flight; the trigger waits");
            continue;
        }
        debug!(ticket = %ticket.id, status = %ticket.status, "re-deriving the work trigger");
        services.publish_status_trigger(&ticket);
    }
    Ok(())
}

/// Whether a step for `role` is still in flight: its session opened after
/// the ticket's last save (the runner saves the ticket only at step end).
/// Sessions opened before the last save belong to finished steps.
fn step_is_in_flight(
    role: ActorRole,
    last_save: chrono::DateTime<chrono::Utc>,
    sessions: Vec<SessionHandle>,
) -> bool {
    sessions
        .iter()
        .any(|handle| handle.role == role && handle.opened_at > last_save)
}

/// Whether a refused gate leaves the ticket waiting for human input (the
/// reconcile loop then skips it). A refused Definition of Done never waits
/// (record-test-results D6): the refusal is a failed step, so the escalation
/// engine bounds the retries at the threshold, and only a re-run of the
/// verifier can record the results the gate needs — no human path records
/// results. Every other refused gate still waits.
fn refused_gate_waits(gate: GateKind, ticket: &Ticket, result: &GateResult) -> bool {
    !result.approved && !gate_criteria_met(gate, ticket) && gate != GateKind::DefinitionOfDone
}

fn gate_criteria_met(gate: GateKind, ticket: &Ticket) -> bool {
    match gate {
        GateKind::Proposal => check_proposal_present(ticket).approved,
        GateKind::DefinitionOfReady => check_definition_of_ready(ticket).approved,
        GateKind::DefinitionOfDone => check_definition_of_done(ticket).approved,
    }
}

#[cfg(test)]
mod reconcile_in_flight {
    use super::*;

    fn handle(role: ActorRole, opened_at: chrono::DateTime<chrono::Utc>) -> SessionHandle {
        SessionHandle {
            session_id: "ses_test".to_string(),
            ticket_id: TicketId::nil(),
            role,
            model: None,
            opened_at,
        }
    }

    #[test]
    fn a_session_opened_after_the_last_save_holds_the_trigger() {
        let now = chrono::Utc::now();
        let sessions = vec![handle(
            ActorRole::Planner,
            now - chrono::Duration::seconds(5),
        )];
        assert!(step_is_in_flight(
            ActorRole::Planner,
            now - chrono::Duration::minutes(10),
            sessions
        ));
    }

    #[test]
    fn an_old_unsaved_session_still_holds_the_trigger() {
        let now = chrono::Utc::now();
        let sessions = vec![handle(ActorRole::Planner, now - chrono::Duration::hours(3))];
        assert!(step_is_in_flight(
            ActorRole::Planner,
            now - chrono::Duration::hours(4),
            sessions
        ));
    }

    #[test]
    fn a_session_opened_before_the_last_save_is_a_finished_step() {
        let now = chrono::Utc::now();
        let sessions = vec![handle(
            ActorRole::Planner,
            now - chrono::Duration::minutes(5),
        )];
        assert!(!step_is_in_flight(
            ActorRole::Planner,
            now - chrono::Duration::seconds(1),
            sessions
        ));
    }

    #[test]
    fn another_role_s_session_does_not_hold_the_trigger() {
        let now = chrono::Utc::now();
        let sessions = vec![handle(
            ActorRole::Implementer,
            now - chrono::Duration::seconds(5),
        )];
        assert!(!step_is_in_flight(
            ActorRole::Planner,
            now - chrono::Duration::minutes(10),
            sessions
        ));
    }

    fn refused(gate: GateKind) -> GateResult {
        GateResult {
            gate,
            approved: false,
            unmet_criteria: vec!["unit test results are recorded".to_string()],
            decided_by: "rule-engine".to_string(),
            at: chrono::Utc::now(),
        }
    }

    /// A refused Definition of Done never holds the ticket: the refusal is a
    /// failed step (record-test-results D3) and the escalation engine bounds
    /// the verifier's retries — re-deriving is how the loop reaches the
    /// threshold instead of stalling silently.
    #[test]
    fn a_refused_definition_of_done_never_waits_for_human_input() {
        let ticket = Ticket::new("no results recorded");
        assert!(!refused_gate_waits(
            GateKind::DefinitionOfDone,
            &ticket,
            &refused(GateKind::DefinitionOfDone)
        ));
    }

    #[test]
    fn other_refused_gates_still_wait_but_met_criteria_do_not() {
        let ticket = Ticket::new("no proposal yet");
        assert!(refused_gate_waits(
            GateKind::Proposal,
            &ticket,
            &refused(GateKind::Proposal)
        ));

        // Criteria met since the refusal: the gate would pass now, so the
        // trigger flows.
        let mut ready = Ticket::new("with a proposal");
        ready.attach_openspec("add-login", "INVEST: add login", Vec::new());
        assert!(!refused_gate_waits(
            GateKind::Proposal,
            &ready,
            &refused(GateKind::Proposal)
        ));
    }
}
