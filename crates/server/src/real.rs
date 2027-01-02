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
//! Deployment knobs are environment-only and resolved before any backing
//! service is touched: `UNICRON_PG_MAX_CONNECTIONS`,
//! `UNICRON_RUNNER_POLL_MS`, `UNICRON_ROLE_WORKERS` (per-role `role=count`
//! worker overrides), the legacy `UNICRON_PLANNER_WORKERS` (bounded planner
//! worker count, applied last and winning for the planner), and
//! `UNICRON_TERMINAL` (host terminal, enabled by default; explicit enabling
//! or disabling values override the persisted UI opt-out). An unparsable
//! value refuses startup naming the variable.
//!
//! What runs beside the board:
//!
//! - the transcript mirror (binds runner sessions by title into the session
//!   store and persists their transcripts),
//! - one [`RoleRunner`] per role worker over its role's durable NATS consumer
//!   (`factory.ticket.*.trigger.<role>`); each role spawns its resolved worker
//!   count (planner default 3 bounded to 4, other roles default 1 bounded to
//!   8) over the same per-role consumer,
//! - the NATS → board bridge (the orchestrator's domain events on
//!   `factory.ticket.<id>.<event>` become board refetch hints),
//! - the reconcile loop: failed steps are never re-published by the runner
//!   (a failed verdict records the failure and waits), so pending work
//!   triggers are re-derived from ticket status on a timer (design D8:
//!   triggers are re-derivable; re-publishing costs latency, never
//!   correctness). Republished triggers back off per ticket/status with
//!   deterministic jitter so a large backlog cannot flood the queue. Tickets
//!   whose next gate was refused are skipped — they wait for human input,
//!   except the proposal gate: there the loop links the planner's drafted
//!   `proposal.md` back onto the ticket and advances it (design D3).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use async_nats::jetstream;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use tracing::{debug, error, info, warn};
use unicron_config::{
    BestPracticesProvider, Config, ProcessEnv, ROLES, SidecarSourceProvider, ValueSource,
    load_sidecar, pg_max_connections, role_workers, runner_poll_ms,
};
use unicron_core::gate::{
    GateKind, GateResult, check_definition_of_done, check_definition_of_ready,
    check_proposal_present,
};
use unicron_core::pg::{
    PgEscalationStore, PgFactoryStateStore, PgSessionStore, PgTicketRepository, PgTranscriptStore,
    connect, run_migrations,
};
use unicron_core::{
    ActionOutcome, Actor, ActorRole, DEFAULT_FAILURE_THRESHOLD, EscalationCase, EventKind,
    FactoryStateStore, LifecycleReport, NATS_SUBJECT_PREFIX, Status, Ticket, TicketId, WorkTrigger,
    machine, resume,
};
use unicron_opencode_client::OpenCodeClient;
use unicron_orchestrator::runner::ProjectLifecycle;
use unicron_orchestrator::{
    DEFAULT_RUNNER_POLL_MS, HostToolInstallOutcome, HostToolProvisioner, NatsEventFanout,
    NatsWorkQueue, OpenCodeSessionGateway, RoleModels, RoleRunner, RunnerOptions, STREAM_NAME,
    SessionObserver, SharedWorkGate, TranscriptFinalizer, TranscriptMirror, trigger_subject,
};

use crate::bootstrap::{SystemProjectBootstrapper, parse_model_ref};
use crate::dto::{BoardEvent, ConsumerMetrics, QueueMetrics};
use crate::events::{EventFanout, InMemoryFanout};
use crate::lifecycle::SystemProjectLifecycle;
use crate::state::{
    AppServices, FANOUT_CAPACITY, ProjectHandle, SessionRegistry, TriggerSink, step_is_in_flight,
};

/// The reconcile-loop interval override, in milliseconds.
const ENV_RECONCILE_MS: &str = "UNICRON_RECONCILE_MS";

/// The Lean executable used to verify intent proofs (`lean` on PATH by
/// default; an operator can pin a specific toolchain path).
const ENV_LEAN_BIN: &str = "UNICRON_LEAN_BIN";
const ENV_LEAN_VERIFIER_SOCKET: &str = "UNICRON_LEAN_VERIFIER_SOCKET";

// Basic-auth username for the OpenCode endpoint lives with the shared auth
// helper (`crate::state`); the spawned-instance password arrives as a
// parameter, the environment's as its fallback.

/// Default cadence for the reconcile loop (5 s; `UNICRON_RECONCILE_MS` wins).
const DEFAULT_RECONCILE_INTERVAL: Duration = Duration::from_secs(5);

/// Bound on per-role pending triggers reconcile tolerates before it skips
/// republishing for that role. Small on purpose: it caps both a noisy broker
/// backlog and how many triggers one reconcile pass can add to a quiet role.
pub const RECONCILE_ROLE_PENDING_LIMIT: u64 = 8;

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

/// Wraps the post-Done project lifecycle so the board keeps showing the ticket
/// as actively worked while lifecycle finalization runs. The final-status
/// agent session is already idle (often after a needfulness skip) while the
/// ticket remains in its final status until archive/spec-sync/proofs/CodeGraph/
/// guidance/commit finish; without this ticket-level work flag the card looks
/// stuck for the whole lifecycle window.
struct ActivityTrackingLifecycle {
    inner: Arc<dyn ProjectLifecycle>,
    registry: SessionRegistry,
    fanout: Arc<dyn EventFanout>,
}

/// Clears the ticket's working flag on every return path (including a dropped
/// future) and announces the transition so an open board refreshes.
struct TicketWorkingGuard {
    registry: SessionRegistry,
    fanout: Arc<dyn EventFanout>,
    ticket_id: TicketId,
}

impl Drop for TicketWorkingGuard {
    fn drop(&mut self) {
        if self.registry.set_ticket_working(self.ticket_id, false) {
            self.fanout.publish(BoardEvent::Refresh);
        }
    }
}

impl ProjectLifecycle for ActivityTrackingLifecycle {
    fn finalize_done<'a>(
        &'a self,
        ticket: &'a Ticket,
        project_root: &'a Path,
    ) -> BoxFuture<'a, Result<LifecycleReport, String>> {
        Box::pin(async move {
            if self.registry.set_ticket_working(ticket.id, true) {
                self.fanout.publish(BoardEvent::Refresh);
            }
            let _guard = TicketWorkingGuard {
                registry: self.registry.clone(),
                fanout: Arc::clone(&self.fanout),
                ticket_id: ticket.id,
            };
            self.inner.finalize_done(ticket, project_root).await
        })
    }

    /// A pre-verification implementation checkpoint is ordinary in-progress
    /// work, not the post-Done lifecycle: delegate directly without marking
    /// the ticket working or publishing lifecycle board refreshes (design D6).
    fn checkpoint_implementation<'a>(
        &'a self,
        ticket: &'a Ticket,
        project_root: &'a Path,
    ) -> BoxFuture<'a, Result<(), String>> {
        self.inner.checkpoint_implementation(ticket, project_root)
    }
}

/// Adapts the server's host-tool backend to the orchestrator's provisioning
/// port: probe the host, return approval-required plans as escalations, and
/// auto-install only when the host permits non-interactive installation.
struct ServerHostToolProvisioner {
    backend: Arc<dyn crate::hosttools::HostToolBackend>,
}

/// True when a probe refusal is the host bridge's unsupported-mapping
/// guidance rather than a transport or protocol failure: the bridge names the
/// executable and says it has no known package mapping / must be installed
/// manually. Those become manual-guidance items on the blocked list; any other
/// probe error stays an error.
fn is_manual_install_guidance(error: &str) -> bool {
    let error = error.trim();
    error.starts_with("unsupported host tool")
        && (error.contains("no known package mapping") || error.contains("manually"))
}

impl HostToolProvisioner for ServerHostToolProvisioner {
    fn probe_tool<'a>(&'a self, tool: &'a str) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            match self.backend.probe(tool).await {
                Ok(probe) => Ok(probe.available),
                Err(error) if is_manual_install_guidance(&error) => Ok(false),
                Err(error) => Err(error),
            }
        })
    }

    fn request_tool_install<'a>(
        &'a self,
        tool: &'a str,
    ) -> BoxFuture<'a, Result<HostToolInstallOutcome, String>> {
        Box::pin(async move {
            let probe = match self.backend.probe(tool).await {
                Ok(probe) => probe,
                Err(error) if is_manual_install_guidance(&error) => {
                    return Ok(HostToolInstallOutcome::ManualRequired {
                        tool: tool.to_string(),
                        guidance: error,
                    });
                }
                Err(error) => return Err(error),
            };
            if probe.available {
                return Ok(HostToolInstallOutcome::AlreadyAvailable);
            }
            let Some(plan) = probe.plan else {
                return Ok(HostToolInstallOutcome::Failed(format!(
                    "no supported host package manager can install `{tool}`"
                )));
            };
            if plan.requires_approval {
                return Ok(HostToolInstallOutcome::ApprovalRequired(plan));
            }
            let result = self.backend.install(tool, None).await?;
            if result.success {
                Ok(HostToolInstallOutcome::Installed)
            } else if result.credentials_required {
                Ok(HostToolInstallOutcome::ApprovalRequired(
                    result.plan.unwrap_or(plan),
                ))
            } else {
                Ok(HostToolInstallOutcome::Failed(result.message))
            }
        })
    }
}

/// The orchestrator's transcript finalizer port backed by `AppServices`
/// (audit-factory-runs design D3): step snapshots and terminal ticket
/// finalization reuse the same snapshot/close/finalize operations as the
/// board's stop action.
struct ServerTranscriptFinalizer {
    services: AppServices,
}

impl TranscriptFinalizer for ServerTranscriptFinalizer {
    fn snapshot<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.services.snapshot_session_transcript(session_id).await })
    }

    fn finalize_ticket<'a>(&'a self, ticket_id: TicketId) -> BoxFuture<'a, Result<u32, String>> {
        Box::pin(async move { self.services.finalize_ticket_sessions(ticket_id).await })
    }

    fn record_opened<'a>(
        &'a self,
        handle: &'a unicron_core::SessionHandle,
    ) -> BoxFuture<'a, Result<(), String>> {
        self.record_opened_in(handle, None)
    }

    fn record_opened_in<'a>(
        &'a self,
        handle: &'a unicron_core::SessionHandle,
        directory: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.services
                .session_store
                .record_opened_in(handle, directory)
                .await
                .map_err(|error| error.to_string())?;
            self.services
                .session_store
                .mark_step_started(&handle.session_id, chrono::Utc::now())
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn record_session_switch<'a>(
        &'a self,
        session_id: &'a str,
        role: unicron_core::ActorRole,
        model: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.services
                .session_store
                .record_switch(session_id, role, model)
                .await
                .map_err(|error| error.to_string())?;
            self.services.registry.update_role(session_id, role, model);
            Ok(())
        })
    }

    fn mark_session_closed<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.services
                .session_store
                .record_closed(session_id)
                .await
                .map_err(|error| error.to_string())?;
            self.services.registry.mark_closed(session_id);
            Ok(())
        })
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
    let role_worker_counts = role_workers(&ProcessEnv)?;
    let session_scope = unicron_config::session_scope(&ProcessEnv)
        .map_err(|error| anyhow::anyhow!("resolving session scope configuration: {error}"))?;
    let terminal_env_override = config.terminal_env_override()?;
    let terminal_allowed_hosts = crate::state::terminal_host_allowlist(config);
    let sidecar = load_sidecar(config.sidecar_source())
        .map_err(|error| anyhow::anyhow!("loading configured bestpractices sidecar: {error}"))?;
    let library = Arc::new(sidecar.library);
    let provider: Arc<dyn BestPracticesProvider> =
        Arc::new(SidecarSourceProvider::new(config.sidecar_source()));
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

    // The active factory-project binding (design D2): resolved once at boot
    // into the shared handle — pin > persisted > file/fallback > unbound.
    // Unbound is legal when a projects root is configured (design D1): the
    // dashboard then offers project creation.
    let factory_state = PgFactoryStateStore::new(pool.clone());
    let binding = resolve_binding(config, factory_state.get_active()).await;
    match &binding {
        Some(project) => info!(project = %project.display(), "factory project bound"),
        None => info!("no factory project bound; projects can be created from the dashboard"),
    }

    let nats = async_nats::connect(nats_url)
        .await
        .with_context(|| format!("connecting to NATS at {nats_url}"))?;

    let client = Arc::new(crate::state::apply_opencode_auth(
        OpenCodeClient::new(config.opencode_base_url())
            .map_err(|error| anyhow::anyhow!("invalid OpenCode endpoint: {error}"))?,
        opencode_password,
    ));

    let session_store = PgSessionStore::new(pool.clone());
    // The gateway's constructor directory is the boot-time binding as the
    // fallback (empty when unbound): a stamped `SessionRequest.directory`
    // wins per ticket (design D4).
    let gateway_fallback = binding
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let project_bootstrapper: crate::bootstrap::SharedProjectBootstrapper = Arc::new(
        SystemProjectBootstrapper::from_config(config, (*client).clone())
            .map_err(|error| anyhow::anyhow!("configuring project bootstrap: {error}"))?,
    );
    let verifier_socket = std::env::var_os(ENV_LEAN_VERIFIER_SOCKET).map(PathBuf::from);
    let configured_host_tools = crate::hosttools::backend_from_env();
    if let Some(backend) = configured_host_tools.as_ref() {
        // Surface an unreachable external bridge at startup instead of only
        // when an agent first calls a host tool. This is a warning, never a
        // startup failure: deployments that do not need host tools keep
        // working, and the per-command failure contract is unchanged.
        let endpoint = crate::hosttools::configured_bridge_endpoint_from_env()
            .unwrap_or_else(|| "configured host tool bridge".to_string());
        match probe_configured_host_bridge(backend.as_ref()).await {
            Ok(()) => info!(endpoint = %endpoint, "host tool bridge reachable"),
            Err(error) => warn!("{}", host_bridge_unreachable_warning(&endpoint, &error)),
        }
    }
    let host_tools: Arc<dyn crate::hosttools::HostToolBackend> = configured_host_tools
        .unwrap_or_else(|| Arc::new(crate::hosttools::DirectHostToolBackend::new()));
    let human_actions =
        crate::state::HumanActionAuth::from_env().map_err(|error| anyhow::anyhow!(error))?;
    let active_ticket_limit = config.active_ticket_limit().map_err(|error| {
        anyhow::anyhow!("resolving the active-ticket window configuration: {error}")
    })?;
    let services = AppServices {
        tickets: Arc::new(PgTicketRepository::new(pool.clone())),
        sessions: Arc::new(OpenCodeSessionGateway::new(
            (*client).clone(),
            gateway_fallback.clone(),
        )),
        session_store: Arc::new(session_store.clone()),
        transcripts: Arc::new(PgTranscriptStore::new(pool.clone())),
        escalations: Arc::new(PgEscalationStore::new(pool.clone())),
        factory_state: Arc::new(factory_state),
        fanout: InMemoryFanout::shared(FANOUT_CAPACITY),
        client,
        registry: SessionRegistry::with_scope(session_scope),
        // The live binding is the handle (design D3); the runner keeps the
        // boot-time value as its legacy fallback (design D4).
        project: ProjectHandle::new(binding.clone()),
        // The boot binding (design D4): the server-side per-ticket fallback
        // for legacy rows — the same value the runner and the gateway hold,
        // so every fallback agrees across a switch.
        boot_binding: binding.clone(),
        binding_lock: Default::default(),
        projects_root: config.projects_root(),
        triggers: Some(Arc::new(NatsTriggerSink::new(nats.clone()))),
        project_bootstrapper,
        bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        prd_proof_verifier: verifier_socket.clone().map(|socket| {
            Arc::new(crate::prd::SocketPrdProofVerifier::new(socket))
                as Arc<dyn crate::prd::PrdProofVerifier>
        }),
        best_practices_library: Some(library.clone()),
        active_ticket_limit,
        terminal_env_override,
        terminal_allowed_hosts,
        host_tools: host_tools.clone(),
        human_actions,
    };

    // The shutdown watch stays open for the process lifetime: the sender
    // lives in a pending task (a dropped sender would stop every runner).
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let _sender = shutdown_tx;
        std::future::pending::<()>().await;
    });

    // Backfill existing/bound projects before any runner or trigger loop can
    // work a ticket: every project the instance knows about (the bound
    // project and each existing ticket's project) receives missing git,
    // OpenSpec, CodeGraph, and OpenCode `/init` `AGENTS.md` pieces. A failure
    // is logged and does not kill the board; the per-ticket gates below keep
    // refusing ticket work until the backfill succeeds.
    let mut projects = BTreeSet::new();
    if let Some(project) = services.boot_binding.clone() {
        projects.insert(project);
    }
    if let Some(project) = services.project.get() {
        projects.insert(project);
    }
    match services.tickets.list().await {
        Ok(tickets) => {
            for ticket in tickets {
                if let Some(project) = ticket.project.clone() {
                    projects.insert(PathBuf::from(project));
                } else if let Some(project) = services.boot_binding.clone() {
                    projects.insert(project);
                }
            }
        }
        Err(error) => warn!("listing tickets for project bootstrap failed: {error}"),
    }
    for project in projects {
        match services.ensure_project_bootstrapped(&project).await {
            Ok(report) if report.changed() => info!(
                project = %project.display(),
                steps = ?report.performed,
                "existing project bootstrapped"
            ),
            Ok(_) => info!(project = %project.display(), "project bootstrap complete"),
            Err(error) => error!(
                project = %project.display(),
                "project bootstrap failed; ticket work is refused until it succeeds: {error}"
            ),
        }
    }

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
    let finalizer: Arc<dyn TranscriptFinalizer> = Arc::new(ServerTranscriptFinalizer {
        services: services.clone(),
    });
    let lifecycle_model = parse_model_ref(config.default_model())
        .map_err(|error| anyhow::anyhow!("configuring lifecycle OpenCode /init: {error}"))?;
    let mut lifecycle = SystemProjectLifecycle::from_config(config)
        .with_opencode_init((*services.client).clone(), lifecycle_model);
    if let Some(socket) = verifier_socket.as_ref() {
        lifecycle = lifecycle.with_proof_verifier_socket(socket.clone());
    }
    let options = RunnerOptions {
        library: Some(library),
        bestpractices_provider: Some(provider),
        work_gate: Some(SharedWorkGate::new(Arc::new(services.clone()))),
        finalizer: Some(finalizer),
        // Post-Done project lifecycle (harden-factory-run-quality D3,
        // post-done-project-maintenance): cleanup, `openspec archive`/spec
        // verification, all project Lean proofs, CodeGraph index refresh,
        // OpenCode `/init` guidance refresh, and git commit. The tracking
        // decorator keeps the card's active-work indicator lit while this
        // server-side finalization runs after the final role session is idle.
        lifecycle: Some(Arc::new(ActivityTrackingLifecycle {
            inner: Arc::new(lifecycle),
            registry: services.registry.clone(),
            fanout: services.fanout.clone(),
        })),
        poll_interval,
        failure_threshold: config
            .failure_threshold()
            .unwrap_or(DEFAULT_FAILURE_THRESHOLD),
        // The boot-time binding (design D3/D4): the legacy rows' fallback
        // root for draft snapshot/attach and verifier results — new tickets
        // carry their project and never consult this.
        factory_root: binding.clone(),
        lean_bin: lean_bin(),
        proof_verifier_socket: verifier_socket,
        host_tools: Some(Arc::new(ServerHostToolProvisioner {
            backend: host_tools,
        })),
        // Production runners save directly through `PgTicketRepository`, so
        // their durable Done transition must wake the next ticket in exact
        // work order immediately instead of waiting for reconcile.
        done_wake: Some(Arc::new(services.clone())),
        session_scope,
        ..RunnerOptions::default()
    };
    let fanout = NatsEventFanout::connect(nats_url)
        .await
        .map_err(|error| anyhow::anyhow!("connecting the event fan-out: {error}"))?;
    for role in ROLES {
        let workers = role_worker_counts.for_role(role);
        let queue = NatsWorkQueue::connect(nats_url, role)
            .await
            .map_err(|error| anyhow::anyhow!("connecting the {role} work queue: {error}"))?;
        for _ in 0..workers {
            // Each worker clones the same durable consumer handle (concurrent
            // pull batches) and the shared `RunnerOptions`, so every worker of
            // the role shares the same `Arc<ProjectStepLocks>`.
            let repo = PgTicketRepository::new(pool.clone());
            let gateway =
                OpenCodeSessionGateway::new((*services.client).clone(), gateway_fallback.clone());
            let runner = RoleRunner::new(
                queue.clone(),
                repo,
                gateway,
                fanout.clone(),
                models.clone(),
                options.clone(),
            );
            let shutdown = shutdown_rx.clone();
            tokio::spawn(async move { runner.run_loop(shutdown).await });
        }
        info!(%role, workers, "orchestrator runner started");
    }

    // The orchestrator's domain events become board refetch hints.
    tokio::spawn(nats_bridge(services.clone(), nats.clone()));

    // Failed steps wait: pending triggers are re-derived from ticket status.
    tokio::spawn(reconcile_loop(services.clone(), reconcile_interval()));

    crate::relay::spawn(services.clone());
    Ok(services)
}

/// Resolves the active factory-project binding at boot (design D2), in
/// precedence order:
///
/// 1. **pin** — `UNICRON_PROJECT_PATH` (`sources.project == Env`): the
///    operator pointed the instance at a directory explicitly; it wins over
///    everything, including the persisted binding.
/// 2. **persisted** — the project the instance was last bound to
///    (`factory_state.active_project`, design D6), when its directory still
///    exists; a vanished directory warns and falls through — the same
///    honesty the file binding has always had (the design's risk note on
///    name/folder drift).
/// 3. **file or fallback** — `[project] path` in `unicron.toml`
///    (`sources.project == File`) and the no-config fallback
///    (`Config::fallback`, which populates `project.path` with the cwd and
///    marks the source `Builtin`): both are the operator naming a directory
///    in a configuration surface, so both bind. The raw `project.path`
///    presence is checked, not just the source, because `project_path()`
///    falls back to the config directory — a root-only config
///    (`[projects] root` without `[project] path`, source `Builtin`) must
///    stay unbound, not silently bind the config directory.
/// 4. **unbound** — `None`, legal when a projects root is configured
///    (design D1): the dashboard renders the create-project form.
///
/// `Config::project_path()` keeps merging env+file for the CLI surfaces;
/// the server distinguishes env-pin from file via the existing
/// `sources.project` provenance. `persisted_lookup` is the store's
/// `get_active()` future, injected so the tiers are unit-testable without
/// Postgres (futures are lazy — creating it does not touch the store).
async fn resolve_binding(
    config: &Config,
    persisted_lookup: impl Future<Output = Result<Option<String>, unicron_core::StorageError>>,
) -> Option<PathBuf> {
    let pin = (config.sources.project == ValueSource::Env).then(|| config.project_path());
    let persisted = if pin.is_some() {
        None
    } else {
        match persisted_lookup.await {
            Ok(Some(path)) => {
                let path = PathBuf::from(path);
                if path.is_dir() {
                    Some(path)
                } else {
                    warn!(
                        project = %path.display(),
                        "the persisted project's directory no longer exists; starting unbound"
                    );
                    None
                }
            }
            Ok(None) => None,
            Err(error) => {
                warn!("reading the persisted project binding failed: {error}");
                None
            }
        }
    };
    // The file tier covers `File` and the no-config fallback (`Builtin`
    // with the path populated — see the doc above); the raw path-presence
    // guard keeps a root-only config from binding `project_path()`'s
    // config-directory fallback.
    let file = ((config.sources.project == ValueSource::File
        || config.sources.project == ValueSource::Builtin)
        && config.project.path.is_some())
    .then(|| config.project_path());
    pin.or(persisted).or(file)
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

    fn queue_metrics(&self) -> BoxFuture<'_, Result<Option<QueueMetrics>, String>> {
        Box::pin(async move {
            let stream = self
                .context
                .get_stream(STREAM_NAME)
                .await
                .map_err(|error| format!("getting JetStream stream `{STREAM_NAME}`: {error}"))?;
            let info = stream.get_info().await.map_err(|error| {
                format!("reading JetStream stream `{STREAM_NAME}` info: {error}")
            })?;
            let mut consumers = Vec::new();
            for role in ROLES {
                match stream.consumer_info(role.as_str()).await {
                    Ok(consumer) => consumers.push(ConsumerMetrics {
                        role: role.as_str().to_string(),
                        delivered: consumer.delivered.consumer_sequence,
                        ack_pending: consumer.num_ack_pending as u64,
                        pending: consumer.num_pending,
                        waiting: consumer.num_waiting as u64,
                    }),
                    Err(error) => {
                        debug!(%role, "consumer info unavailable for queue metrics: {error}");
                    }
                }
            }
            Ok(Some(QueueMetrics {
                stream_name: info.config.name,
                messages: info.state.messages,
                bytes: info.state.bytes,
                first_seq: info.state.first_sequence,
                last_seq: info.state.last_sequence,
                consumers,
            }))
        })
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

/// Bound for the startup probe of a configured external host tool bridge:
/// connect-refused is immediate, while an unreachable TCP host should not
/// delay server startup by the client's full connect timeout.
const HOST_BRIDGE_STARTUP_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Probe a configured external host tool bridge once at startup. Returns the
/// endpoint-bearing client error (or a timeout reason) when unreachable; the
/// caller logs a non-fatal warning.
async fn probe_configured_host_bridge(
    backend: &dyn crate::hosttools::HostToolBackend,
) -> Result<(), String> {
    match tokio::time::timeout(HOST_BRIDGE_STARTUP_PROBE_TIMEOUT, backend.probe("tar")).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(format!(
            "host tool bridge probe timed out after {}s",
            HOST_BRIDGE_STARTUP_PROBE_TIMEOUT.as_secs()
        )),
    }
}

/// Startup warning text. The endpoint is always named explicitly because
/// timeout and authentication errors from the probe client do not carry it;
/// the underlying error is appended without exposing any token.
fn host_bridge_unreachable_warning(endpoint: &str, error: &str) -> String {
    format!(
        "host tool bridge at {endpoint} is not reachable ({error}); host tool commands will fail until it is started — run `unicron up` or `unicron host-bridge` on the host"
    )
}

/// The reconcile-loop interval (`UNICRON_RECONCILE_MS`, default 5 s). The
/// interval must exceed one agent step's duration: a trigger published while
/// a step is in flight would queue a duplicate step.
fn reconcile_interval() -> Duration {
    std::env::var(ENV_RECONCILE_MS)
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_RECONCILE_INTERVAL)
}

/// The Lean binary for intent-proof verification (`UNICRON_LEAN_BIN`, default
/// `lean` on PATH). Empty/unset values fall back to `lean`; the binary path
/// is handed to the runner and never read from core.
fn lean_bin() -> PathBuf {
    std::env::var_os(ENV_LEAN_BIN)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("lean"))
}

/// Re-derives work triggers for quiet tickets (design D8: pending work
/// triggers are re-derivable from ticket status — the runner never
/// re-publishes after a failed step, so this loop is the retry mechanism).
///
/// Skipped:
/// - terminal statuses (done/blocked delegate nothing),
/// - tickets whose next lifecycle transition was refused by a gate — they
///   wait for human input (e.g. the Definition of Ready's human approval) —
///   except the proposal gate on leaving `idea` (to `ux_researcher`): there
///   the loop links the planner's drafted `proposal.md` back onto the ticket
///   and advances it (design D3, [`AppServices::attach_drafted_proposal`]),
/// - tickets touched within the interval: an agent is mid-step or a trigger
///   was just published; the debounce keeps one attempt in flight,
/// - tickets whose role opened a session since the last save: the step may
///   still be running (the runner saves the ticket only at step end),
/// - tickets whose per-ticket/status backoff is not due yet (exponential from
///   15 s to a 6-hour cap, plus deterministic jitter; reset when the
///   ticket's `updated_at` or status changes, with a pending-queued marker on
///   the first publish), and
/// - tickets whose role consumer already has a pending backlog at or above
///   [`RECONCILE_ROLE_PENDING_LIMIT`] (or whose role reached the per-pass
///   publish cap).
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
    // Fetch the broker's per-role pending counts once per pass so a role with
    // a large backlog is skipped and a single pass cannot flood a quiet role.
    // Missing metrics (in-memory harness) or a transient error disable the
    // guard; the throttle and queued marker still protect.
    let mut pending_by_role = match services.triggers.as_ref() {
        Some(sink) => match sink.queue_metrics().await {
            Ok(Some(metrics)) => Some(initial_role_pending(&metrics)),
            Ok(None) => None,
            Err(error) => {
                debug!(%error, "queue metrics unavailable; reconcile role pending guard disabled");
                None
            }
        },
        None => None,
    };
    let interval =
        chrono::Duration::from_std(interval).unwrap_or_else(|_| chrono::Duration::seconds(1));
    let now = chrono::Utc::now();
    // Reconcile reads only each active project's scoped active-ticket window
    // (the first configured unfinished, non-blocked tickets in work order)
    // rather than loading the whole board. Blocked ticket ids are fetched
    // separately only for the automatic proposal-approval safety net, so a
    // blocked ticket still never occupies an active-window slot or stalls
    // later work. The active binding is snapshotted before the scoped queries
    // and rechecked per ticket under the binding lock below.
    let initial_active = services.project.get();
    let mut active_window_ids: HashSet<unicron_core::TicketId> = HashSet::new();
    let mut candidate_ids: Vec<unicron_core::TicketId> = Vec::new();
    if let Some(project) = initial_active.as_ref() {
        let project_key = project.to_string_lossy();
        let include_unstamped = services.boot_binding.as_deref() == Some(project.as_path());
        let window_ids = services
            .tickets
            .active_unfinished_ticket_ids_in_project(
                &project_key,
                include_unstamped,
                services.active_ticket_limit,
            )
            .await?;
        active_window_ids.extend(window_ids.iter().copied());
        candidate_ids.extend(window_ids);
        // Blocked proposal-approval tickets are handled by the auto-approval
        // safety net independently of window occupancy: a blocked ticket
        // never occupies an active-window slot, but it should resume as soon
        // as there is spare capacity rather than waiting for the whole window
        // to empty. Dispatching a resumed ticket still enforces the active
        // limit below.
        let blocked_ids = services
            .tickets
            .blocked_proposal_approval_ticket_ids_in_project(&project_key, include_unstamped)
            .await?;
        for id in blocked_ids {
            if !active_window_ids.contains(&id) {
                candidate_ids.push(id);
            }
        }
    }
    for ticket_id in candidate_ids {
        let Some(mut ticket) = services.tickets.get(ticket_id).await? else {
            continue;
        };
        // Scope each ticket to the live active project (design D5) under the
        // binding lock: B may have activated while tickets were loading or an
        // earlier ticket was processed, and the whole per-ticket pass (disk
        // refresh/attachment, persistence, bootstrap, trigger) must stay on
        // one binding so a switch cannot invalidate the checked context.
        let _guard = services.lock_binding().await;
        let Some(active) = services.project.get() else {
            continue;
        };
        if !services.ticket_in_project(&ticket, &active) {
            continue;
        }
        // Automatic proposal approval safety net (design D2): when enabled,
        // approve linked proposals and resume tickets blocked on proposal
        // approval so their prior status's work continues. Eligibility is
        // checked in memory first so tickets that cannot need automatic
        // approval (done, blocked outside proposal approval, without a
        // proposal, or already approved) never read the setting while the
        // binding lock is held.
        let blocked_proposal_approval = ticket.status == Status::Blocked
            && ticket
                .blocked
                .as_ref()
                .is_some_and(|blocked| blocked.case == EscalationCase::ProposalApproval);
        let has_proposal = ticket
            .openspec
            .as_ref()
            .is_some_and(|link| link.proposal.is_some());
        // Only the active-window tickets (plus blocked proposal-approval
        // tickets handled by the safety net below) reconcile at all; Done and
        // other Blocked tickets never occupy a slot and are skipped.
        if !active_window_ids.contains(&ticket.id) && !blocked_proposal_approval {
            debug!(
                ticket = %ticket.id,
                "ticket is outside the project's active-ticket window; skipping"
            );
            continue;
        }
        if ticket.status == Status::Done {
            continue;
        }
        let can_auto_approve = (blocked_proposal_approval
            || !matches!(ticket.status, Status::Done | Status::Blocked))
            && has_proposal
            && (blocked_proposal_approval || ticket.approval.is_none());
        if can_auto_approve {
            // Defer approval while a step session is still running: the
            // approval event advances `updated_at`, which would make later
            // passes mistake this live session for a finished step and
            // queue duplicate work. Checking this before the setting read
            // also keeps in-flight tickets from touching the setting.
            if services.auto_approval_step_in_flight(&ticket).await? {
                debug!(
                    ticket = %ticket.id,
                    "deferring automatic proposal approval: a step session is in flight"
                );
            } else if services.auto_approve_enabled_raw().await? {
                // The setting is read inside the binding lock so a toggle
                // cannot race the pass.
                let mut changed = false;
                if ticket.approval.is_none() {
                    ticket.approve_proposal_automatically();
                    changed = true;
                }
                if blocked_proposal_approval {
                    // Resume a blocked proposal-approval ticket whenever the
                    // active-ticket window has spare capacity (active_window_ids
                    // holds every unfinished non-blocked ticket when its length
                    // is below the limit). Approval itself is still persisted
                    // while capacity is full; the resume happens on a later
                    // pass once a slot frees.
                    if active_window_ids.len() < services.active_ticket_limit {
                        if let Err(error) = resume(&mut ticket, Actor::system()) {
                            warn!(
                                ticket = %ticket.id,
                                "resuming an auto-approved blocked ticket failed: {error}"
                            );
                            continue;
                        }
                        changed = true;
                        active_window_ids.insert(ticket.id);
                    }
                    if changed
                        && let Err(error) = services.save_and_publish_locked(&mut ticket).await
                    {
                        warn!(
                            ticket = %ticket.id,
                            "auto-approving the proposal during reconcile failed: {error}"
                        );
                    }
                    // The resumed status's trigger was published by the save;
                    // skip the rest of this pass so it is not published twice.
                    // A ticket still blocked for lack of capacity stays out of
                    // the rest of the pass too.
                    continue;
                }
                if changed && let Err(error) = services.save_and_publish_locked(&mut ticket).await {
                    warn!(
                        ticket = %ticket.id,
                        "auto-approving the proposal during reconcile failed: {error}"
                    );
                }
            }
        }
        if matches!(ticket.status, Status::Done | Status::Blocked) {
            continue;
        }
        // A Ready step still in flight owns the ticket's inputs: the runner
        // saves the ticket only at step end, so a session opened after the
        // ticket's last save means the active agent has not reported back.
        // Refreshing from disk here would save the ticket and advance
        // `updated_at` past the session's `opened_at`, making the live step
        // look finished and resetting the reconcile throttle — which would
        // publish duplicate remediation triggers mid-step. Defer the whole
        // ticket pass until the step saves the ticket normally.
        if ticket.status == Status::Ready {
            let sessions = services
                .session_store
                .list_session_records_for_ticket(ticket.id)
                .await?;
            let in_flight = [ActorRole::Implementer, ActorRole::Gatekeeper]
                .into_iter()
                .find(|role| step_is_in_flight(*role, ticket.updated_at, sessions.clone()));
            if let Some(role) = in_flight {
                debug!(
                    ticket = %ticket.id,
                    %role,
                    "ready step session is in flight; deferring the ticket pass"
                );
                continue;
            }
        }
        // A refused ready gate can recover when the linked change's on-disk
        // ready inputs are corrected (for example a fixed verification plan):
        // refresh from disk before the refused-gate wait check so the
        // refreshed ticket is judged on its current inputs.
        if ticket.status == Status::Ready
            && ticket
                .latest_gate_result(GateKind::DefinitionOfReady)
                .is_some_and(|result| !result.approved)
        {
            match services.refresh_ready_inputs_locked(ticket.id).await {
                Ok(Some(refreshed)) => ticket = refreshed,
                Ok(None) => {}
                Err(error) => {
                    warn!(
                        ticket = %ticket.id,
                        "refreshing the ticket's ready inputs failed: {error}"
                    );
                }
            }
        }
        if let Some(next) = ticket.status.next_status()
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
                match services.attach_drafted_proposal_locked(ticket.id).await {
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
            // Bounded ready remediation (design D4): a Ready ticket whose
            // proposal is already human-approved and whose refreshed DoR
            // inputs still do not satisfy the gate would otherwise wait
            // forever because no agent was asked to repair the change's
            // verification plan/preflight. Publish a Gatekeeper trigger for
            // the same Ready status under the ordinary reconcile guards;
            // an unapproved ticket stays on the proposal-approval escalation
            // path below.
            if gate == GateKind::DefinitionOfReady
                && ticket.status == Status::Ready
                && ticket.approval.is_some()
            {
                let published = publish_gatekeeper_remediation(
                    services,
                    &ticket,
                    &mut pending_by_role,
                    interval,
                    now,
                )
                .await?;
                if published {
                    debug!(
                        ticket = %ticket.id,
                        %gate,
                        "gatekeeper remediation triggered for the refused Definition of Ready"
                    );
                } else {
                    debug!(
                        ticket = %ticket.id,
                        %gate,
                        "gate refused; gatekeeper remediation skipped by reconcile guards"
                    );
                }
                continue;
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
            services
                .session_store
                .list_session_records_for_ticket(ticket.id)
                .await?,
        );
        if step_in_flight {
            debug!(ticket = %ticket.id, %role, "step session is in flight; the trigger waits");
            continue;
        }
        let throttle = services.registry.reconcile_throttle();
        if !throttle.is_due(ticket.id, ticket.status, ticket.updated_at, now, interval) {
            debug!(
                ticket = %ticket.id,
                status = %ticket.status,
                "reconcile backoff not due; skipping the trigger"
            );
            continue;
        }
        if let Some(pending) = pending_by_role.as_mut() {
            let role_pending = pending.entry(role).or_insert(0);
            if *role_pending >= RECONCILE_ROLE_PENDING_LIMIT {
                debug!(
                    ticket = %ticket.id,
                    %role,
                    pending = *role_pending,
                    "role pending backlog at limit; skipping the trigger"
                );
                continue;
            }
        }
        if let Err(error) = services
            .ensure_ticket_project_bootstrapped_locked(&ticket)
            .await
        {
            warn!(
                ticket = %ticket.id,
                "project bootstrap refused the work trigger: {error}"
            );
            continue;
        }
        debug!(ticket = %ticket.id, status = %ticket.status, "re-deriving the work trigger");
        services.publish_status_trigger(&ticket).await;
        if let Some(pending) = pending_by_role.as_mut() {
            *pending.entry(role).or_insert(0) += 1;
        }
        throttle.record_publish(ticket.id, ticket.status, ticket.updated_at, now);
    }
    if let Err(error) = services.auto_promote_prd_discoveries().await {
        warn!(%error, "auto-promoting verified PRD discoveries failed");
    }
    Ok(())
}

/// Publishes a bounded gatekeeper remediation trigger for a Ready ticket whose
/// Definition of Ready remains refused despite a recorded human approval
/// (design D4). Applies the same in-flight, throttle, pending-backlog, and
/// bootstrap guards as the normal reconcile path, and counts the publication
/// toward the same per-status throttle and pending cap. Returns whether a
/// trigger was published.
async fn publish_gatekeeper_remediation(
    services: &AppServices,
    ticket: &Ticket,
    pending_by_role: &mut Option<HashMap<ActorRole, u64>>,
    interval: chrono::Duration,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<bool, unicron_core::StorageError> {
    let role = ActorRole::Gatekeeper;
    let step_in_flight = step_is_in_flight(
        role,
        ticket.updated_at,
        services
            .session_store
            .list_session_records_for_ticket(ticket.id)
            .await?,
    );
    if step_in_flight {
        debug!(ticket = %ticket.id, %role, "remediation session is in flight; the trigger waits");
        return Ok(false);
    }
    let throttle = services.registry.reconcile_throttle();
    if !throttle.is_due(ticket.id, Status::Ready, ticket.updated_at, now, interval) {
        debug!(
            ticket = %ticket.id,
            status = %ticket.status,
            %role,
            "remediation backoff not due; skipping the trigger"
        );
        return Ok(false);
    }
    if let Some(pending) = pending_by_role.as_ref() {
        let role_pending = pending.get(&role).copied().unwrap_or(0);
        if role_pending >= RECONCILE_ROLE_PENDING_LIMIT {
            debug!(
                ticket = %ticket.id,
                %role,
                pending = role_pending,
                "role pending backlog at limit; skipping the remediation trigger"
            );
            return Ok(false);
        }
    }
    if let Err(error) = services
        .ensure_ticket_project_bootstrapped_locked(ticket)
        .await
    {
        warn!(
            ticket = %ticket.id,
            "project bootstrap refused the remediation trigger: {error}"
        );
        return Ok(false);
    }
    let Some(sink) = services.triggers.as_ref() else {
        return Ok(false);
    };
    let mut trigger = WorkTrigger::for_status(ticket.id, Status::Ready);
    trigger.role = Some(role);
    sink.publish_trigger(trigger);
    if let Some(pending) = pending_by_role.as_mut() {
        *pending.entry(role).or_insert(0) += 1;
    }
    throttle.record_publish(ticket.id, Status::Ready, ticket.updated_at, now);
    info!(
        ticket = %ticket.id,
        %role,
        "gatekeeper remediation triggered for refused Definition of Ready"
    );
    Ok(true)
}

/// Builds the initial per-role pending count from broker consumer metrics.
/// Consumer role strings use the same snake_case spellings as [`ActorRole`].
fn initial_role_pending(metrics: &QueueMetrics) -> HashMap<ActorRole, u64> {
    let mut pending = HashMap::new();
    for consumer in &metrics.consumers {
        if let Ok(role) = consumer.role.parse::<ActorRole>() {
            *pending.entry(role).or_insert(0) += consumer.pending;
        }
    }
    pending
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
mod lifecycle_activity_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct CheckWorkingLifecycle {
        registry: SessionRegistry,
        during: Arc<AtomicBool>,
    }

    impl ProjectLifecycle for CheckWorkingLifecycle {
        fn finalize_done<'a>(
            &'a self,
            ticket: &'a Ticket,
            _project_root: &'a Path,
        ) -> BoxFuture<'a, Result<LifecycleReport, String>> {
            self.during.store(
                self.registry.is_ticket_working(&ticket.id),
                Ordering::SeqCst,
            );
            Box::pin(async { Ok(LifecycleReport::completed("demo-change")) })
        }
    }

    #[tokio::test]
    async fn lifecycle_finalization_marks_ticket_working_and_clears_afterward() {
        let registry = SessionRegistry::new();
        let fanout = InMemoryFanout::shared(16);
        let mut rx = fanout.subscribe();
        let during = Arc::new(AtomicBool::new(false));
        let lifecycle = ActivityTrackingLifecycle {
            inner: Arc::new(CheckWorkingLifecycle {
                registry: registry.clone(),
                during: Arc::clone(&during),
            }),
            registry: registry.clone(),
            fanout: fanout.clone(),
        };
        let ticket = Ticket::new("lifecycle indicator");
        let ticket_id = ticket.id;

        let report = lifecycle
            .finalize_done(&ticket, Path::new("/tmp"))
            .await
            .expect("lifecycle result");
        assert!(report.completed);
        assert!(
            during.load(Ordering::SeqCst),
            "ticket must be marked working while finalize_done runs"
        );
        assert!(
            !registry.is_ticket_working(&ticket_id),
            "ticket working flag must clear after lifecycle finalization"
        );
        let mut refreshes = 0;
        while let Ok(BoardEvent::Refresh) = rx.try_recv() {
            refreshes += 1;
        }
        assert_eq!(refreshes, 2, "start and finish each announce a refresh");
    }

    struct CheckpointLifecycle {
        registry: SessionRegistry,
        during: Arc<AtomicBool>,
    }

    impl ProjectLifecycle for CheckpointLifecycle {
        fn finalize_done<'a>(
            &'a self,
            _ticket: &'a Ticket,
            _project_root: &'a Path,
        ) -> BoxFuture<'a, Result<LifecycleReport, String>> {
            Box::pin(async { Err("checkpoint test must not finalize".to_string()) })
        }

        fn checkpoint_implementation<'a>(
            &'a self,
            ticket: &'a Ticket,
            _project_root: &'a Path,
        ) -> BoxFuture<'a, Result<(), String>> {
            self.during.store(
                self.registry.is_ticket_working(&ticket.id),
                Ordering::SeqCst,
            );
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn checkpoint_delegates_without_marking_ticket_working() {
        let registry = SessionRegistry::new();
        let fanout = InMemoryFanout::shared(16);
        let mut rx = fanout.subscribe();
        let during = Arc::new(AtomicBool::new(false));
        let inner = Arc::new(CheckpointLifecycle {
            registry: registry.clone(),
            during: Arc::clone(&during),
        });
        let lifecycle = ActivityTrackingLifecycle {
            inner,
            registry: registry.clone(),
            fanout,
        };
        let ticket = Ticket::new("checkpoint indicator");
        let ticket_id = ticket.id;

        lifecycle
            .checkpoint_implementation(&ticket, Path::new("/tmp"))
            .await
            .expect("checkpoint result");
        assert!(
            !during.load(Ordering::SeqCst),
            "checkpoint must not mark the ticket working"
        );
        assert!(
            !registry.is_ticket_working(&ticket_id),
            "checkpoint leaves the ticket working flag clear"
        );
        assert!(
            matches!(
                rx.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ),
            "checkpoint must not announce a lifecycle board refresh"
        );
    }
}

#[cfg(test)]
mod reconcile_in_flight {
    use super::*;
    use unicron_core::ports::{SessionHandle, StoredSession};

    fn session(
        role: ActorRole,
        opened_at: chrono::DateTime<chrono::Utc>,
        last_step_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> StoredSession {
        StoredSession {
            handle: SessionHandle {
                session_id: "ses_test".to_string(),
                ticket_id: TicketId::nil(),
                role,
                model: None,
                opened_at,
            },
            closed: false,
            closed_at: None,
            closing: false,
            closing_phase: None,
            last_step_at,
            directory: None,
            current_role: None,
            role_history: Vec::new(),
        }
    }

    fn handle(role: ActorRole, opened_at: chrono::DateTime<chrono::Utc>) -> StoredSession {
        session(role, opened_at, None)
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

    #[test]
    fn step_marker_overrides_the_legacy_opened_at_fallback() {
        let now = chrono::Utc::now();
        let last_save = now - chrono::Duration::minutes(1);
        // Opened long before the last save, but a later step marker started
        // after it: the step is in flight.
        let reused = session(
            ActorRole::Planner,
            now - chrono::Duration::minutes(30),
            Some(now - chrono::Duration::seconds(5)),
        );
        assert!(step_is_in_flight(
            ActorRole::Planner,
            last_save,
            vec![reused]
        ));
        // Opened before the last save and marker is even older: finished.
        let finished = session(
            ActorRole::Planner,
            now - chrono::Duration::minutes(30),
            Some(now - chrono::Duration::minutes(5)),
        );
        assert!(!step_is_in_flight(
            ActorRole::Planner,
            last_save,
            vec![finished]
        ));
        // Opened after the last save but its claimed marker is before it:
        // the marker decides (for example a ticketed session opened early).
        let marker_old = session(
            ActorRole::Planner,
            now - chrono::Duration::seconds(10),
            Some(now - chrono::Duration::minutes(5)),
        );
        assert!(!step_is_in_flight(
            ActorRole::Planner,
            last_save,
            vec![marker_old]
        ));
    }

    #[test]
    fn closed_and_closing_sessions_never_hold_the_trigger() {
        let now = chrono::Utc::now();
        let last_save = now - chrono::Duration::minutes(10);
        let mut closed = session(
            ActorRole::Planner,
            now - chrono::Duration::minutes(5),
            Some(now - chrono::Duration::seconds(5)),
        );
        closed.closed = true;
        let mut closing = session(
            ActorRole::Implementer,
            now - chrono::Duration::minutes(5),
            Some(now - chrono::Duration::seconds(5)),
        );
        closing.closing = true;
        assert!(!step_is_in_flight(
            ActorRole::Planner,
            last_save,
            vec![closed]
        ));
        assert!(!step_is_in_flight(
            ActorRole::Implementer,
            last_save,
            vec![closing]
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
    /// failed final-status step (status-governing-agents D4) and the
    /// escalation engine bounds the retries — re-deriving is how the loop
    /// reaches the threshold instead of stalling silently.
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

    #[test]
    fn gate_boundaries_follow_the_lifecycle_chain() {
        use unicron_core::machine::gate_for;

        assert_eq!(Status::Idea.next_status(), Some(Status::UxResearcher));
        assert_eq!(
            gate_for(Status::Idea, Status::UxResearcher),
            Some(GateKind::Proposal)
        );
        assert_eq!(Status::Ready.next_status(), Some(Status::Implementing));
        assert_eq!(
            gate_for(Status::Ready, Status::Implementing),
            Some(GateKind::DefinitionOfReady)
        );
        assert_eq!(
            Status::PrivacyComplianceEngineer.next_status(),
            Some(Status::Done)
        );
        assert_eq!(
            gate_for(Status::PrivacyComplianceEngineer, Status::Done),
            Some(GateKind::DefinitionOfDone)
        );
        // Terminal and blocked statuses never route or advance.
        assert_eq!(Status::Blocked.next_status(), None);
        assert_eq!(Status::Done.next_status(), None);
        assert_eq!(Status::Blocked.default_role(), None);
        assert_eq!(Status::Done.default_role(), None);

        let mut idea = Ticket::new("no draft");
        let refusal = unicron_core::advance(
            &mut idea,
            Status::UxResearcher,
            unicron_core::Actor::system(),
            &unicron_core::RuleBasedGateDecider,
        )
        .expect_err("proposal gate refuses leaving idea");
        assert!(matches!(
            refusal,
            unicron_core::TransitionError::GateRefused {
                gate: GateKind::Proposal,
                ..
            }
        ));
        let mut privacy = Ticket::new("not done");
        privacy.status = Status::PrivacyComplianceEngineer;
        let refusal = unicron_core::advance(
            &mut privacy,
            Status::Done,
            unicron_core::Actor::system(),
            &unicron_core::RuleBasedGateDecider,
        )
        .expect_err("done gate refuses without inputs");
        assert!(matches!(
            refusal,
            unicron_core::TransitionError::GateRefused {
                gate: GateKind::DefinitionOfDone,
                ..
            }
        ));
        // A refused final DoD never waits; re-deriving is how escalation
        // bounds the retries.
        assert!(!refused_gate_waits(
            GateKind::DefinitionOfDone,
            &privacy,
            &refused(GateKind::DefinitionOfDone)
        ));
    }
}

/// Regression coverage for the reconcile auto-approval safety net's
/// eligibility gate: tickets that cannot need automatic approval must not
/// read the factory-state setting while holding the binding lock.
#[cfg(test)]
mod reconcile_auto_approval_reads {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::bootstrap::{BootstrapError, BootstrapReport, ProjectBootstrapper};
    use crate::state::{FactoryStateRecords, SessionLedger};
    use unicron_core::memory::{
        InMemoryEscalationStore, InMemoryFactoryStateStore, InMemorySessionGateway,
        InMemorySessionStore, InMemoryTicketRepository, InMemoryTranscriptStore,
    };
    use unicron_core::ticket::AUTO_APPROVAL_IDENTITY;
    use unicron_core::{Escalation, SessionHandle};

    #[derive(Default)]
    struct TestBootstrap;

    impl ProjectBootstrapper for TestBootstrap {
        fn ensure<'a>(
            &'a self,
            _project: &'a std::path::Path,
        ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
            Box::pin(async { Ok(BootstrapReport::default()) })
        }
    }

    #[derive(Default)]
    struct RecordingSink(std::sync::Mutex<Vec<WorkTrigger>>);

    impl RecordingSink {
        fn triggers(&self) -> Vec<WorkTrigger> {
            self.0.lock().unwrap().clone()
        }
    }

    impl TriggerSink for RecordingSink {
        fn publish_trigger(&self, trigger: WorkTrigger) {
            self.0.lock().unwrap().push(trigger);
        }
    }

    struct CountingFactoryState {
        inner: InMemoryFactoryStateStore,
        setting_reads: Arc<AtomicUsize>,
    }

    impl FactoryStateRecords for CountingFactoryState {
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
                self.setting_reads.fetch_add(1, Ordering::SeqCst);
                unicron_core::ports::FactoryStateStore::get_auto_approve_proposals(&self.inner)
                    .await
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

    async fn services(project: &std::path::Path) -> (AppServices, Arc<AtomicUsize>) {
        let inner = InMemoryFactoryStateStore::new();
        unicron_core::ports::FactoryStateStore::set_auto_approve_proposals(&inner, true)
            .await
            .unwrap();
        let setting_reads = Arc::new(AtomicUsize::new(0));
        let factory_state = Arc::new(CountingFactoryState {
            inner,
            setting_reads: setting_reads.clone(),
        });
        let services = AppServices {
            tickets: Arc::new(InMemoryTicketRepository::new()),
            sessions: Arc::new(InMemorySessionGateway::new()),
            session_store: Arc::new(InMemorySessionStore::new()),
            transcripts: Arc::new(InMemoryTranscriptStore::new()),
            escalations: Arc::new(InMemoryEscalationStore::new()),
            factory_state,
            fanout: InMemoryFanout::shared(64),
            client: Arc::new(
                OpenCodeClient::new("http://127.0.0.1:1")
                    .expect("client with unreachable endpoint"),
            ),
            registry: SessionRegistry::new(),
            project: ProjectHandle::new(Some(project.to_path_buf())),
            boot_binding: Some(project.to_path_buf()),
            binding_lock: Default::default(),
            projects_root: None,
            triggers: None,
            project_bootstrapper: Arc::new(TestBootstrap),
            bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
            prd_proof_verifier: Some(Arc::new(crate::prd::StructuralPrdProofVerifier)),
            best_practices_library: None,
            active_ticket_limit: 3,
            terminal_env_override: Some(false),
            terminal_allowed_hosts: Vec::new(),
            host_tools: Arc::new(crate::hosttools::DirectHostToolBackend::new()),
            human_actions: Default::default(),
        };
        (services, setting_reads)
    }

    fn stamped(mut ticket: Ticket, project: &std::path::Path) -> Ticket {
        ticket.project = Some(project.to_string_lossy().into_owned());
        ticket
    }

    async fn stored(services: &AppServices, id: TicketId) -> Ticket {
        services
            .tickets
            .get(id)
            .await
            .unwrap()
            .expect("ticket stored")
    }

    #[tokio::test]
    async fn ineligible_tickets_skip_the_auto_approval_setting_read() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        let (services, setting_reads) = services(project).await;

        let mut done = stamped(
            Ticket::for_openspec_change("Done ticket", "done-change", "proposal"),
            project,
        );
        done.status = Status::Done;
        let done_id = done.id;
        services.tickets.save(&mut done).await.unwrap();

        let mut approved = stamped(
            Ticket::for_openspec_change("Already approved", "approved-change", "proposal"),
            project,
        );
        approved.approve_proposal("dashboard");
        let approved_id = approved.id;
        services.tickets.save(&mut approved).await.unwrap();

        let mut no_proposal = stamped(Ticket::new("No proposal"), project);
        let no_proposal_id = no_proposal.id;
        services.tickets.save(&mut no_proposal).await.unwrap();

        let mut blocked_other = stamped(Ticket::new("Blocked outside proposal approval"), project);
        unicron_core::escalate(
            &mut blocked_other,
            Escalation::new(EscalationCase::FailingTests, "tests keep failing"),
            Actor::human("dashboard"),
        )
        .unwrap();
        let blocked_other_id = blocked_other.id;
        services.tickets.save(&mut blocked_other).await.unwrap();

        let mut in_flight = stamped(
            Ticket::for_openspec_change("In-flight ticket", "inflight-change", "proposal"),
            project,
        );
        let old_updated = chrono::Utc::now() - chrono::Duration::minutes(10);
        in_flight.updated_at = old_updated;
        let in_flight_id = in_flight.id;
        services.tickets.save(&mut in_flight).await.unwrap();
        SessionLedger::record_opened(
            services.session_store.as_ref(),
            &SessionHandle {
                session_id: "gatekeeper-in-flight".to_string(),
                ticket_id: in_flight_id,
                role: ActorRole::Gatekeeper,
                model: None,
                opened_at: chrono::Utc::now() - chrono::Duration::minutes(5),
            },
        )
        .await
        .unwrap();

        reconcile_once(&services, Duration::from_secs(60))
            .await
            .unwrap();

        assert_eq!(
            setting_reads.load(Ordering::SeqCst),
            0,
            "tickets that cannot need automatic approval must not read the setting"
        );
        assert!(stored(&services, done_id).await.approval.is_none());
        assert!(stored(&services, approved_id).await.approval.is_some());
        assert!(stored(&services, no_proposal_id).await.approval.is_none());
        assert_eq!(
            stored(&services, blocked_other_id).await.status,
            Status::Blocked
        );
        let in_flight_stored = stored(&services, in_flight_id).await;
        assert!(in_flight_stored.approval.is_none());
        assert_eq!(in_flight_stored.updated_at, old_updated);
    }

    /// Regression for the runner/mirror race: the runner persists the opened
    /// session through [`ServerTranscriptFinalizer::record_opened`] before
    /// releasing work admission, while the async transcript mirror's
    /// `session.created` binding is still delayed. Auto-approval must defer
    /// (no `updated_at` advance, no trigger) until the step's end-of-step save
    /// moves `updated_at` past the session, then resume.
    #[tokio::test]
    async fn runner_recorded_session_defers_auto_approval_until_step_completes() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        let (mut services, _) = services(project).await;
        let triggers = Arc::new(RecordingSink::default());
        services.triggers = Some(triggers.clone());

        let mut pending = stamped(
            Ticket::for_openspec_change(
                "Runner in-flight ticket",
                "runner-inflight-change",
                "proposal",
            ),
            project,
        );
        let old_updated = chrono::Utc::now() - chrono::Duration::minutes(10);
        pending.updated_at = old_updated;
        let pending_id = pending.id;
        services.tickets.save(&mut pending).await.unwrap();

        let finalizer = ServerTranscriptFinalizer {
            services: services.clone(),
        };
        let handle = SessionHandle {
            session_id: "gatekeeper-runner-in-flight".to_string(),
            ticket_id: pending_id,
            role: ActorRole::Gatekeeper,
            model: None,
            opened_at: chrono::Utc::now() - chrono::Duration::seconds(1),
        };
        finalizer.record_opened(&handle).await.unwrap();
        // The mirror later binds the same session asynchronously; the
        // identical binding is idempotent and must not reopen the race.
        SessionLedger::record_opened(services.session_store.as_ref(), &handle)
            .await
            .unwrap();

        reconcile_once(&services, Duration::ZERO).await.unwrap();
        let stored_ticket = stored(&services, pending_id).await;
        assert!(
            stored_ticket.approval.is_none(),
            "auto-approval must defer while the recorded session is in flight"
        );
        assert_eq!(
            stored_ticket.updated_at, old_updated,
            "deferred approval must not advance updated_at"
        );
        assert!(
            triggers.triggers().is_empty(),
            "no duplicate work trigger while the session is in flight"
        );

        // The runner's end-of-step save advances updated_at past the session;
        // auto-approval and work re-derivation resume on later passes.
        let mut finished = stored_ticket;
        finished.updated_at = chrono::Utc::now();
        services.tickets.save(&mut finished).await.unwrap();
        reconcile_once(&services, Duration::ZERO).await.unwrap();
        let approved = stored(&services, pending_id).await;
        assert!(
            approved.approval.is_some(),
            "auto-approval resumes once the step has completed"
        );
        reconcile_once(&services, Duration::ZERO).await.unwrap();
        assert!(
            triggers
                .triggers()
                .iter()
                .any(|trigger| trigger.ticket_id == pending_id),
            "the approved ticket's work trigger is republished, got {:?}",
            triggers.triggers()
        );
    }

    #[tokio::test]
    async fn eligible_tickets_read_the_setting_and_approve_and_resume() {
        // Pending ticket scenario.
        {
            let dir = tempfile::tempdir().unwrap();
            let project = dir.path();
            let (services, setting_reads) = services(project).await;
            let mut pending = stamped(
                Ticket::for_openspec_change("Pending ticket", "pending-change", "proposal"),
                project,
            );
            let pending_id = pending.id;
            services.tickets.save(&mut pending).await.unwrap();

            reconcile_once(&services, Duration::from_secs(60))
                .await
                .unwrap();

            assert_eq!(
                setting_reads.load(Ordering::SeqCst),
                1,
                "one eligible ticket reads the setting once per pass"
            );
            let pending_stored = stored(&services, pending_id).await;
            assert_eq!(pending_stored.status, Status::Proposed);
            assert_eq!(
                pending_stored
                    .approval
                    .as_ref()
                    .expect("pending approved")
                    .approved_by,
                AUTO_APPROVAL_IDENTITY
            );
        }

        // Blocked proposal-approval scenario (separate project so strict
        // execution order admits it as the earliest unfinished ticket).
        {
            let dir = tempfile::tempdir().unwrap();
            let project = dir.path();
            let (services, setting_reads) = services(project).await;
            let mut blocked = stamped(
                Ticket::for_openspec_change("Blocked ticket", "blocked-change", "proposal"),
                project,
            );
            unicron_core::escalate(
                &mut blocked,
                Escalation::new(EscalationCase::ProposalApproval, "proposal awaits approval"),
                Actor::human("dashboard"),
            )
            .unwrap();
            let blocked_id = blocked.id;
            services.tickets.save(&mut blocked).await.unwrap();

            reconcile_once(&services, Duration::from_secs(60))
                .await
                .unwrap();

            assert_eq!(
                setting_reads.load(Ordering::SeqCst),
                1,
                "one eligible ticket reads the setting once per pass"
            );
            let blocked_stored = stored(&services, blocked_id).await;
            assert_eq!(blocked_stored.status, Status::Proposed);
            assert!(blocked_stored.blocked.is_none());
            assert_eq!(
                blocked_stored
                    .approval
                    .as_ref()
                    .expect("blocked approved")
                    .approved_by,
                AUTO_APPROVAL_IDENTITY
            );
        }
    }
}

/// The boot-resolution tiers (design D2), unit-tested without Postgres: the
/// persisted lookup is injected as a future.
#[cfg(test)]
mod resolve_binding_tiers {
    use super::*;
    use unicron_config::{ConfigSources, ProjectConfig, ProjectsConfig};

    async fn no_persisted() -> Result<Option<String>, unicron_core::StorageError> {
        Ok(None)
    }

    /// A boot with no `unicron.toml` (`Config::fallback`): the path is
    /// populated and the source is `Builtin` — the fallback tier binds it,
    /// restoring the pre-change behavior (the cwd was the factory project)
    /// that a File-only check silently dropped.
    #[tokio::test]
    async fn the_no_config_fallback_binds_the_populated_path() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            project: ProjectConfig {
                path: Some(dir.path().to_path_buf()),
            },
            config_dir: Some(dir.path().to_path_buf()),
            ..Config::default()
        };
        assert_eq!(
            resolve_binding(&config, no_persisted()).await,
            Some(dir.path().to_path_buf())
        );
    }

    /// A root-only config (`[projects] root`, no `[project] path`, source
    /// `Builtin`) binds nothing: `project_path()` falls back to the config
    /// directory, and the raw path-presence guard keeps that from silently
    /// binding — the create-project flow is the path forward (design D1/D2).
    #[tokio::test]
    async fn a_root_only_config_binds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            projects: ProjectsConfig {
                root: Some(dir.path().to_path_buf()),
            },
            config_dir: Some(dir.path().to_path_buf()),
            ..Config::default()
        };
        // The guard's point: `project_path()` would hand back the config
        // directory here.
        assert_eq!(config.project_path().as_path(), dir.path());
        assert_eq!(resolve_binding(&config, no_persisted()).await, None);
    }

    /// A `[project] path` from `unicron.toml` still binds (the file tier,
    /// unchanged by the fallback addition).
    #[tokio::test]
    async fn a_file_backed_path_binds() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            project: ProjectConfig {
                path: Some(dir.path().to_path_buf()),
            },
            config_dir: Some(dir.path().to_path_buf()),
            sources: ConfigSources {
                project: ValueSource::File,
                ..ConfigSources::default()
            },
            ..Config::default()
        };
        assert_eq!(
            resolve_binding(&config, no_persisted()).await,
            Some(dir.path().to_path_buf())
        );
    }

    /// The persisted tier still outranks the fallback: a boot without
    /// `unicron.toml` re-binds the project the instance was last bound to
    /// (design D2), not the fallback's cwd.
    #[tokio::test]
    async fn a_persisted_binding_outranks_the_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let persisted = dir.path().join("alpha");
        // The persisted tier ignores bindings whose directory vanished.
        std::fs::create_dir_all(&persisted).unwrap();
        let config = Config {
            project: ProjectConfig {
                path: Some(dir.path().to_path_buf()),
            },
            config_dir: Some(dir.path().to_path_buf()),
            ..Config::default()
        };
        let lookup = async {
            Ok::<Option<String>, unicron_core::StorageError>(Some(
                persisted.to_string_lossy().into_owned(),
            ))
        };
        assert_eq!(resolve_binding(&config, lookup).await, Some(persisted));
    }
}

#[cfg(test)]
mod host_bridge_probe_tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn unreachable_unix_bridge_probe_names_the_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("missing.sock");
        let backend = crate::hosttools::UnixHostToolBackend::new(socket.clone());
        let error = probe_configured_host_bridge(&backend)
            .await
            .expect_err("missing bridge must be reported");
        assert!(
            error.contains(&socket.display().to_string()),
            "probe error must name the configured endpoint: {error}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn live_direct_backend_probe_succeeds() {
        let backend = crate::hosttools::DirectHostToolBackend::new();
        probe_configured_host_bridge(&backend)
            .await
            .expect("in-process backend must answer a probe");
    }

    #[test]
    fn startup_warning_always_names_the_configured_endpoint() {
        for error in [
            "host tool bridge probe timed out after 2s",
            "host tool bridge request unauthorized: missing or invalid token",
        ] {
            let warning = host_bridge_unreachable_warning("tcp://127.0.0.1:7890", error);
            assert!(warning.contains("tcp://127.0.0.1:7890"), "{warning}");
            assert!(warning.contains("unicron up"), "{warning}");
            assert!(warning.contains(error), "{warning}");
        }
    }
}

#[cfg(test)]
mod host_tool_provisioner_tests {
    use super::*;
    use crate::hosttools::{HostInstallResult, HostProbe, HostRunResult, HostToolBackend};

    struct FakeHostToolBackend {
        probe: Result<HostProbe, String>,
    }

    impl FakeHostToolBackend {
        fn new(probe: Result<HostProbe, String>) -> Self {
            Self { probe }
        }
    }

    impl HostToolBackend for FakeHostToolBackend {
        fn probe<'a>(&'a self, _tool: &'a str) -> BoxFuture<'a, Result<HostProbe, String>> {
            let result = self.probe.clone();
            Box::pin(async move { result })
        }

        fn run<'a>(
            &'a self,
            _tool: &'a str,
            _args: Vec<String>,
            _cwd: PathBuf,
        ) -> BoxFuture<'a, Result<HostRunResult, String>> {
            Box::pin(async move { Err("unused run".to_string()) })
        }

        fn install<'a>(
            &'a self,
            _tool: &'a str,
            _password: Option<&'a str>,
        ) -> BoxFuture<'a, Result<HostInstallResult, String>> {
            Box::pin(async move { Err("unused install".to_string()) })
        }
    }

    #[tokio::test]
    async fn unsupported_package_mapping_becomes_manual_required() {
        let guidance = "unsupported host tool `ripgrep`: no known package mapping for package \
             manager `apt-get`; install `ripgrep` manually or provide it on the host PATH";
        let backend = Arc::new(FakeHostToolBackend::new(Err(guidance.to_string())));
        let provisioner = ServerHostToolProvisioner { backend };
        let outcome = provisioner
            .request_tool_install("ripgrep")
            .await
            .expect("manual guidance is an outcome, not an error");
        assert_eq!(
            outcome,
            HostToolInstallOutcome::ManualRequired {
                tool: "ripgrep".to_string(),
                guidance: guidance.to_string(),
            }
        );
    }

    #[tokio::test]
    async fn transport_and_other_probe_errors_stay_errors() {
        for error in [
            "failed to connect to host tool bridge socket `/run/unicron-host-tools/bridge.sock`: connection refused",
            "invalid host tool name `Rust`: language names are not executables",
            "host tool bridge request unauthorized: missing or invalid token",
        ] {
            let backend = Arc::new(FakeHostToolBackend::new(Err(error.to_string())));
            let provisioner = ServerHostToolProvisioner { backend };
            let result = provisioner.request_tool_install("ripgrep").await;
            assert_eq!(result, Err(error.to_string()));
        }
    }

    #[tokio::test]
    async fn available_probe_still_resolves_as_already_available() {
        let backend = Arc::new(FakeHostToolBackend::new(Ok(HostProbe {
            tool: "zip".to_string(),
            available: true,
            path: Some("/usr/bin/zip".to_string()),
            plan: None,
            path_maps: None,
        })));
        let provisioner = ServerHostToolProvisioner { backend };
        let outcome = provisioner.request_tool_install("zip").await.unwrap();
        assert_eq!(outcome, HostToolInstallOutcome::AlreadyAvailable);
    }
}
