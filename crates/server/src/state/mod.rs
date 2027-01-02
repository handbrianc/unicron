//! Application state: the core ports plus the board's shared domain actions.
//!
//! The server is wired against the **in-memory** ports behind the trait
//! objects here (the real Postgres stack arrives with the persistence change);
//! swapping backends is a one-constructor change in
//! [`AppServices::in_memory`].
//!
//! Layout: [`ports`] (object-safe port mirrors), [`registry`] (the live
//! session registry), [`mapping`] (slug/DTO mapping helpers); this module
//! keeps [`AppServices`] and the request paths.

mod mapping;
mod ports;
mod registry;

pub use mapping::{case_slug, gate_slug, parse_case, parse_role, parse_status_slug, role_slug};
pub use ports::{
    AgentSessions, BoardTickets, EscalationRecords, FactoryStateRecords, SessionRecords,
    TranscriptRecords, TriggerSink,
};
pub use registry::{SessionEntry, SessionRegistry};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use unicron_config::{
    Config, DEFAULT_OPENCODE_USERNAME, ENV_OPENCODE_PASSWORD, ENV_OPENCODE_SERVER_PASSWORD,
    ENV_OPENCODE_USERNAME, SidecarLibrary, opencode::ENV_HUMAN_CREDENTIALS,
};
use unicron_core::memory::{
    InMemoryEscalationStore, InMemoryFactoryStateStore, InMemorySessionGateway,
    InMemorySessionStore, InMemoryTicketRepository, InMemoryTranscriptStore,
};
use unicron_core::ports::StoredSession;
use unicron_core::prd_discovery::{
    group_atomic_ideas, group_coverage_gaps, source_excerpt_for_group,
};
use unicron_core::{
    Actor, ActorRole, CreatedDiscoveryTicket, DocumentIntent, Escalation, EscalationCase, GateKind,
    GatewayError, HostToolInstallItem, Intake, MAX_PRD_PROMOTE_IDEAS, PRD_SOURCE_EXCERPT_MAX_CHARS,
    PrdDiscoveryManifest, PrdDiscoveryProofResult, PrdError, PrdFile, PrdSourceBinding,
    RuleBasedGateDecider, SessionHandle, SessionRequest, SourceDocument, Status, StorageError,
    Ticket, TicketId, TranscriptEntry, WorkTrigger, advance, coverage_gaps, discovery_dir,
    escalate, load_manifest, new_discovery_id, prepare_discovery, resolve_guideline_documents,
    resume, valid_discovery_id, write_discovery_source, write_manifest,
};
use unicron_opencode_client::{MessageListQuery, OpenCodeClient};

use crate::bootstrap::{
    BootstrapReport, SystemProjectBootstrapper, pending_project_creation,
    pending_project_marker_name, project_creation_step,
};
use crate::dto::{
    BoardData, BoardEvent, Doc, FileDiffDto, GateRefusalDto, MutationError,
    ProjectCreationProgress, ProjectData, SessionInfo, SettingsDto, TestResultsDto,
    TicketChangesDto, TicketDetail, TicketSummary, TranscriptData, compare_transcript_timestamps,
};
use crate::events::{EventFanout, InMemoryFanout};
use mapping::{
    best_practices_audit_records, blocked_info, fallback_transcript_messages, intake_info,
    intent_proof, next_free_change_id, slugify_title, store_entry, suite_result,
    supplemental_doc_names, ticket_context_entry, transcript_is_live, transcript_message,
    valid_change_id,
};

/// Object-safe session persistence mirror carrying persisted closure state
/// (a superset of the server `ports::SessionRecords` mirror). Kept here so
/// the server can read `closed`/`closed_at` without touching the pre-existing
/// port mirror module; blanket-implemented over every core `SessionStore`.
pub trait SessionLedger: Send + Sync {
    fn record_opened<'a>(
        &'a self,
        handle: &'a SessionHandle,
    ) -> BoxFuture<'a, Result<(), StorageError>>;
    fn record_opened_in<'a>(
        &'a self,
        handle: &'a SessionHandle,
        directory: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), StorageError>> {
        let _ = directory;
        self.record_opened(handle)
    }
    fn record_switch<'a>(
        &'a self,
        session_id: &'a str,
        role: ActorRole,
        model: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), StorageError>> {
        let _ = (session_id, role, model);
        Box::pin(async { Ok(()) })
    }
    fn latest_open_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Option<StoredSession>, StorageError>> {
        Box::pin(async move {
            let records = self.list_session_records_for_ticket(ticket_id).await?;
            Ok(records
                .into_iter()
                .filter(|record| !record.closed && !record.closing)
                .max_by(|left, right| {
                    (left.handle.opened_at, left.handle.session_id.as_str())
                        .cmp(&(right.handle.opened_at, right.handle.session_id.as_str()))
                }))
        })
    }
    fn record_closed<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<(), StorageError>>;
    fn mark_closing<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<(), StorageError>>;
    fn mark_remote_closed<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), StorageError>>;
    fn mark_step_started<'a>(
        &'a self,
        session_id: &'a str,
        at: chrono::DateTime<chrono::Utc>,
    ) -> BoxFuture<'a, Result<(), StorageError>>;
    fn latest_open_for_ticket_role(
        &self,
        ticket_id: TicketId,
        role: ActorRole,
    ) -> BoxFuture<'_, Result<Option<StoredSession>, StorageError>>;
    fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Vec<SessionHandle>, StorageError>>;
    fn list_session_records_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Vec<StoredSession>, StorageError>>;
}

impl<S: unicron_core::SessionStore> SessionLedger for S {
    fn record_opened<'a>(
        &'a self,
        handle: &'a SessionHandle,
    ) -> BoxFuture<'a, Result<(), StorageError>> {
        Box::pin(unicron_core::SessionStore::record_opened(self, handle))
    }

    fn record_opened_in<'a>(
        &'a self,
        handle: &'a SessionHandle,
        directory: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), StorageError>> {
        Box::pin(unicron_core::SessionStore::record_opened_in(
            self, handle, directory,
        ))
    }

    fn record_switch<'a>(
        &'a self,
        session_id: &'a str,
        role: ActorRole,
        model: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), StorageError>> {
        Box::pin(unicron_core::SessionStore::record_switch(
            self, session_id, role, model,
        ))
    }

    fn latest_open_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Option<StoredSession>, StorageError>> {
        Box::pin(unicron_core::SessionStore::latest_open_for_ticket(
            self, ticket_id,
        ))
    }

    fn record_closed<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<(), StorageError>> {
        Box::pin(unicron_core::SessionStore::record_closed(self, session_id))
    }
    fn mark_closing<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<(), StorageError>> {
        Box::pin(unicron_core::SessionStore::mark_closing(self, session_id))
    }
    fn mark_remote_closed<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), StorageError>> {
        Box::pin(unicron_core::SessionStore::mark_remote_closed(
            self, session_id,
        ))
    }

    fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Vec<SessionHandle>, StorageError>> {
        Box::pin(unicron_core::SessionStore::list_for_ticket(self, ticket_id))
    }

    fn mark_step_started<'a>(
        &'a self,
        session_id: &'a str,
        at: chrono::DateTime<chrono::Utc>,
    ) -> BoxFuture<'a, Result<(), StorageError>> {
        Box::pin(unicron_core::SessionStore::mark_step_started(
            self, session_id, at,
        ))
    }

    fn latest_open_for_ticket_role(
        &self,
        ticket_id: TicketId,
        role: ActorRole,
    ) -> BoxFuture<'_, Result<Option<StoredSession>, StorageError>> {
        Box::pin(unicron_core::SessionStore::latest_open_for_ticket_role(
            self, ticket_id, role,
        ))
    }

    fn list_session_records_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Vec<StoredSession>, StorageError>> {
        Box::pin(unicron_core::SessionStore::list_session_records_for_ticket(
            self, ticket_id,
        ))
    }
}

/// Session slots the in-memory fan-out buffers before dropping the oldest for
/// slow subscribers — one capacity for both stacks (the in-memory wiring and
/// the real server's broadcaster).
pub const FANOUT_CAPACITY: usize = 256;

/// Maximum candidates auto-promoted for one verified PRD discovery in one
/// automation pass (mirrors the 32-candidate promotion request cap).
pub const PRD_AUTO_PROMOTE_BATCH: usize = MAX_PRD_PROMOTE_IDEAS;

/// Low-water mark for unfinished tickets in the active project: automatic
/// promotion refills the next batch only while at most this many unfinished
/// tickets remain, keeping the board and queue bounded.
pub const PRD_AUTO_REFILL_BELOW: usize = 8;

/// The actor name recorded for every action a human takes from the dashboard
/// (advance, escalate, resume, approve) — the audit trail's spelling, agreed
/// by the API's approve default and the server functions.
pub const DASHBOARD_ACTOR: &str = "dashboard";

/// Human-authorized credentials for sensitive manual actions (browser
/// verification sign-off/waiver). A credential maps to the human actor name
/// recorded in the audit trail; role sessions never receive these values.
/// Production loads `UNICRON_HUMAN_CREDENTIALS` as comma-separated
/// `actor=credential` entries.
#[derive(Clone, Debug, Default)]
pub struct HumanActionAuth {
    grants: Arc<std::sync::RwLock<Vec<HumanActionGrant>>>,
}

#[derive(Clone, Debug)]
struct HumanActionGrant {
    actor: String,
    credential: String,
}

impl HumanActionAuth {
    /// Parses `UNICRON_HUMAN_CREDENTIALS` (`actor=credential,...`). Missing or
    /// blank means no human actions are authorized (fail closed).
    pub fn from_env() -> Result<Self, String> {
        let raw = match std::env::var(ENV_HUMAN_CREDENTIALS) {
            Ok(raw) if !raw.trim().is_empty() => raw,
            Ok(_) => return Ok(Self::default()),
            Err(std::env::VarError::NotPresent) => return Ok(Self::default()),
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(format!("{ENV_HUMAN_CREDENTIALS} must be valid UTF-8"));
            }
        };
        let auth = Self::default();
        for entry in raw.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let Some((actor, credential)) = entry.split_once('=') else {
                return Err(format!(
                    "{ENV_HUMAN_CREDENTIALS} entries must use `actor=credential`"
                ));
            };
            let actor = actor.trim();
            let credential = credential.trim();
            if actor.is_empty() || credential.len() < 16 {
                return Err(format!(
                    "{ENV_HUMAN_CREDENTIALS} requires a non-empty actor and a credential of at least 16 characters"
                ));
            }
            auth.grant(actor, credential);
        }
        Ok(auth)
    }

    /// Registers one human credential/actor grant. Used by configuration and
    /// tests; duplicate actor names are allowed with distinct credentials.
    pub fn grant(&self, actor: impl Into<String>, credential: impl Into<String>) {
        let actor = actor.into().trim().to_string();
        let credential = credential.into().trim().to_string();
        if actor.is_empty() || credential.is_empty() {
            return;
        }
        if let Ok(mut grants) = self.grants.write() {
            grants.push(HumanActionGrant { actor, credential });
        }
    }

    /// Returns the actor bound to `presented`, or `None` when the credential
    /// does not authorize a human action.
    pub fn authorize(&self, presented: &str) -> Option<String> {
        let presented = presented.trim();
        if presented.is_empty() {
            return None;
        }
        let grants = self.grants.read().ok()?;
        grants
            .iter()
            .find(|grant| constant_time_eq(grant.credential.as_bytes(), presented.as_bytes()))
            .map(|grant| grant.actor.clone())
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in left.iter().zip(right.iter()) {
        diff |= left ^ right;
    }
    diff == 0
}

/// Reconnect backoff for the OpenCode relay.
pub const RELAY_BACKOFF: Duration = Duration::from_secs(5);

/// Maximum time spent on optional transcript enrichment reads.
const TRANSCRIPT_ENRICHMENT_BUDGET: Duration = Duration::from_secs(2);

/// Pagination cap for reading an OpenCode session's message list, shared by
/// the live transcript endpoint and the durable snapshot.
const TRANSCRIPT_PAGINATION_CAP: usize = 50;

#[derive(Debug)]
enum TranscriptFetchError {
    HttpStatus(u16),
    Other(String),
}

impl TranscriptFetchError {
    /// A typed HTTP 404 means the remote OpenCode session is already gone, not
    /// that fetching the transcript hit a transient failure (design D7).
    fn is_remote_gone(&self) -> bool {
        matches!(self, Self::HttpStatus(404))
    }
}

impl std::fmt::Display for TranscriptFetchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HttpStatus(status) => write!(formatter, "OpenCode HTTP {status}"),
            Self::Other(error) => formatter.write_str(error),
        }
    }
}

/// The live factory-project binding: `None` until a project is bound.
/// Shared by every holder; reads snapshot, the swap is one assignment.
///
/// Design D3: the binding is a shared handle, not a start-time clone —
/// every holder (fanout bridge, reconcile loop, relay, proxy, file routes)
/// clones this and reads the current value per request, while the
/// create-project action swaps it with a single assignment (readers see the
/// old or the new binding, never a half-applied one).
#[derive(Clone)]
pub struct ProjectHandle(Arc<std::sync::RwLock<Option<PathBuf>>>);

impl ProjectHandle {
    pub fn new(initial: Option<PathBuf>) -> Self {
        Self(Arc::new(std::sync::RwLock::new(initial)))
    }

    /// Snapshots the current binding.
    pub fn get(&self) -> Option<PathBuf> {
        self.0.read().expect("project handle poisoned").clone()
    }

    /// Swaps the binding.
    pub fn set(&self, value: Option<PathBuf>) {
        *self.0.write().expect("project handle poisoned") = value;
    }
}

/// Serializes project binding changes (`create_project` / `activate_project`)
/// against each other and against binding-sensitive work, and exposes the
/// current creation attempt to board reads. The mutex is an `Arc` so a work
/// admission can carry an owned guard through session start.
#[derive(Default)]
pub struct ProjectCreationLock {
    lock: Arc<tokio::sync::Mutex<()>>,
    active: std::sync::RwLock<Option<String>>,
    /// Per-project/per-discovery promotion guards. Weak references let idle
    /// guards drop out of the map once no promotion holds them.
    promotion_locks: std::sync::Mutex<
        std::collections::HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>,
    >,
}

impl ProjectCreationLock {
    /// Returns the per-discovery promotion mutex for `project` + `discovery_id`.
    /// Promotions for the same discovery serialize their load/verify/commit
    /// sequence without holding the global binding lock during verification.
    fn promotion_lock(&self, project: &Path, discovery_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let canonical = std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
        let path = canonical.to_string_lossy();
        let mut key = String::from("prd-promotion.v1\n");
        key.push_str(&path.len().to_string());
        key.push(':');
        key.push_str(&path);
        key.push('\n');
        key.push_str(&discovery_id.len().to_string());
        key.push(':');
        key.push_str(discovery_id);
        let mut locks = self
            .promotion_locks
            .lock()
            .expect("promotion lock map poisoned");
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(existing) = locks.get(&key).and_then(std::sync::Weak::upgrade) {
            existing
        } else {
            let lock = Arc::new(tokio::sync::Mutex::new(()));
            locks.insert(key, Arc::downgrade(&lock));
            lock
        }
    }
}

struct ProjectCreationActivity<'a> {
    lock: &'a ProjectCreationLock,
    fanout: &'a dyn EventFanout,
}

impl Drop for ProjectCreationActivity<'_> {
    fn drop(&mut self) {
        *self.lock.active.write().expect("creation state poisoned") = None;
        self.fanout.publish(BoardEvent::Refresh);
    }
}

/// Whether a single stored session's latest step began after `last_save`.
/// Closed/closing rows never hold work; legacy rows without a step marker
/// fall back to `opened_at` (design D4).
pub(crate) fn session_step_is_in_flight(
    session: &StoredSession,
    last_save: chrono::DateTime<chrono::Utc>,
) -> bool {
    !session.closed
        && !session.closing
        && session.last_step_at.unwrap_or(session.handle.opened_at) > last_save
}

/// Whether a step for `role` is still in flight: its session's latest step
/// marker (or `opened_at` for legacy rows) is after the ticket's last save
/// (the runner saves the ticket only at step end).
pub(crate) fn step_is_in_flight(
    role: ActorRole,
    last_save: chrono::DateTime<chrono::Utc>,
    sessions: Vec<StoredSession>,
) -> bool {
    sessions
        .iter()
        .any(|session| session.handle.role == role && session_step_is_in_flight(session, last_save))
}

/// Role slugs for a session's chronological role history, collapsing
/// consecutive repeats (a model-only switch keeps the same role).
fn session_gone(error: &unicron_core::GatewayError) -> bool {
    matches!(
        error,
        unicron_core::GatewayError::SessionNotFound(_)
            | unicron_core::GatewayError::SessionClosed(_)
    )
}

fn role_history_roles(record: &StoredSession) -> Vec<ActorRole> {
    let mut roles: Vec<ActorRole> = Vec::new();
    for step in &record.role_history {
        if roles.last() != Some(&step.role) {
            roles.push(step.role);
        }
    }
    let current = record.current_role();
    if roles.last() != Some(&current) {
        roles.push(current);
    }
    roles
}

fn role_history_slugs(record: &StoredSession) -> Vec<String> {
    role_history_roles(record)
        .into_iter()
        .map(role_slug)
        .map(str::to_string)
        .collect()
}

/// Optional overrides and publication controls for
/// [`AppServices::create_ticket_with_binding`]: ordinary ticket creation only
/// supplies an intake and defaults the rest, while PRD promotion supplies a
/// stable ticket id, a preallocated work rank, and a shared set of reserved
/// change ids.
#[derive(Default)]
struct CreateTicketOptions<'a> {
    change_id: Option<&'a str>,
    intake: Option<Intake>,
    ticket_id: Option<TicketId>,
    preallocated_work_order: Option<u64>,
    publish_trigger: bool,
    taken_change_ids: Option<&'a HashSet<String>>,
}

/// Everything the board needs, behind ports. Cloned freely.
#[derive(Clone)]
pub struct AppServices {
    pub tickets: Arc<dyn BoardTickets>,
    pub sessions: Arc<dyn AgentSessions>,
    pub session_store: Arc<dyn SessionLedger>,
    pub transcripts: Arc<dyn TranscriptRecords>,
    pub escalations: Arc<dyn EscalationRecords>,
    /// The persisted active-project binding (single-row `factory_state`,
    /// design D6): read at boot (the `persisted` tier, design D2), written
    /// by [`Self::create_project`].
    pub factory_state: Arc<dyn FactoryStateRecords>,
    pub fanout: Arc<dyn EventFanout>,
    pub client: Arc<OpenCodeClient>,
    pub registry: SessionRegistry,
    /// The live factory-project binding (design D3): `None` until a project
    /// is bound, swapped by [`Self::create_project`], snapshotted by readers.
    pub project: ProjectHandle,
    /// The boot-time binding (design D4): the binding resolved at start, the
    /// legacy fallback for tickets predating the project stamp. Not the live
    /// handle — the runner and the session gateway hold the boot-time value
    /// too (`RunnerOptions.factory_root`, the gateway's constructor
    /// directory), so the server's per-ticket fallbacks must agree with them
    /// across a switch: a live-binding fallback would address another
    /// project's documents. `None` when the instance booted unbound; never
    /// rewritten after boot.
    pub boot_binding: Option<PathBuf>,
    /// Serializes project creation and activation (`create_project`,
    /// `activate_project`) including their persist+swap tails and every
    /// binding-sensitive operation (work admission, session opening, reconcile
    /// refreshes, ready-input refresh and draft attachment): the atomic
    /// `create_dir` only makes same-name races produce one winner, so two
    /// creates with different names could otherwise interleave persist A,
    /// persist B, swap B, swap A — the live binding disagreeing with the
    /// persisted one until the next restart re-binds (design D2's
    /// `persisted` tier). Binding-sensitive work holds the same lock from its
    /// active-project check through disk access, persistence, and (for a work
    /// admission) session start, so a switch cannot invalidate a checked
    /// context mid-operation.
    pub binding_lock: Arc<ProjectCreationLock>,
    /// The configured projects root (design D1) — where
    /// [`Self::create_project`] builds new projects. Static per boot.
    pub projects_root: Option<PathBuf>,
    /// The orchestrator's trigger sink (`None` on the in-memory stack).
    pub triggers: Option<Arc<dyn TriggerSink>>,
    /// Bootstraps factory projects (git, OpenSpec, CodeGraph, project
    /// `AGENTS.md`) on creation and before ticket work. Tests inject a
    /// deterministic double; production wires [`SystemProjectBootstrapper`].
    pub project_bootstrapper: crate::bootstrap::SharedProjectBootstrapper,
    /// Serializes project bootstrap runs: concurrent ticket actions must not
    /// launch duplicate tool commands or OpenCode `/init` sessions.
    pub bootstrap_lock: Arc<tokio::sync::Mutex<()>>,
    /// Verifies PRD discovery coverage proofs. The real stack wires the
    /// isolated Lean verifier socket and fails closed when it is absent;
    /// the in-memory test harness injects the structural verifier.
    pub prd_proof_verifier: Option<Arc<dyn crate::prd::PrdProofVerifier>>,
    /// The loaded bestpractices sidecar library (PRD discovery records the
    /// requirements-to-epics/story-mapping guideline documents it applies).
    /// `None` in the in-memory harness, which still records canonical ids.
    pub best_practices_library: Option<Arc<SidecarLibrary>>,
    /// The configured per-project active-ticket window: the first
    /// `active_ticket_limit` unfinished, non-blocked tickets in work order are
    /// admissible and publishable; `Done` and `Blocked` do not occupy slots.
    pub active_ticket_limit: usize,
    /// Explicit `UNICRON_TERMINAL` environment override captured from the
    /// loaded config at startup: `Some(true)`/`Some(false)` when explicitly
    /// set, `None` when unset or blank. Precedence: this override wins over
    /// the persisted UI opt-out, which wins over the default-enabled state.
    pub terminal_env_override: Option<bool>,
    /// Server-configured trusted Host/Origin authorities for the host terminal
    /// allowlist (`UNICRON_TERMINAL_ALLOWED_HOSTS` plus the configured bind
    /// host). Loopback names/IPs and IP-literal hosts are always trusted in
    /// addition to these.
    pub terminal_allowed_hosts: Vec<String>,
    /// Host tool probe/run/install backend (the host tool bridge socket or
    /// the in-process local host backend). Tests overwrite this with a
    /// deterministic double.
    pub host_tools: Arc<dyn crate::hosttools::HostToolBackend>,
    /// Human-authorized credentials for sensitive manual actions. Empty by
    /// default in tests; production loads `UNICRON_HUMAN_CREDENTIALS`.
    pub human_actions: HumanActionAuth,
}

/// The result of work admission under the project binding lock: the owned
/// binding guard kept until the runner starts/reuses the role session, plus
/// the latest reusable open session for `(ticket, role)` whose step marker
/// has already been claimed (design D4).
pub(crate) struct TicketWorkAdmission {
    pub(crate) guard: tokio::sync::OwnedMutexGuard<()>,
    pub(crate) reusable: Option<StoredSession>,
}

/// Resolves the terminal Host/Origin allowlist from the environment plus the
/// configured bind IP, independent of request headers.
pub(crate) fn terminal_host_allowlist(config: &Config) -> Vec<String> {
    let mut hosts = unicron_config::terminal_allowed_hosts(&unicron_config::ProcessEnv);
    if let Ok(bind) = config.bind_addr().parse::<std::net::SocketAddr>() {
        let host = bind.ip().to_string();
        if !hosts.iter().any(|entry| entry.eq_ignore_ascii_case(&host)) {
            hosts.push(host);
        }
    }
    hosts
}

impl AppServices {
    /// The test harness: every port in memory, no infrastructure to run —
    /// the workspace tests construct this directly, while `serve` runs the
    /// persisted stack ([`crate::real::start`]). `opencode_password` is the
    /// password of the OpenCode server unicron talks to — the spawned
    /// instance's, when serve started one; `None` falls back to the
    /// environment's `OPENCODE_PASSWORD`/`OPENCODE_SERVER_PASSWORD`.
    pub fn in_memory(config: &Config, opencode_password: Option<&str>) -> anyhow::Result<Self> {
        let client = OpenCodeClient::new(config.opencode_base_url())?;
        let client = apply_opencode_auth(client, opencode_password);
        // Resolve the host-terminal environment override the same way `serve`
        // does so the example test server honors `UNICRON_TERMINAL`; tests
        // can still overwrite the public field after construction.
        let terminal_env_override = config.terminal_env_override()?;
        let terminal_allowed_hosts = terminal_host_allowlist(config);
        let project_bootstrapper: crate::bootstrap::SharedProjectBootstrapper = Arc::new(
            SystemProjectBootstrapper::from_config(config, client.clone())
                .map_err(|error| anyhow::anyhow!("configuring project bootstrap: {error}"))?,
        );
        let session_scope = unicron_config::session_scope(&unicron_config::ProcessEnv)
            .map_err(|error| anyhow::anyhow!("resolving session scope configuration: {error}"))?;
        Ok(Self {
            tickets: Arc::new(InMemoryTicketRepository::new()),
            sessions: Arc::new(InMemorySessionGateway::new()),
            session_store: Arc::new(InMemorySessionStore::new()),
            transcripts: Arc::new(InMemoryTranscriptStore::new()),
            escalations: Arc::new(InMemoryEscalationStore::new()),
            factory_state: Arc::new(InMemoryFactoryStateStore::new()),
            fanout: InMemoryFanout::shared(FANOUT_CAPACITY),
            client: Arc::new(client),
            registry: SessionRegistry::with_scope(session_scope),
            // The harness binds the configured `[project] path` (resolved);
            // a config that binds no path starts unbound — the
            // create-project flow covers that case (design D2).
            project: ProjectHandle::new(
                config.project.path.as_ref().map(|_| config.project_path()),
            ),
            // The boot binding is the same resolved value (design D4): the
            // harness boots bound exactly as `real::start` would.
            boot_binding: config.project.path.as_ref().map(|_| config.project_path()),
            binding_lock: Default::default(),
            projects_root: config.projects_root(),
            triggers: None,
            project_bootstrapper,
            bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
            prd_proof_verifier: Some(Arc::new(crate::prd::StructuralPrdProofVerifier)),
            best_practices_library: None,
            active_ticket_limit: config.active_ticket_limit().unwrap_or(3),
            terminal_env_override,
            terminal_allowed_hosts,
            host_tools: Arc::new(crate::hosttools::DirectHostToolBackend::new()),
            human_actions: HumanActionAuth::from_env().map_err(|error| anyhow::anyhow!(error))?,
        })
    }

    /// Ensures a factory project has the bootstrap markers (git, initialized
    /// OpenSpec, CodeGraph index + MCP config, project `AGENTS.md`), running
    /// only the missing setup steps. Serialized by [`Self::bootstrap_lock`].
    pub async fn ensure_project_bootstrapped(
        &self,
        project: &Path,
    ) -> Result<BootstrapReport, MutationError> {
        let _guard = self.bootstrap_lock.lock().await;
        self.project_bootstrapper
            .ensure(project)
            .await
            .map_err(|error| {
                MutationError::new(
                    "project_bootstrap",
                    format!(
                        "bootstrapping project `{}` failed: {error}",
                        project.display()
                    ),
                )
            })
    }

    /// Acquires the project binding lock and returns an owned guard. All
    /// binding changes and binding-sensitive operations serialize on this
    /// lock; callers holding it must use the `*_locked` helpers so the
    /// non-reentrant mutex is never locked twice on the same future.
    pub(crate) async fn lock_binding(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.binding_lock.lock.clone().lock_owned().await
    }

    /// The role whose step governs auto-approval for `ticket`: the current
    /// status's role, or — for a ticket blocked on proposal approval — the
    /// prior status's role whose step produced the block.
    fn auto_approval_step_role(ticket: &Ticket) -> Option<ActorRole> {
        if ticket.status == Status::Blocked {
            ticket
                .blocked
                .as_ref()
                .filter(|blocked| blocked.case == EscalationCase::ProposalApproval)
                .and_then(|blocked| blocked.prior_status.default_role())
        } else {
            ticket.status.default_role()
        }
    }

    /// Whether the ticket's governing step is still in flight. Auto-approval
    /// must not advance `updated_at` while a step session is open, or a later
    /// reconcile pass mistakes that still-running session for a finished step
    /// and queues duplicate work.
    pub(crate) async fn auto_approval_step_in_flight(
        &self,
        ticket: &Ticket,
    ) -> Result<bool, StorageError> {
        let Some(role) = Self::auto_approval_step_role(ticket) else {
            return Ok(false);
        };
        let sessions = self
            .session_store
            .list_session_records_for_ticket(ticket.id)
            .await?;
        let _ = role;
        if self.session_scope() == unicron_config::SessionScope::Ticket {
            return Ok(sessions
                .iter()
                .any(|session| session_step_is_in_flight(session, ticket.updated_at)));
        }
        Ok(step_is_in_flight(role, ticket.updated_at, sessions))
    }

    pub(crate) fn session_scope(&self) -> unicron_config::SessionScope {
        self.registry.session_scope()
    }

    /// Whether the ticket's governing step currently has an in-flight marker
    /// after the ticket's last save. Used by ordered wake-up so an already
    /// in-flight active ticket is not handed a duplicate trigger. In
    /// ticket-scoped mode the marker is checked ticket-wide (any role); in
    /// role-scoped mode it stays limited to the status's eligible roles.
    async fn ticket_step_in_flight(&self, ticket: &Ticket) -> Result<bool, StorageError> {
        let Some(role) = ticket.status.default_role() else {
            return Ok(false);
        };
        let mut roles = vec![role];
        if ticket.status == Status::Ready {
            roles.push(ActorRole::Gatekeeper);
        }
        let sessions = self
            .session_store
            .list_session_records_for_ticket(ticket.id)
            .await?;
        if self.session_scope() == unicron_config::SessionScope::Ticket {
            return Ok(sessions
                .iter()
                .any(|session| session_step_is_in_flight(session, ticket.updated_at)));
        }
        Ok(sessions.iter().any(|session| {
            roles.contains(&session.handle.role)
                && session_step_is_in_flight(session, ticket.updated_at)
        }))
    }

    /// The effective project a ticket belongs to (design D1): its own project
    /// stamp when present, else the boot binding for legacy rows. `None` when
    /// neither exists.
    pub fn ticket_project(&self, ticket: &Ticket) -> Option<PathBuf> {
        ticket
            .project
            .as_deref()
            .map(PathBuf::from)
            .or_else(|| self.boot_binding.clone())
    }

    /// Whether `ticket`'s effective project equals `project` (exact binding
    /// path equality — both sides originate from the same config/root
    /// resolution, matching the existing stamp semantics).
    pub fn ticket_in_project(&self, ticket: &Ticket, project: &Path) -> bool {
        self.ticket_project(ticket).as_deref() == Some(project)
    }

    /// The active-ticket window ids of a project: the first configured
    /// `active_ticket_limit` unfinished, non-blocked tickets in deterministic
    /// execution order (persisted work order, then legacy creation order).
    /// Delegates to the repository's project-scoped query so admission and
    /// status publication never load the whole board and its event histories.
    pub(crate) async fn active_unfinished_ticket_ids_in_project(
        &self,
        project: &Path,
    ) -> Result<Vec<TicketId>, StorageError> {
        let project_key = project.to_string_lossy();
        let include_unstamped = self.boot_binding.as_deref() == Some(project);
        self.tickets
            .active_unfinished_ticket_ids_in_project(
                &project_key,
                include_unstamped,
                self.active_ticket_limit,
            )
            .await
    }

    /// Refuses a ticket outside its project's active-ticket window (the first
    /// configured unfinished, non-blocked tickets in work order). Returns
    /// `None` when the ticket's id is in the active window.
    pub(crate) async fn order_refusal_for_ticket(
        &self,
        ticket: &Ticket,
    ) -> Result<Option<MutationError>, StorageError> {
        let Some(project) = self.ticket_project(ticket) else {
            return Ok(Some(MutationError::new(
                "wrong_project",
                format!("ticket {} belongs to no project", ticket.id),
            )));
        };
        let window = self
            .active_unfinished_ticket_ids_in_project(&project)
            .await?;
        if window.contains(&ticket.id) {
            return Ok(None);
        }
        let order = |ticket: &Ticket| {
            ticket
                .work_order
                .map(|rank| format!("work order {rank}"))
                .unwrap_or_else(|| "legacy creation order".to_string())
        };
        let window_ids = if window.is_empty() {
            "empty".to_string()
        } else {
            window
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        Ok(Some(MutationError::new(
            "out_of_order",
            format!(
                "ticket {} ({}) is outside this project's active-ticket window of {} ticket(s) (the first {} unfinished, non-blocked tickets in work order; current active window: [{}]); earlier active-window tickets block later work",
                ticket.id,
                order(ticket),
                self.active_ticket_limit,
                self.active_ticket_limit,
                window_ids,
            ),
        )))
    }

    /// The live active project, or `no_project` when the instance is unbound
    /// (design D1).
    pub fn active_project_or_refuse(&self) -> Result<PathBuf, MutationError> {
        self.project.get().ok_or_else(|| {
            MutationError::new(
                "no_project",
                "no factory project bound — create a project first",
            )
        })
    }

    /// Refuse a ticket whose effective project differs from the live active
    /// binding (`wrong_project`, design D1), naming both projects. Returns the
    /// active project path when the ticket belongs to it.
    pub fn ensure_ticket_in_active_project(
        &self,
        ticket: &Ticket,
    ) -> Result<PathBuf, MutationError> {
        let active = self.active_project_or_refuse()?;
        let Some(project) = self.ticket_project(ticket) else {
            return Err(MutationError::new(
                "wrong_project",
                format!(
                    "ticket {} belongs to no project; active project is `{}`",
                    ticket.id,
                    active.display()
                ),
            ));
        };
        if project != active {
            return Err(MutationError::new(
                "wrong_project",
                format!(
                    "ticket {} belongs to project `{}` but the active project is `{}`",
                    ticket.id,
                    project.display(),
                    active.display()
                ),
            ));
        }
        Ok(active)
    }

    /// Ensures the project a ticket addresses is bootstrapped (its own
    /// project stamp, falling back to the boot binding for legacy rows). This
    /// is the shared work gate: it refuses any ticket outside the active
    /// project before bootstrapping (design D1), so role steps, trigger
    /// preparation, and reconcile never touch another project.
    pub async fn ensure_ticket_project_bootstrapped(
        &self,
        ticket: &Ticket,
    ) -> Result<BootstrapReport, MutationError> {
        let _guard = self.lock_binding().await;
        self.ensure_ticket_project_bootstrapped_locked(ticket).await
    }

    /// Work admission for the orchestrator's [`WorkGate`]: holds the binding
    /// lock from the active-project check through bootstrap preparation and
    /// returns the owned guard plus any reusable session for the status's
    /// default role. The runner keeps the token until the role session has
    /// opened or been reused, so activation cannot swap the binding between
    /// the check and session start.
    pub(crate) async fn admit_ticket_project_bootstrapped(
        &self,
        ticket: &Ticket,
    ) -> Result<TicketWorkAdmission, MutationError> {
        let Some(role) = ticket.status.default_role() else {
            return Err(MutationError::new(
                "invalid_state",
                format!("status {} invokes no agent role", ticket.status),
            ));
        };
        self.admit_ticket_project_bootstrapped_for_role(ticket, role)
            .await
    }

    /// Role-aware work admission used by the orchestrator (for example a
    /// Ready Gatekeeper remediation whose trigger role is not the status's
    /// default Implementer role). Resolves and claims the latest reusable
    /// open session for `(ticket, role)` under the binding lock (design D4).
    pub(crate) async fn admit_ticket_project_bootstrapped_for_role(
        &self,
        ticket: &Ticket,
        role: ActorRole,
    ) -> Result<TicketWorkAdmission, MutationError> {
        let guard = self.lock_binding().await;
        self.ensure_ticket_project_bootstrapped_locked(ticket)
            .await?;
        if let Some(refusal) = self
            .order_refusal_for_ticket(ticket)
            .await
            .map_err(|error| MutationError::new("storage", error.to_string()))?
        {
            return Err(refusal);
        }
        let Some(default_role) = ticket.status.default_role() else {
            return Err(MutationError::new(
                "invalid_state",
                format!("status {} invokes no agent role", ticket.status),
            ));
        };
        // At Ready the default role is Implementer, but remediation triggers
        // run Gatekeeper; both roles can have an open step for the ticket and
        // either duplicate must be refused.
        let mut eligible_roles = vec![default_role];
        if ticket.status == Status::Ready {
            eligible_roles.push(ActorRole::Gatekeeper);
        }
        if !eligible_roles.contains(&role) {
            eligible_roles.push(role);
        }
        let sessions = self
            .session_store
            .list_session_records_for_ticket(ticket.id)
            .await
            .map_err(|error| MutationError::new("storage", error.to_string()))?;
        let scope = self.session_scope();
        let in_flight = if scope == unicron_config::SessionScope::Ticket {
            sessions
                .iter()
                .find(|session| session_step_is_in_flight(session, ticket.updated_at))
        } else {
            sessions.iter().find(|session| {
                eligible_roles.contains(&session.handle.role)
                    && session_step_is_in_flight(session, ticket.updated_at)
            })
        };
        if let Some(open) = in_flight {
            return Err(MutationError::new(
                "step_in_flight",
                format!(
                    "a {} step for ticket {} is already open; refusing duplicate work",
                    role_slug(open.current_role()),
                    ticket.id
                ),
            ));
        }

        // Reuse the latest open, not-closing session: ticket-wide in
        // ticket-scoped mode (the runner switches agent/model), or for this
        // exact ticket+role in role-scoped mode (where the runner checks
        // model compatibility). Directory compatibility is checked by the
        // runner. Claiming the step persists the marker while the admission
        // lock is still held.
        let candidate = if scope == unicron_config::SessionScope::Ticket {
            self.session_store
                .latest_open_for_ticket(ticket.id)
                .await
                .map_err(|error| MutationError::new("storage", error.to_string()))?
        } else {
            self.session_store
                .latest_open_for_ticket_role(ticket.id, role)
                .await
                .map_err(|error| MutationError::new("storage", error.to_string()))?
        };
        let reusable = match candidate {
            Some(mut session) if !session.closed && !session.closing => {
                let at = chrono::Utc::now();
                self.session_store
                    .mark_step_started(&session.handle.session_id, at)
                    .await
                    .map_err(|error| MutationError::new("storage", error.to_string()))?;
                session.last_step_at = Some(at);
                Some(session)
            }
            _ => None,
        };
        Ok(TicketWorkAdmission { guard, reusable })
    }

    /// The body of [`Self::ensure_ticket_project_bootstrapped`] for callers
    /// already holding [`Self::binding_lock`].
    pub(crate) async fn ensure_ticket_project_bootstrapped_locked(
        &self,
        ticket: &Ticket,
    ) -> Result<BootstrapReport, MutationError> {
        let project = self.ensure_ticket_in_active_project(ticket)?;
        self.ensure_project_bootstrapped(&project).await
    }

    // --- reads --------------------------------------------------------------

    /// The whole board: only the active project's tickets (design D2). An
    /// unbound instance shows no tickets (the create-project screen appears).
    pub async fn board(&self) -> Result<BoardData, MutationError> {
        let active = self.project.get();
        let tickets = self
            .tickets
            .list()
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        let mut active_tickets: Vec<&Ticket> = tickets
            .iter()
            .filter(|ticket| {
                active
                    .as_deref()
                    .is_some_and(|project| self.ticket_in_project(ticket, project))
            })
            .collect();
        active_tickets.sort_by_key(|ticket| ticket.execution_order_key());
        let summaries: Vec<TicketSummary> = active_tickets
            .iter()
            .map(|ticket| self.summary(ticket))
            .collect();
        let creation_active = self
            .binding_lock
            .active
            .read()
            .expect("creation state poisoned")
            .clone();
        let project_creation = self.projects_root.as_deref().and_then(|root| {
            if let Some(name) = creation_active {
                let step = project_creation_step(&root.join(&name)).to_string();
                Some(ProjectCreationProgress {
                    name,
                    step,
                    active: true,
                })
            } else {
                pending_project_creation(root).map(|(name, step)| ProjectCreationProgress {
                    name,
                    step: step.to_string(),
                    active: false,
                })
            }
        });
        let projects = self.available_projects().await?;
        let auto_approve_proposals = self.auto_approve_enabled().await?;
        let terminal_opt_out = self.terminal_opt_out().await?;
        Ok(BoardData {
            // The active binding's path; `None` while unbound — the board
            // renders the create-project form then (design D7).
            project: active.map(|project| project.to_string_lossy().into_owned()),
            tickets: summaries,
            project_creation,
            projects,
            terminal_enabled: self.effective_terminal_enabled_for(terminal_opt_out),
            terminal_opt_out,
            terminal_env_override: self.terminal_env_override,
            auto_approve_proposals,
        })
    }

    /// Resolves the effective terminal state from an already-read persisted
    /// opt-out and the startup environment override (precedence: explicit
    /// environment override > persisted UI opt-out > default enabled).
    fn effective_terminal_enabled_for(&self, terminal_opt_out: bool) -> bool {
        self.terminal_env_override.unwrap_or(!terminal_opt_out)
    }

    /// Reads the persisted host-terminal UI opt-out setting.
    pub async fn terminal_opt_out(&self) -> Result<bool, MutationError> {
        self.factory_state
            .get_terminal_opt_out()
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))
    }

    /// The effective host-terminal state: explicit `UNICRON_TERMINAL`
    /// override if present, otherwise the inverse of the persisted UI opt-out
    /// (default enabled).
    pub async fn effective_terminal_enabled(&self) -> Result<bool, MutationError> {
        let terminal_opt_out = self.terminal_opt_out().await?;
        Ok(self.effective_terminal_enabled_for(terminal_opt_out))
    }

    /// Reads the persisted instance settings (design D1).
    pub async fn settings(&self) -> Result<SettingsDto, MutationError> {
        let auto_approve_proposals = self.auto_approve_enabled().await?;
        let terminal_opt_out = self.terminal_opt_out().await?;
        Ok(SettingsDto {
            auto_approve_proposals,
            terminal_enabled: self.effective_terminal_enabled_for(terminal_opt_out),
            terminal_opt_out,
            terminal_env_override: self.terminal_env_override,
        })
    }

    /// Persists the auto-approval setting, publishes a board refresh, and
    /// when turning it on sweeps the active project's tickets so pending
    /// proposals are approved and proposal-approval blocks resume (design D2).
    pub async fn set_auto_approve_proposals(
        &self,
        enabled: bool,
    ) -> Result<SettingsDto, MutationError> {
        let _guard = self.lock_binding().await;
        self.factory_state
            .set_auto_approve_proposals(enabled)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        self.fanout.publish(BoardEvent::Refresh);
        if enabled {
            self.sweep_auto_approve_locked().await?;
        }
        let terminal_opt_out = self.terminal_opt_out().await?;
        Ok(SettingsDto {
            auto_approve_proposals: enabled,
            terminal_enabled: self.effective_terminal_enabled_for(terminal_opt_out),
            terminal_opt_out,
            terminal_env_override: self.terminal_env_override,
        })
    }

    /// Persists the host-terminal UI opt-out setting, publishes a board
    /// refresh, and returns the resolved settings. The endpoint reads the
    /// effective state per request, so a persisted opt-out (or its reversal)
    /// takes effect immediately; an explicit environment override still wins.
    pub async fn set_terminal_opt_out(&self, opt_out: bool) -> Result<SettingsDto, MutationError> {
        let _guard = self.lock_binding().await;
        self.factory_state
            .set_terminal_opt_out(opt_out)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        self.fanout.publish(BoardEvent::Refresh);
        let auto_approve_proposals = self.auto_approve_enabled().await?;
        Ok(SettingsDto {
            auto_approve_proposals,
            terminal_enabled: self.effective_terminal_enabled_for(opt_out),
            terminal_opt_out: opt_out,
            terminal_env_override: self.terminal_env_override,
        })
    }

    /// Updates any subset of the persisted settings in one call: absent
    /// fields stay unchanged, while provided fields are persisted and
    /// returned resolved. Preserves the auto-approval sweep when turning it
    /// on and the persisted terminal opt-out otherwise.
    pub async fn update_settings(
        &self,
        auto_approve_proposals: Option<bool>,
        terminal_opt_out: Option<bool>,
    ) -> Result<SettingsDto, MutationError> {
        if let Some(enabled) = auto_approve_proposals {
            self.set_auto_approve_proposals(enabled).await?;
        }
        if let Some(opt_out) = terminal_opt_out {
            return self.set_terminal_opt_out(opt_out).await;
        }
        self.settings().await
    }

    /// Reads the auto-approval setting without mapping the storage error.
    pub(crate) async fn auto_approve_enabled_raw(&self) -> Result<bool, StorageError> {
        self.factory_state.get_auto_approve_proposals().await
    }

    /// Reads the auto-approval setting, mapping storage failures for actions.
    pub async fn auto_approve_enabled(&self) -> Result<bool, MutationError> {
        self.auto_approve_enabled_raw()
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))
    }

    /// Derives the human actor from a presented credential, refusing with
    /// `unauthorized` when the credential is missing or unknown.
    pub fn authorize_human_action(&self, credential: &str) -> Result<String, MutationError> {
        self.human_actions.authorize(credential).ok_or_else(|| {
            MutationError::new(
                "unauthorized",
                "a valid human authorization credential is required for this action",
            )
        })
    }

    /// Drill-down data for one ticket: proposal and supplemental docs are
    /// read from disk at request time (the OpenSpec change is the source of
    /// truth), with the stored proposal as fallback.
    pub async fn ticket_detail(&self, id: TicketId) -> Result<TicketDetail, MutationError> {
        let ticket = self
            .tickets
            .get(id)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?
            .ok_or_else(|| {
                MutationError::new("ticket_not_found", format!("ticket {id} not found"))
            })?;
        self.ensure_ticket_in_active_project(&ticket)?;

        // Live sessions (the registry) plus the persisted history (the
        // session store — sessions the orchestrator's runners opened are
        // bound there by the transcript mirror), deduplicated by id and
        // preserving persisted closed state/closed_at across restarts.
        let mut entries = self.registry.list_for_ticket(&id);
        for record in self
            .session_store
            .list_session_records_for_ticket(id)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?
        {
            let current_role = record.current_role();
            let history = role_history_roles(&record);
            if let Some(existing) = entries
                .iter_mut()
                .find(|entry| entry.session_id == record.handle.session_id)
            {
                existing.closed |= record.closed;
                existing.active &= !existing.closed;
                if existing.closed_at.is_none() {
                    existing.closed_at = record.closed_at;
                }
                // The ledger holds the current role/model after agent/model
                // switches; the live registry entry may carry the opening
                // role retained from the mirror binding.
                existing.role = current_role;
                existing.model = record.handle.model.clone();
                existing.role_history = history;
            } else {
                entries.push(SessionEntry {
                    session_id: record.handle.session_id,
                    ticket_id: record.handle.ticket_id,
                    role: current_role,
                    model: record.handle.model,
                    opened_at: record.handle.opened_at,
                    active: false,
                    closed: record.closed,
                    closed_at: record.closed_at,
                    role_history: history,
                });
            }
        }
        entries.sort_by_key(|entry| entry.opened_at);
        let sessions = entries
            .into_iter()
            .map(|entry| {
                let role_history = if entry.role_history.is_empty() {
                    vec![role_slug(entry.role).to_string()]
                } else {
                    entry
                        .role_history
                        .iter()
                        .map(|role| role_slug(*role).to_string())
                        .collect()
                };
                SessionInfo {
                    session_id: entry.session_id.clone(),
                    ticket_id: entry.ticket_id.to_string(),
                    role: role_slug(entry.role).to_string(),
                    model: entry.model.clone(),
                    opened_at: entry.opened_at.to_rfc3339(),
                    active: entry.active,
                    closed: entry.closed,
                    closed_at: entry.closed_at.map(|at| at.to_rfc3339()),
                    role_history,
                }
            })
            .collect();

        let change_id = ticket.openspec.as_ref().map(|o| o.change_id.clone());
        let (proposal, supplemental_docs) = match &change_id {
            Some(change_id) => {
                // Per-ticket addressing (design D4): the ticket's own project
                // stamp, falling back to the live binding for legacy rows.
                let dir = self.change_dir_for(&ticket, change_id)?;
                let proposal = match self.read_change_doc(&dir, "proposal.md").await {
                    Some(doc) => Some(doc),
                    None => ticket.openspec.as_ref().and_then(|o| {
                        o.proposal.as_ref().map(|text| Doc {
                            name: "proposal.md".to_string(),
                            content: text.clone(),
                        })
                    }),
                };
                let mut docs = Vec::new();
                if let Some(link) = &ticket.openspec {
                    for name in &link.supplemental_docs {
                        if let Some(doc) = self.read_change_doc(&dir, name).await {
                            docs.push(doc);
                        }
                    }
                }
                (proposal, docs)
            }
            None => {
                let proposal = ticket.openspec.as_ref().and_then(|o| {
                    o.proposal.as_ref().map(|text| Doc {
                        name: "proposal.md".to_string(),
                        content: text.clone(),
                    })
                });
                (proposal, Vec::new())
            }
        };
        let proposal_missing = proposal.is_none();
        let definition_of_ready_refusal = ticket
            .latest_gate_result(GateKind::DefinitionOfReady)
            .filter(|result| !result.approved)
            .map(|result| GateRefusalDto {
                gate: result.gate.name().to_string(),
                unmet_criteria: result.unmet_criteria.clone(),
                decided_by: result.decided_by.clone(),
                at: result.at.to_rfc3339(),
            });

        Ok(TicketDetail {
            id: ticket.id.to_string(),
            title: ticket.title.clone(),
            status: ticket.status.to_string(),
            created_at: ticket.created_at.to_rfc3339(),
            updated_at: ticket.updated_at.to_rfc3339(),
            change_id,
            intake: ticket.intake.as_ref().map(intake_info),
            dashboard_facing: ticket.dashboard_facing,
            blocked: ticket.blocked.as_ref().map(blocked_info),
            definition_of_ready_refusal,
            approved: ticket.approval.is_some(),
            test_results: ticket.test_results.as_ref().map(|results| TestResultsDto {
                unit: results.unit.as_ref().map(suite_result),
                integration: results.integration.as_ref().map(suite_result),
                host_e2e: results.host_e2e.as_ref().map(suite_result),
                e2e: results.e2e.as_ref().map(suite_result),
                residual_risk: results.residual_risk.clone(),
            }),
            intent_proof: ticket.intent_proof.as_ref().map(intent_proof),
            verification_plan: ticket
                .verification_plan
                .as_ref()
                .map(mapping::verification_plan),
            environment_preflight: ticket
                .environment_preflight
                .as_ref()
                .map(mapping::environment_preflight),
            browser_verification: ticket
                .browser_verification
                .as_ref()
                .map(mapping::browser_verification),
            lifecycle: ticket.lifecycle.as_ref().map(mapping::lifecycle),
            best_practices_audit: best_practices_audit_records(&ticket),
            current_state_doc: ticket.current_state_doc.clone(),
            proposal,
            supplemental_docs,
            proposal_missing,
            // The ticket's own project stamp (design D4), falling back to
            // the boot binding for legacy rows — the same fallback the
            // reads above used (the runner and gateway hold the boot-time
            // value too); empty when neither exists.
            project: ticket
                .project
                .clone()
                .or_else(|| {
                    self.boot_binding
                        .as_ref()
                        .map(|project| project.to_string_lossy().into_owned())
                })
                .unwrap_or_default(),
            sessions,
            opencode_base: self.client.base_url().to_string(),
        })
    }

    /// The ticket's changed files relative to its lifecycle/change baseline.
    /// Ticket lookup, active-project enforcement, and repo/git errors follow
    /// the same contracts as the rest of the state layer; a missing linked
    /// OpenSpec change is reported in the DTO's `error` field.
    pub async fn ticket_changes(
        &self,
        ticket_id: TicketId,
    ) -> Result<TicketChangesDto, MutationError> {
        let ticket = self.ticket(ticket_id).await?;
        let project = self.ensure_ticket_in_active_project(&ticket)?;
        if ticket.openspec.is_none() {
            return Ok(TicketChangesDto {
                error: Some("ticket has no linked OpenSpec change".to_string()),
                ..Default::default()
            });
        }
        Ok(crate::changes::list_ticket_changes(&project, &ticket).await)
    }

    /// The bounded unified diff for one path in the ticket's changed-file
    /// listing. Traversal, absolute/internal paths, symlink escapes, and paths
    /// outside the listing are refused before any content is read.
    pub async fn ticket_file_diff(
        &self,
        ticket_id: TicketId,
        path: &str,
    ) -> Result<FileDiffDto, MutationError> {
        let ticket = self.ticket(ticket_id).await?;
        let project = self.ensure_ticket_in_active_project(&ticket)?;
        if ticket.openspec.is_none() {
            return Err(MutationError::new(
                "not_found",
                "ticket has no linked OpenSpec change",
            ));
        }
        crate::changes::ticket_file_diff(&project, &ticket, path).await
    }

    /// The transcript of a linked session, read passively from OpenCode
    /// (`list_messages`); closed or unreachable sessions fall back to the
    /// mirrored transcript store. Live reads retain reasoning visibility
    /// from OpenCode, while the mirrored fallback omits `speaker =
    /// "reasoning"` entries (including pre-existing rows from older
    /// sessions), keeping prompts, assistant text, and run markers.
    pub async fn transcript(
        &self,
        ticket_id: TicketId,
        session_id: &str,
    ) -> Result<TranscriptData, MutationError> {
        // The ticket must belong to the active project before any session or
        // transcript data is served (design D3).
        let ticket = self.ticket(ticket_id).await?;
        self.ensure_ticket_in_active_project(&ticket)?;
        // The session must be linked to the ticket (passive viewing only).
        let linked = self
            .registry
            .list_for_ticket(&ticket_id)
            .iter()
            .any(|entry| entry.session_id == session_id)
            || self
                .session_store
                .list_for_ticket(ticket_id)
                .await
                .map_err(|e| MutationError::new("storage", e.to_string()))?
                .iter()
                .any(|handle| handle.session_id == session_id);
        if !linked {
            return Err(MutationError::new(
                "ticket_not_found",
                format!("session {session_id} is not linked to ticket {ticket_id}"),
            ));
        }

        let generating = self.registry.is_generating(session_id);

        // Passive read from OpenCode across every message page; closed or
        // unreachable sessions fall back to the mirrored transcript store.
        let raw_messages = match self.fetch_all_messages(session_id).await {
            Ok(messages) => messages,
            Err(error) => {
                let error = format!("transcript unavailable: {error}");
                return Ok(self
                    .fallback_transcript(session_id, generating, Some(error))
                    .await);
            }
        };

        // A closed session can answer successfully with an empty message list
        // while its mirrored fallback still has entries: serve the fallback
        // rather than an empty transcript.
        if raw_messages.is_empty() {
            let fallback = self.fallback_transcript(session_id, generating, None).await;
            if !fallback.messages.is_empty() || fallback.error.is_some() {
                return Ok(fallback);
            }
        }

        // Passive enrichment reads: active sessions determine subagent status
        // and liveness; the session location supplies shell-output context.
        let mut session_active = false;
        let enrichment = async {
            let active = self.client.list_active_sessions().await.unwrap_or_default();
            session_active = active.contains_key(session_id);
            let location = self
                .client
                .get_session(session_id)
                .await
                .ok()
                .map(|session| session.location.directory);

            let mut messages = Vec::with_capacity(raw_messages.len());
            for message in &raw_messages {
                let mapped =
                    transcript_message(&self.client, location.as_deref(), &active, message, 0)
                        .await;
                if mapped.is_renderable() {
                    messages.push(mapped);
                }
            }
            messages
                .sort_by(|a, b| compare_transcript_timestamps(a.at.as_deref(), b.at.as_deref()));
            let live = generating || session_active || transcript_is_live(&messages);
            (messages, live)
        };
        let (messages, live) = match tokio::time::timeout(TRANSCRIPT_ENRICHMENT_BUDGET, enrichment)
            .await
        {
            Ok(result) => result,
            Err(_) => {
                let mut messages = Vec::with_capacity(raw_messages.len());
                for message in &raw_messages {
                    let mapped = mapping::transcript_message_fallback(&self.client, message).await;
                    if mapped.is_renderable() {
                        messages.push(mapped);
                    }
                }
                messages.sort_by(|a, b| {
                    compare_transcript_timestamps(a.at.as_deref(), b.at.as_deref())
                });
                let live = generating || session_active || transcript_is_live(&messages);
                (messages, live)
            }
        };

        Ok(TranscriptData {
            session_id: session_id.to_string(),
            messages,
            generating,
            live,
            error: None,
        })
    }

    /// Paginate through all OpenCode message pages with the shared cap.
    async fn fetch_all_messages(
        &self,
        session_id: &str,
    ) -> Result<Vec<unicron_opencode_client::types::message::SessionMessage>, String> {
        self.fetch_all_messages_typed(session_id)
            .await
            .map_err(|error| error.to_string())
    }

    async fn fetch_all_messages_typed(
        &self,
        session_id: &str,
    ) -> Result<Vec<unicron_opencode_client::types::message::SessionMessage>, TranscriptFetchError>
    {
        let mut query = MessageListQuery::default();
        let mut messages = Vec::new();
        for page in 0..TRANSCRIPT_PAGINATION_CAP {
            let response = self
                .client
                .list_messages(session_id, &query)
                .await
                .map_err(|error| match error.status() {
                    Some(status) => TranscriptFetchError::HttpStatus(status),
                    None => TranscriptFetchError::Other(error.to_string()),
                })?;
            messages.extend(response.data);
            match response.cursor.next {
                Some(cursor) if page + 1 < TRANSCRIPT_PAGINATION_CAP => {
                    query.cursor = Some(cursor);
                }
                Some(_) => {
                    return Err(TranscriptFetchError::Other(
                        "transcript truncated at the pagination cap".to_string(),
                    ));
                }
                None => break,
            }
        }
        Ok(messages)
    }

    /// The mirrored fallback for a session: every stored entry (no row cap),
    /// reasoning excluded, blank/unrenderable entries dropped, chronological
    /// oldest-first.
    async fn fallback_transcript(
        &self,
        session_id: &str,
        generating: bool,
        live_error: Option<String>,
    ) -> TranscriptData {
        match self.transcripts.read(session_id).await {
            Ok(entries) if !entries.is_empty() => TranscriptData {
                session_id: session_id.to_string(),
                messages: fallback_transcript_messages(&entries),
                generating,
                live: generating,
                error: None,
            },
            Ok(_) => TranscriptData {
                session_id: session_id.to_string(),
                messages: Vec::new(),
                generating,
                live: generating,
                error: live_error,
            },
            Err(error) => TranscriptData {
                session_id: session_id.to_string(),
                messages: Vec::new(),
                generating,
                live: generating,
                error: Some(match live_error {
                    Some(live_error) => format!("{live_error}; store: {error}"),
                    None => format!("transcript unavailable: {error}"),
                }),
            },
        }
    }

    // --- mutations ----------------------------------------------------------

    /// Create a ticket: an existing OpenSpec change (proposal on disk) starts
    /// in `proposed`; a change without a proposal — explicit, or derived from
    /// the title when none is given (design D2) — starts in `idea` with the
    /// missing-proposal drill-down state. `goal`, `constraints`, and
    /// `acceptance` carry the creator's guided intake (design D1): the lists
    /// arrive as pre-split arrays from the JSON API and as raw one-per-line
    /// text from the form (split at the server-function boundary), and are
    /// normalized here via [`Intake::from_parts`] so both write paths share
    /// one spelling — all-empty intake stores as no intake.
    pub async fn create_ticket(
        &self,
        title: &str,
        change_id: Option<&str>,
        goal: Option<String>,
        constraints: Vec<String>,
        acceptance: Vec<String>,
    ) -> Result<TicketSummary, MutationError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(MutationError::new(
                "invalid_input",
                "ticket title must not be empty",
            ));
        }
        // Serialize the whole ticket creation path — active-project capture,
        // auto-approval setting read, rank allocation (list and next work
        // order), save, and trigger publication — on the binding lock so
        // concurrent creates cannot read the same maximum rank, a late save
        // cannot reorder work already admitted, and a disable cannot complete
        // between the setting read and the automatic approval.
        let _guard = self.lock_binding().await;
        // A ticket's OpenSpec change and its sessions live inside the bound
        // project — refusing before anything is stamped beats creating a
        // ticket into nowhere (design D7).
        let binding = self.project.get().ok_or_else(|| {
            MutationError::new(
                "no_project",
                "no factory project bound — create a project first",
            )
        })?;
        let intake = Intake::from_parts(goal, constraints, acceptance);
        self.create_ticket_with_binding(
            &binding,
            title,
            CreateTicketOptions {
                change_id,
                intake,
                publish_trigger: true,
                ..CreateTicketOptions::default()
            },
        )
        .await
    }

    /// Creates a ticket inside the caller-captured project binding. The
    /// proposal lookup, derived change-id reservation, project stamp, and
    /// ready-input derivation all address the same directory even if the live
    /// project binding changes mid-flight. `ticket_id` overrides the newly
    /// generated aggregate id (used by PRD promotion's stable identity so a
    /// retry recovers the same ticket instead of creating a duplicate).
    ///
    /// Callers must already hold [`Self::binding_lock`] serialization for the
    /// project: `create_ticket` acquires it around the whole rank allocation,
    /// auto-approval setting read, save, and publication, and PRD promotion
    /// holds it across its manifest load/create/write operation. The helper
    /// never re-locks, so callers with the lock held do not deadlock.
    async fn create_ticket_with_binding(
        &self,
        binding: &Path,
        title: &str,
        options: CreateTicketOptions<'_>,
    ) -> Result<TicketSummary, MutationError> {
        let CreateTicketOptions {
            change_id,
            intake,
            ticket_id,
            preallocated_work_order,
            publish_trigger,
            taken_change_ids,
        } = options;
        let title = title.trim();
        if title.is_empty() {
            return Err(MutationError::new(
                "invalid_input",
                "ticket title must not be empty",
            ));
        }
        // An explicit id keeps today's behavior byte-for-byte (validation and
        // the proposal-on-disk → proposed path); only a missing id is derived.
        let explicit_change_id = match change_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(explicit) => Some(valid_change_id(explicit)?),
            None => None,
        };
        // Existing projects missing any bootstrap piece are backfilled before
        // the ticket is created; a bootstrap failure refuses the ticket
        // rather than allowing work on an uninitialized project.
        self.ensure_project_bootstrapped(binding).await?;
        let change_id = match explicit_change_id {
            Some(explicit) => explicit,
            None => match taken_change_ids {
                Some(taken) => {
                    self.derive_change_id_with_taken(binding, title, taken.clone())
                        .await?
                }
                None => self.derive_change_id(binding, title).await?,
            },
        };

        let mut ticket = {
            // The ticket is stamped with this binding below, so the proposal
            // lookup addresses the directory the ticket will carry.
            let dir = binding.join("openspec").join("changes").join(&change_id);
            match tokio::fs::read_to_string(dir.join("proposal.md")).await {
                Ok(proposal) => {
                    let mut ticket = Ticket::for_openspec_change(title, &change_id, proposal);
                    ticket.openspec = Some(unicron_core::OpenSpecLink {
                        change_id: change_id.clone(),
                        proposal: ticket.openspec.as_ref().and_then(|o| o.proposal.clone()),
                        supplemental_docs: supplemental_doc_names(&dir).await,
                    });
                    ticket
                }
                Err(_) => {
                    // The reserved change (design D2): the link exists, the
                    // proposal gate refuses until the drafted proposal
                    // attaches (the link-back, design D3).
                    let mut ticket = Ticket::new(title);
                    ticket.openspec = Some(unicron_core::OpenSpecLink {
                        change_id: change_id.clone(),
                        proposal: None,
                        supplemental_docs: Vec::new(),
                    });
                    ticket
                }
            }
        };
        // Stamp the ticket with the binding captured above (design D4):
        // every per-ticket filesystem and session addressing follows the
        // stamp, so a later project switch never drags this ticket into the
        // new project. The captured binding — not a fresh read of the live
        // handle — keeps the proposal lookup, the derived-id reservation,
        // and this stamp inside one project even when a concurrent
        // create_project swaps the live binding mid-flight.
        ticket.project = Some(binding.to_string_lossy().into_owned());
        ticket.intake = intake;
        if let Some(id) = ticket_id {
            ticket.id = id;
            for event in &mut ticket.events {
                event.ticket_id = id;
            }
        }

        // Derive the Definition-of-Ready inputs from the linked change at
        // creation (resolved ambiguity R1): the board reads the change's
        // checklist and design docs once, here — the gate consults the
        // recorded verdicts, the human only approves.
        if ticket
            .openspec
            .as_ref()
            .is_some_and(|o| o.proposal.is_some())
        {
            self.derive_ready_inputs(&mut ticket).await;
        }
        // Automatic proposal approval (design D2): a ticket created with its
        // proposal already on disk records approval when the setting is on.
        // The caller holds the binding lock across the setting read, approval
        // decision, and save so a concurrent disable cannot complete in
        // between and leave an automatic approval persisted after the setting
        // is off.
        if ticket.approval.is_none()
            && ticket
                .openspec
                .as_ref()
                .is_some_and(|link| link.proposal.is_some())
            && self.auto_approve_enabled().await?
        {
            ticket.approve_proposal_automatically();
        }

        let next_work_order = match preallocated_work_order {
            Some(rank) => rank,
            None => {
                let project_key = binding.to_string_lossy();
                let include_unstamped = self.boot_binding.as_deref() == Some(binding);
                self.tickets
                    .max_work_order_in_project(&project_key, include_unstamped)
                    .await
                    .map_err(|e| MutationError::new("storage", e.to_string()))?
                    .saturating_add(1)
            }
        };
        ticket.work_order = Some(next_work_order);
        self.tickets
            .save(&mut ticket)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        self.fanout.publish(BoardEvent::TicketCreated {
            ticket_id: ticket.id.to_string(),
            status: ticket.status.to_string(),
        });
        // Delegate to the status's role (a proposed ticket's gatekeeper
        // review starts without a human nudge), but only when this ticket is
        // inside its project's active-ticket window. Batch callers can
        // suppress publication for promotions that need no trigger, while
        // active-window promotions publish each eligible ticket.
        if publish_trigger {
            self.publish_status_trigger(&ticket).await;
        }
        Ok(self.summary(&ticket))
    }

    /// Derive and reserve the change id for a raw idea (design D2): the
    /// title, slugified, de-collided with `-2`, `-3`, … suffixes against
    /// everything that already holds a change id — the directories under the
    /// project's `openspec/changes/` and the ids tickets link. A derived id
    /// must never adopt an existing change's directory (its proposal would be
    /// silently attached) or another ticket's link (the link-back would attach
    /// that ticket's draft) — the design's collision risk note.
    ///
    /// `project` is the caller's captured binding, not a fresh read of the
    /// live handle: `create_ticket` reads the proposal from the binding it
    /// captured and stamps the ticket with it, so the reservation must happen
    /// in that same directory — rereading the handle here could reserve into
    /// a different project when a concurrent create swaps the binding
    /// mid-flight. Only called from `create_ticket`, which refuses an
    /// unbound instance first, so the binding is always present here.
    async fn derive_change_id(&self, project: &Path, title: &str) -> Result<String, MutationError> {
        let taken = self.linked_change_ids(project).await?;
        self.derive_change_id_with_taken(project, title, taken)
            .await
    }

    /// Derives a free change id against an already-loaded ticket-link set.
    /// The atomic `create_dir` claim still de-collides concurrent/batched
    /// creations, so batch callers can reuse one scoped read for the whole
    /// promotion instead of listing the repository per candidate.
    async fn derive_change_id_with_taken(
        &self,
        project: &Path,
        title: &str,
        mut taken: HashSet<String>,
    ) -> Result<String, MutationError> {
        let base = slugify_title(title);
        let changes = project.join("openspec").join("changes");
        tokio::fs::create_dir_all(&changes)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        loop {
            let candidate = next_free_change_id(&base, &taken);
            match tokio::fs::create_dir(changes.join(&candidate)).await {
                Ok(()) => return Ok(candidate),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    taken.insert(candidate);
                }
                Err(error) => return Err(MutationError::new("storage", error.to_string())),
            }
        }
    }

    /// The change ids tickets in `project` already link — the storage half of
    /// the derivation's de-collision set (the disk half is claimed atomically
    /// in [`Self::derive_change_id`]). Scoped to the target project's own
    /// tickets (design D4), so another project's stories never de-collide it.
    async fn linked_change_ids(&self, project: &Path) -> Result<HashSet<String>, MutationError> {
        let project_key = project.to_string_lossy();
        let include_unstamped = self.boot_binding.as_deref() == Some(project);
        Ok(self
            .tickets
            .linked_change_ids_in_project(&project_key, include_unstamped)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?
            .into_iter()
            .collect())
    }

    /// The drafted-proposal link-back (design D3): the reconcile loop's path
    /// from "the planner finished and the proposal gate refused" to "the
    /// change is linked and the ticket advances to its next lifecycle status,
    /// `ux_researcher`". The runner has no filesystem or project access by
    /// design — it judges only the transcript verdict — so the proposal the
    /// planner drafted into the change directory never reaches the ticket on
    /// its own, and this is the one production caller of
    /// [`Ticket::attach_openspec`]: the project path lives here (reconcile
    /// already holds it), `derive_ready_inputs` is server-side, and re-running
    /// the planner to link its own draft would re-pay a full agent session
    /// per ticket.
    ///
    /// `Ok(true)` means the draft was found and attached, the
    /// Definition-of-Ready inputs derived, and the ticket advanced
    /// idea → ux_researcher as the system and saved — the status change
    /// publishes the `ux_researcher` trigger. `Ok(false)` means there was
    /// nothing to do (the ticket is not a raw idea, links no change, already
    /// carries the proposal text, or the linked change's `proposal.md` is not
    /// on disk yet) — the caller keeps its current behavior (reconcile: the
    /// ticket waits for human input, design D6). `Err` is reserved for
    /// storage and unknown-ticket problems.
    pub async fn attach_drafted_proposal(&self, id: TicketId) -> Result<bool, MutationError> {
        let _guard = self.lock_binding().await;
        self.attach_drafted_proposal_locked(id).await
    }

    /// The body of [`Self::attach_drafted_proposal`] for callers already
    /// holding [`Self::binding_lock`] (reconcile holds it across the whole
    /// ticket pass so the check, disk read, and persistence are one unit).
    pub(crate) async fn attach_drafted_proposal_locked(
        &self,
        id: TicketId,
    ) -> Result<bool, MutationError> {
        let mut ticket = self.ticket(id).await?;
        self.ensure_ticket_in_active_project(&ticket)?;
        if ticket.status != Status::Idea {
            return Ok(false);
        }
        let Some(link) = ticket
            .openspec
            .as_ref()
            .filter(|link| link.proposal.is_none())
        else {
            return Ok(false);
        };
        let change_id = link.change_id.clone();
        // Per-ticket addressing (design D4): the ticket's own stamp, falling
        // back to the boot binding for legacy rows.
        let dir = self.change_dir_for(&ticket, &change_id)?;
        // The planner was told (prompt + agent definition) to draft into
        // `<changes>/<id>/proposal.md`; a misplaced draft simply never links
        // — the ticket waits visibly instead of linking the wrong file (the
        // design's risk note).
        let Ok(proposal) = tokio::fs::read_to_string(dir.join("proposal.md")).await else {
            return Ok(false);
        };
        let supplemental_docs = supplemental_doc_names(&dir).await;
        ticket.attach_openspec(change_id, proposal, supplemental_docs);

        // The drafted change now provides the Definition-of-Ready inputs
        // (checklist, design) — the same derivation `create_ticket` runs for
        // a change created with its proposal already on disk.
        self.derive_ready_inputs(&mut ticket).await;
        // Automatic proposal approval (design D2): the setting applies when a
        // planner-drafted proposal links back onto the ticket.
        if ticket.approval.is_none() && self.auto_approve_enabled().await? {
            ticket.approve_proposal_automatically();
        }

        match advance(
            &mut ticket,
            Status::UxResearcher,
            Actor::system(),
            &RuleBasedGateDecider,
        ) {
            Ok(_) => {}
            Err(unicron_core::TransitionError::GateRefused {
                gate,
                unmet_criteria,
            }) => {
                // Defensive: with the text attached this pass cannot refuse.
                // The refusal is already recorded on the ticket (the gate
                // pushed its result) — persist it and report "nothing to do"
                // so the stall stays visible instead of surfacing as an
                // error (design D6).
                tracing::warn!(
                    ticket = %ticket.id,
                    %gate,
                    ?unmet_criteria,
                    "the proposal gate refused after the draft was attached"
                );
                self.save_and_publish_locked(&mut ticket).await?;
                return Ok(false);
            }
            Err(unicron_core::TransitionError::IllegalTransition { from, to, allowed }) => {
                return Err(MutationError::new(
                    "illegal_transition",
                    format!("illegal transition from {from} to {to}"),
                )
                .with_transition(
                    from.to_string(),
                    to.to_string(),
                    allowed.iter().map(|s| s.to_string()).collect(),
                ));
            }
            Err(unicron_core::TransitionError::InvalidState(message)) => {
                return Err(MutationError::new("invalid_state", message));
            }
        }
        self.save_and_publish_locked(&mut ticket).await?;
        Ok(true)
    }

    /// Re-derive the Definition-of-Ready inputs from the linked change's
    /// on-disk artifacts for a `ready` ticket whose gate was refused, saving
    /// only when an input actually changed. The reconcile loop uses this so a
    /// corrected `verification-plan.json` (or other ready input) unblocks a
    /// ticket that otherwise waits in `ready` forever.
    pub async fn refresh_ready_inputs(
        &self,
        id: TicketId,
    ) -> Result<Option<Ticket>, MutationError> {
        let _guard = self.lock_binding().await;
        self.refresh_ready_inputs_locked(id).await
    }

    /// The body of [`Self::refresh_ready_inputs`] for callers already holding
    /// [`Self::binding_lock`]: the active-project check, disk reads, and save
    /// form one binding-consistent unit.
    pub(crate) async fn refresh_ready_inputs_locked(
        &self,
        id: TicketId,
    ) -> Result<Option<Ticket>, MutationError> {
        let mut ticket = self.ticket(id).await?;
        self.ensure_ticket_in_active_project(&ticket)?;
        if ticket.status != Status::Ready {
            return Ok(None);
        }
        let before = (
            ticket.atomicity.clone(),
            ticket.current_state_doc.clone(),
            ticket.verification_plan.clone(),
            ticket.environment_preflight.clone(),
            ticket.environment_preflight_error.clone(),
        );
        self.derive_ready_inputs(&mut ticket).await;
        let after = (
            ticket.atomicity.clone(),
            ticket.current_state_doc.clone(),
            ticket.verification_plan.clone(),
            ticket.environment_preflight.clone(),
            ticket.environment_preflight_error.clone(),
        );
        if before == after {
            return Ok(None);
        }
        self.save_and_publish_locked(&mut ticket).await?;
        Ok(Some(ticket))
    }

    /// Advance a ticket along the pipeline. Gate refusals are recorded on the
    /// ticket and returned as errors (the API maps them to 409 payloads).
    pub async fn advance(&self, id: TicketId, to: Status) -> Result<TicketSummary, MutationError> {
        let mut ticket = self.ticket(id).await?;
        self.ensure_ticket_in_active_project(&ticket)?;
        match advance(
            &mut ticket,
            to,
            Actor::human(DASHBOARD_ACTOR),
            &RuleBasedGateDecider,
        ) {
            Ok(_) => {}
            Err(unicron_core::TransitionError::GateRefused {
                gate,
                unmet_criteria,
            }) => {
                // The refusal (gate result) is recorded on the ticket — keep it.
                self.save_and_publish(&mut ticket).await?;
                return Err(MutationError::new(
                    "gate_refused",
                    format!("{gate} refused the transition to {to}"),
                )
                .with_gate(gate_slug(gate))
                .with_unmet_criteria(unmet_criteria));
            }
            Err(unicron_core::TransitionError::IllegalTransition { from, to, allowed }) => {
                return Err(MutationError::new(
                    "illegal_transition",
                    format!("illegal transition from {from} to {to}"),
                )
                .with_transition(
                    from.to_string(),
                    to.to_string(),
                    allowed.iter().map(|s| s.to_string()).collect(),
                ));
            }
            Err(unicron_core::TransitionError::InvalidState(message)) => {
                return Err(MutationError::new("invalid_state", message));
            }
        }
        self.save_and_publish(&mut ticket).await?;
        Ok(self.summary(&ticket))
    }

    /// Escalate a ticket to blocked (human-in-the-loop case) and record the
    /// escalation in the history.
    pub async fn escalate(
        &self,
        id: TicketId,
        escalation: Escalation,
    ) -> Result<TicketSummary, MutationError> {
        let mut ticket = self.ticket(id).await?;
        self.ensure_ticket_in_active_project(&ticket)?;
        match escalate(
            &mut ticket,
            escalation.clone(),
            Actor::human(DASHBOARD_ACTOR),
        ) {
            Ok(_) => {}
            Err(unicron_core::TransitionError::InvalidState(message)) => {
                return Err(MutationError::new("invalid_state", message));
            }
            Err(other) => return Err(MutationError::new("invalid_state", other.to_string())),
        }
        self.escalations
            .record(id, &escalation)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        self.save_and_publish(&mut ticket).await?;
        Ok(self.summary(&ticket))
    }

    /// Resume a blocked ticket back to its prior pipeline status.
    pub async fn resume(&self, id: TicketId) -> Result<TicketSummary, MutationError> {
        let mut ticket = self.ticket(id).await?;
        self.ensure_ticket_in_active_project(&ticket)?;
        match resume(&mut ticket, Actor::human(DASHBOARD_ACTOR)) {
            Ok(_) => {}
            Err(unicron_core::TransitionError::InvalidState(message)) => {
                return Err(MutationError::new("invalid_state", message));
            }
            Err(other) => return Err(MutationError::new("invalid_state", other.to_string())),
        }
        self.save_and_publish(&mut ticket).await?;
        Ok(self.summary(&ticket))
    }

    /// Record the human approval of a ticket's proposal — the DoR gate's
    /// approval criterion. No pipeline status change: the board prompts a
    /// human to review the proposal, the gate consults the recorded approval
    /// the next time the ticket tries to advance.
    pub async fn approve(
        &self,
        id: TicketId,
        approved_by: &str,
    ) -> Result<TicketSummary, MutationError> {
        let mut ticket = self.ticket(id).await?;
        self.ensure_ticket_in_active_project(&ticket)?;
        ticket.approve_proposal(approved_by);
        self.save_and_publish(&mut ticket).await?;
        Ok(self.summary(&ticket))
    }

    /// Record a human-only browser-verification decision for a browser-facing
    /// ticket. Agents can never write this field through test results or
    /// verdicts; only this human action records it, with the human actor in the
    /// audit trail.
    pub async fn record_browser_verification(
        &self,
        id: TicketId,
        recorded_by: &str,
        status: unicron_core::BrowserVerificationStatus,
        summary: &str,
        evidence_path: Option<&str>,
        waiver_reason: Option<&str>,
    ) -> Result<TicketSummary, MutationError> {
        let mut ticket = self.ticket(id).await?;
        self.ensure_ticket_in_active_project(&ticket)?;
        if !ticket.is_browser_facing() {
            return Err(MutationError::new(
                "invalid_state",
                "ticket is not browser-facing; browser verification is not required",
            ));
        }
        let actor = if recorded_by.trim().is_empty() {
            DASHBOARD_ACTOR.to_string()
        } else {
            recorded_by.trim().to_string()
        };
        let verification = unicron_core::BrowserVerification {
            status,
            actor: actor.clone(),
            recorded_at: chrono::Utc::now(),
            summary: summary.trim().to_string(),
            evidence_path: evidence_path
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(str::to_string),
            waiver_reason: waiver_reason
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .map(str::to_string),
        };
        if !verification.is_valid() {
            let detail = match status {
                unicron_core::BrowserVerificationStatus::ManualSmokePassed => {
                    "manual smoke sign-off requires a non-empty summary and repository-relative evidence path (and no waiver reason)"
                }
                unicron_core::BrowserVerificationStatus::Waived => {
                    "waiver requires a non-empty summary and waiver reason (and no manual-smoke evidence path)"
                }
            };
            return Err(MutationError::new("invalid_input", detail));
        }
        ticket.record_browser_verification(actor, verification);
        self.save_and_publish(&mut ticket).await?;
        Ok(self.summary(&ticket))
    }

    /// Approve a pending host tool installation for a ticket blocked on
    /// `host_tool_installation`: run the host install for every recorded
    /// planned tool in order (passing an optional sudo password only for this
    /// request), then either clear the block by resuming to the prior status
    /// (which republishes that status's trigger) when no manual items remain,
    /// or keep the block with only the remaining manual items. The password is
    /// never stored or returned; failures leave the ticket blocked.
    pub async fn approve_host_tool_install(
        &self,
        id: TicketId,
        sudo_password: Option<&str>,
        approved_by: &str,
    ) -> Result<TicketSummary, MutationError> {
        let mut ticket = self.ticket(id).await?;
        self.ensure_ticket_in_active_project(&ticket)?;
        let Some(blocked) = ticket.blocked.as_ref() else {
            return Err(MutationError::new(
                "invalid_state",
                "ticket is not blocked; there is no host tool installation to approve",
            ));
        };
        if blocked.case != EscalationCase::HostToolInstallation {
            return Err(MutationError::new(
                "invalid_state",
                format!(
                    "ticket is blocked on `{}`, not a host tool installation",
                    blocked.case.label()
                ),
            ));
        }
        let items = if !blocked.host_tools.is_empty() {
            blocked.host_tools.clone()
        } else if let Some(request) = blocked.host_tool.clone() {
            vec![HostToolInstallItem::planned(request.tool.clone(), request)]
        } else {
            return Err(MutationError::new(
                "invalid_state",
                "blocked ticket carries no host tool installation request",
            ));
        };
        let mut planned = Vec::new();
        let mut manual_items = Vec::new();
        for item in items {
            if item.is_manual() {
                manual_items.push(item);
            } else if let Some(plan) = item.plan.clone() {
                planned.push(plan);
            } else {
                manual_items.push(item);
            }
        }
        let manual_description = |items: &[HostToolInstallItem]| -> String {
            items
                .iter()
                .map(|item| {
                    let tool = item.tool.trim();
                    let guidance = item
                        .manual_guidance
                        .as_deref()
                        .map(str::trim)
                        .filter(|guidance| !guidance.is_empty());
                    match guidance {
                        Some(guidance) => format!("`{tool}` ({guidance})"),
                        None => format!("`{tool}` (install manually on the host)"),
                    }
                })
                .collect::<Vec<_>>()
                .join("; ")
        };
        if planned.is_empty() {
            return Err(MutationError::new(
                "manual_install_required",
                format!(
                    "manual installation required on the host for missing tools: {}; \
                     install them manually on the host and resume the ticket",
                    manual_description(&manual_items)
                ),
            ));
        }

        struct BatchInstallFailure {
            tool: String,
            detail: String,
            credentials_required: bool,
            backend_error: bool,
        }

        let password = sudo_password.filter(|value| !value.is_empty());
        let mut failures: Vec<BatchInstallFailure> = Vec::new();
        for plan in &planned {
            match self.host_tools.install(&plan.tool, password).await {
                Ok(mut result) => {
                    // Defense in depth: never echo an attempted credential even
                    // if a misbehaving backend captured it in its output.
                    if let Some(secret) = password {
                        result.message = result.message.replace(secret, "[redacted]");
                        result.output = result.output.replace(secret, "[redacted]");
                    }
                    if result.success {
                        continue;
                    }
                    let mut detail = result.message;
                    if !result.output.trim().is_empty() {
                        detail.push_str(": ");
                        detail.push_str(result.output.trim());
                    }
                    failures.push(BatchInstallFailure {
                        tool: plan.tool.clone(),
                        detail,
                        credentials_required: result.credentials_required,
                        backend_error: false,
                    });
                }
                Err(error) => {
                    let detail = match password {
                        Some(secret) => error.replace(secret, "[redacted]"),
                        None => error,
                    };
                    failures.push(BatchInstallFailure {
                        tool: plan.tool.clone(),
                        detail,
                        credentials_required: false,
                        backend_error: true,
                    });
                }
            }
        }
        if !failures.is_empty() {
            let code = if failures.iter().any(|failure| failure.credentials_required) {
                "sudo_credentials_required"
            } else {
                "host_tool_install_failed"
            };
            let message = if planned.len() == 1 {
                // Preserve the legacy single-tool failure message shapes.
                let failure = &failures[0];
                if failure.backend_error {
                    format!(
                        "host tool installation for `{}` failed: {}",
                        failure.tool, failure.detail
                    )
                } else {
                    failure.detail.clone()
                }
            } else {
                let details = failures
                    .iter()
                    .map(|failure| format!("`{}`: {}", failure.tool, failure.detail))
                    .collect::<Vec<_>>()
                    .join("; ");
                format!("host tool installation failed for missing tools: {details}")
            };
            return Err(MutationError::new(code, message));
        }

        if manual_items.is_empty() {
            match resume(&mut ticket, Actor::human(approved_by)) {
                Ok(_) => {}
                Err(unicron_core::TransitionError::InvalidState(message)) => {
                    return Err(MutationError::new("invalid_state", message));
                }
                Err(other) => return Err(MutationError::new("invalid_state", other.to_string())),
            }
            self.save_and_publish(&mut ticket).await?;
            return Ok(self.summary(&ticket));
        }

        if let Some(blocked) = ticket.blocked.as_mut() {
            blocked.host_tools = manual_items.clone();
            blocked.host_tool = None;
            blocked.reason = format!(
                "manual installation required on the host for remaining missing tools: {}",
                manual_description(&manual_items)
            );
        }
        self.save_and_publish(&mut ticket).await?;
        Err(MutationError::new(
            "manual_install_required",
            format!(
                "manual installation required on the host for remaining missing tools: {}; \
                 install them manually on the host and resume the ticket",
                manual_description(&manual_items)
            ),
        ))
    }

    /// Lists the projects available under the configured projects root
    /// (design D6): directories with valid project names, excluding
    /// incomplete/pending folders carrying a sibling pending marker, sorted
    /// by name. With no configured root the list is empty.
    pub async fn available_projects(&self) -> Result<Vec<ProjectData>, MutationError> {
        let Some(root) = self.projects_root.as_ref() else {
            return Ok(Vec::new());
        };
        let mut entries = match tokio::fs::read_dir(root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(MutationError::new("storage", error.to_string())),
        };
        let mut projects = Vec::new();
        loop {
            let entry = entries
                .next_entry()
                .await
                .map_err(|error| MutationError::new("storage", error.to_string()))?;
            let Some(entry) = entry else {
                break;
            };
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !valid_project_name(name) {
                continue;
            }
            let path = entry.path();
            let is_dir = tokio::fs::symlink_metadata(&path)
                .await
                .is_ok_and(|metadata| metadata.is_dir());
            if !is_dir {
                continue;
            }
            let marker = root.join(pending_project_marker_name(name));
            if tokio::fs::symlink_metadata(&marker)
                .await
                .is_ok_and(|metadata| metadata.is_file())
            {
                continue;
            }
            projects.push(ProjectData {
                name: name.to_string(),
                path: path.to_string_lossy().into_owned(),
            });
        }
        projects.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(projects)
    }

    /// Activates an existing project under the configured projects root
    /// (design D6): validates the name, verifies the folder exists, performs
    /// any missing bootstrap pieces before persisting (a failure leaves the
    /// binding unchanged), persists the active project, swaps the live
    /// binding, and publishes a refresh. Runs under [`Self::binding_lock`]
    /// so it serializes with [`Self::create_project`].
    pub async fn activate_project(&self, name: &str) -> Result<ProjectData, MutationError> {
        if !valid_project_name(name) {
            return Err(MutationError::new(
                "invalid_name",
                "project names are 1..=64 characters: they start with an ASCII letter or digit \
                 and continue with letters, digits, `.`, `_`, or `-`",
            ));
        }
        let root = self.projects_root.as_ref().ok_or_else(|| {
            MutationError::new(
                "no_projects_root",
                "no projects root configured — set UNICRON_PROJECTS_ROOT or [projects] root in unicron.toml",
            )
        })?;
        let target = root.join(name);
        let _guard = self.lock_binding().await;
        let exists = tokio::fs::symlink_metadata(&target)
            .await
            .is_ok_and(|metadata| metadata.is_dir());
        if !exists {
            return Err(MutationError::new(
                "project_not_found",
                format!("no project named `{name}` exists under the projects root"),
            ));
        }
        let marker = root.join(pending_project_marker_name(name));
        let pending = tokio::fs::symlink_metadata(&marker)
            .await
            .is_ok_and(|metadata| metadata.is_file());
        if pending {
            return Err(MutationError::new(
                "project_pending",
                format!(
                    "project `{name}` has an interrupted creation; resume it by creating the                      same project name again"
                ),
            ));
        }
        unicron_config::install_agent_definitions(&target, false)
            .map_err(|error| MutationError::new("storage", error.to_string()))?;
        self.ensure_project_bootstrapped(&target).await?;
        self.factory_state
            .set_active(Some(target.to_string_lossy().as_ref()))
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        self.project.set(Some(target.clone()));
        drop(_guard);
        self.fanout.publish(BoardEvent::Refresh);
        Ok(ProjectData {
            name: name.to_string(),
            path: target.to_string_lossy().into_owned(),
        })
    }

    /// Create a factory project under the configured projects root (design
    /// D5) and bind the instance to it. The name is the top-level folder
    /// name — the directory every session, draft, and spec lookup for that
    /// project addresses — so it is validated strictly (see
    /// [`valid_project_name`]). The created folder is bootstrapped before it
    /// binds: role agent definitions installed, git initialized, OpenSpec
    /// initialized, CodeGraph indexed and wired into OpenCode MCP config, and
    /// a project-specific `AGENTS.md` written by OpenCode `/init`.
    ///
    /// No ticket/board precondition (the operator chose always-allowed
    /// switching): creating a project rebinds the instance, and old tickets
    /// keep working against their own stamped folder (design D4).
    ///
    /// Order matters: the folder is created first (`create_dir`, not
    /// `create_dir_all` — an existing target refuses, and the atomic mkdir
    /// makes racing creators produce exactly one winner), then scaffolded,
    /// persisted, and the handle swaps — a reader between persist and swap
    /// still sees the old binding, and a crash after the persist re-binds at
    /// boot (design D2's `persisted` tier).
    ///
    /// The atomic `create_dir` only covers same-name races: two creates with
    /// different names could interleave. Creation therefore runs under
    /// [`Self::binding_lock`] — without it, two concurrent
    /// creates could persist A, persist B, then swap B, then swap A, leaving
    /// the live binding pointing at a project other than the persisted one
    /// until the next restart re-binds.
    ///
    /// Scaffolding failures roll back the new folder before persistence.
    /// Once persistence is attempted its outcome may be unknown, so a
    /// marker allows a retry to resume without deleting a committed project.
    pub async fn create_project(&self, name: &str) -> Result<ProjectData, MutationError> {
        if !valid_project_name(name) {
            return Err(MutationError::new(
                "invalid_name",
                "project names are 1..=64 characters: they start with an ASCII letter or digit \
                 and continue with letters, digits, `.`, `_`, or `-`",
            ));
        }
        let root = self.projects_root.as_ref().ok_or_else(|| {
            MutationError::new(
                "no_projects_root",
                "no projects root configured — set UNICRON_PROJECTS_ROOT or [projects] root in unicron.toml",
            )
        })?;
        let target = root.join(name);
        // The pending marker lives beside the project folder, not inside it:
        // OpenCode `/init` must never see unicron's internal bootstrap state
        // when it inspects the new project for `AGENTS.md`.
        let marker = root.join(pending_project_marker_name(name));
        let _guard = self.lock_binding().await;
        let created = match tokio::fs::create_dir(&target).await {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let directory = tokio::fs::symlink_metadata(&target).await;
                let pending = tokio::fs::symlink_metadata(&marker).await;
                if directory.is_ok_and(|m| m.is_dir()) && pending.is_ok_and(|m| m.is_file()) {
                    false
                } else {
                    return Err(MutationError::new(
                        "project_exists",
                        format!("a project named `{name}` already exists"),
                    ));
                }
            }
            Err(error) => return Err(MutationError::new("storage", error.to_string())),
        };
        let marker_result = if created {
            tokio::fs::write(&marker, "").await
        } else {
            match tokio::fs::OpenOptions::new()
                .write(true)
                .open(&marker)
                .await
            {
                Ok(file) => file.set_modified(std::time::SystemTime::now()).await,
                Err(error) => Err(error),
            }
        };
        if let Err(error) = marker_result {
            if created && let Err(rollback) = tokio::fs::remove_dir_all(&target).await {
                tracing::warn!(
                    project = %target.display(),
                    "rolling back the failed project creation failed: {rollback}"
                );
            }
            return Err(MutationError::new("storage", error.to_string()));
        }
        *self
            .binding_lock
            .active
            .write()
            .expect("creation state poisoned") = Some(name.to_string());
        let _activity = ProjectCreationActivity {
            lock: &self.binding_lock,
            fanout: self.fanout.as_ref(),
        };
        self.fanout.publish(BoardEvent::Refresh);
        // Scaffold and bootstrap run for both a freshly created folder and a
        // pending folder from an earlier interrupted create (resumable
        // because the marker survives a failed persistence attempt). Every
        // step is idempotent; failures roll back only a folder newly created
        // by this call, preserving pending folders until persistence succeeds.
        let init = async {
            tokio::fs::create_dir_all(target.join("openspec"))
                .await
                .map_err(|error| MutationError::new("storage", error.to_string()))?;
            unicron_config::install_agent_definitions(&target, false)
                .map_err(|error| MutationError::new("storage", error.to_string()))?;
            self.ensure_project_bootstrapped(&target).await?;
            Ok::<(), MutationError>(())
        }
        .await;
        if let Err(error) = init {
            if created {
                if let Err(rollback) = tokio::fs::remove_dir_all(&target).await {
                    tracing::warn!(
                        project = %target.display(),
                        "rolling back the failed project creation failed: {rollback}"
                    );
                }
                if let Err(rollback) = tokio::fs::remove_file(&marker).await
                    && rollback.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(
                        project = %target.display(),
                        "rolling back the failed project marker failed: {rollback}"
                    );
                }
            }
            return Err(error);
        }
        self.factory_state
            .set_active(Some(target.to_string_lossy().as_ref()))
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        self.project.set(Some(target.clone()));
        tokio::fs::remove_file(&marker)
            .await
            .map_err(|error| MutationError::new("storage", error.to_string()))?;
        Ok(ProjectData {
            name: name.to_string(),
            path: target.to_string_lossy().into_owned(),
        })
    }

    /// Open an agent session for a ticket (bound + recorded + announced).
    pub async fn open_session(
        &self,
        id: TicketId,
        role: Option<ActorRole>,
        model: Option<String>,
    ) -> Result<SessionInfo, MutationError> {
        self.open_session_with_options(id, role, model, false).await
    }

    /// Opens or reuses an agent session for a ticket. In ticket-scoped mode
    /// the ticket's latest open non-closing session is reused (switching
    /// agent/model when needed) unless `fresh` is true; in role-scoped mode
    /// every call opens a fresh session.
    pub async fn open_session_with_options(
        &self,
        id: TicketId,
        role: Option<ActorRole>,
        model: Option<String>,
        fresh: bool,
    ) -> Result<SessionInfo, MutationError> {
        let ticket = self.ticket(id).await?;
        // Hold the binding lock from the active-project check through the
        // bootstrap wait and session open: activation cannot swap the binding
        // between the check and the gateway call.
        let _guard = self.lock_binding().await;
        self.ensure_ticket_in_active_project(&ticket)?;
        if let Some(refusal) = self
            .order_refusal_for_ticket(&ticket)
            .await
            .map_err(|error| MutationError::new("storage", error.to_string()))?
        {
            return Err(refusal);
        }
        let role = role.or_else(|| ticket.status.default_role());
        let Some(role) = role else {
            return Err(MutationError::new(
                "invalid_state",
                format!("status {} invokes no agent role", ticket.status),
            ));
        };
        // An existing project missing bootstrap pieces is backfilled before
        // the session opens; failure refuses the session. The ticket's own
        // project (already verified active) is the session directory.
        let project = self.project_dir_for(&ticket)?;
        self.ensure_project_bootstrapped(&project).await?;
        let directory = project.to_string_lossy().into_owned();
        if self.session_scope() == unicron_config::SessionScope::Ticket
            && !fresh
            && let Some(mut existing) = self
                .session_store
                .latest_open_for_ticket(id)
                .await
                .map_err(|error| MutationError::new("storage", error.to_string()))?
                .filter(|session| !session.closed && !session.closing)
        {
            let session_id = existing.handle.session_id.clone();
            let mut switched = false;
            if existing.current_role() != role {
                match self.sessions.switch_agent(&session_id, role.as_str()).await {
                    Ok(()) => switched = true,
                    Err(error) if session_gone(&error) => {
                        if let Err(close_error) =
                            self.session_store.record_closed(&session_id).await
                        {
                            tracing::warn!(
                                session = %session_id,
                                "recording the gone reused session closed failed: {close_error}"
                            );
                        }
                        // Fall through to opening a fresh session.
                        return self
                            .open_fresh_session_info(&ticket, role, model, directory, id)
                            .await;
                    }
                    Err(error) => {
                        return Err(MutationError::new(
                            "gateway",
                            format!(
                                "failed to switch session {session_id} to the {role} agent: {error}"
                            ),
                        ));
                    }
                }
            }
            let desired_model = model.clone().or_else(|| existing.handle.model.clone());
            if existing.handle.model != desired_model {
                match self
                    .sessions
                    .switch_model(&session_id, desired_model.as_deref().unwrap_or_default())
                    .await
                {
                    Ok(()) => switched = true,
                    Err(error) if session_gone(&error) => {
                        if let Err(close_error) =
                            self.session_store.record_closed(&session_id).await
                        {
                            tracing::warn!(
                                session = %session_id,
                                "recording the gone reused session closed failed: {close_error}"
                            );
                        }
                        return self
                            .open_fresh_session_info(&ticket, role, model, directory, id)
                            .await;
                    }
                    Err(error) => {
                        return Err(MutationError::new(
                            "gateway",
                            format!("failed to switch session {session_id} model: {error}"),
                        ));
                    }
                }
            }
            let at = chrono::Utc::now();
            self.session_store
                .mark_step_started(&session_id, at)
                .await
                .map_err(|error| MutationError::new("storage", error.to_string()))?;
            if switched {
                self.session_store
                    .record_switch(&session_id, role, desired_model.as_deref())
                    .await
                    .map_err(|error| MutationError::new("storage", error.to_string()))?;
            }
            existing.handle.role = role;
            existing.handle.model = desired_model;
            self.registry.insert(existing.handle.clone());
            self.registry
                .update_role(&session_id, role, existing.handle.model.as_deref());
            let record = self
                .session_store
                .list_session_records_for_ticket(id)
                .await
                .ok()
                .and_then(|records| {
                    records
                        .into_iter()
                        .find(|record| record.handle.session_id == session_id)
                });
            let (history, current_role, current_model) = match record {
                Some(record) => (
                    role_history_slugs(&record),
                    record.current_role(),
                    record.handle.model,
                ),
                None => (
                    vec![role_slug(role).to_string()],
                    role,
                    existing.handle.model.clone(),
                ),
            };
            self.fanout.publish(BoardEvent::SessionActivity {
                ticket_id: id.to_string(),
                session_id: session_id.clone(),
                generating: false,
            });
            return Ok(SessionInfo {
                session_id,
                ticket_id: id.to_string(),
                role: role_slug(current_role).to_string(),
                model: current_model,
                opened_at: existing.handle.opened_at.to_rfc3339(),
                active: false,
                closed: false,
                closed_at: None,
                role_history: history,
            });
        }
        self.open_fresh_session_info(&ticket, role, model, directory, id)
            .await
    }

    async fn open_fresh_session_info(
        &self,
        _ticket: &Ticket,
        role: ActorRole,
        model: Option<String>,
        directory: String,
        id: TicketId,
    ) -> Result<SessionInfo, MutationError> {
        let handle = self
            .sessions
            .open(SessionRequest {
                ticket_id: id,
                role,
                model,
                // Per-ticket addressing (design D4): the session opens in the
                // ticket's own project, not wherever the boot binding points.
                directory: Some(directory.clone()),
            })
            .await
            .map_err(|e| MutationError::new("gateway", e.to_string()))?;
        self.registry.insert(handle.clone());
        if let Err(e) = self
            .session_store
            .record_opened_in(&handle, Some(&directory))
            .await
        {
            tracing::warn!(session = %handle.session_id, "recording opened session failed: {e}");
        }
        self.fanout.publish(BoardEvent::SessionActivity {
            ticket_id: id.to_string(),
            session_id: handle.session_id.clone(),
            generating: false,
        });
        Ok(SessionInfo {
            session_id: handle.session_id,
            ticket_id: handle.ticket_id.to_string(),
            role: role_slug(handle.role).to_string(),
            model: handle.model,
            opened_at: handle.opened_at.to_rfc3339(),
            active: false,
            closed: false,
            closed_at: None,
            role_history: vec![role_slug(handle.role).to_string()],
        })
    }

    /// Stop every open session linked to a ticket: snapshot the transcripts,
    /// close the sessions, keep the ticket's status. Reuses the same
    /// finalization routine terminal transitions use; snapshot failures leave
    /// the affected session open.
    pub async fn stop_sessions(&self, id: TicketId) -> Result<u32, MutationError> {
        let ticket = self.ticket(id).await?;
        self.ensure_ticket_in_active_project(&ticket)?;
        let closed = self
            .finalize_ticket_sessions(id)
            .await
            .map_err(|error| MutationError::new("storage", error))?;
        if closed > 0 {
            self.fanout.publish(BoardEvent::SessionActivity {
                ticket_id: id.to_string(),
                session_id: String::new(),
                generating: false,
            });
            let ticket = self.ticket(id).await?;
            self.fanout.publish(BoardEvent::TicketUpdated {
                ticket_id: id.to_string(),
                status: ticket.status.to_string(),
            });
        }
        Ok(closed)
    }

    /// Snapshot one session's transcript into the durable fallback (audit-
    /// factory-runs design D2/D3). Shared by the orchestrator's finalizer port
    /// and terminal-transition finalization.
    pub async fn snapshot_session_transcript(&self, session_id: &str) -> Result<(), String> {
        let _guard = self.registry.finalization_lock.lock().await;
        match self.snapshot_session_transcript_locked(session_id).await {
            Ok(()) => Ok(()),
            // Design D7: a typed 404 means the remote session is already gone.
            // Best-effort callers treat it as success while any existing
            // durable rows remain untouched.
            Err(error) if error.is_remote_gone() => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn snapshot_session_transcript_locked(
        &self,
        session_id: &str,
    ) -> Result<(), TranscriptFetchError> {
        for _ in 0..3 {
            let expected = self
                .transcripts
                .read(session_id)
                .await
                .map_err(|error| TranscriptFetchError::Other(error.to_string()))?;
            let live_messages = self.fetch_all_messages_typed(session_id).await?;
            let mut snapshot: Vec<TranscriptEntry> =
                live_messages.iter().filter_map(store_entry).collect();
            // Neither an empty live list nor a nonempty live list containing
            // only unrenderable rows may erase a previously durable snapshot.
            if snapshot.is_empty() && !expected.is_empty() {
                return Err(TranscriptFetchError::Other(
                    "live transcript has no renderable entries; refusing snapshot replacement"
                        .to_string(),
                ));
            }
            snapshot.sort_by_key(|entry| entry.at);
            // Design D6: a ticket with meaningful context (intake, linked
            // proposal, or current-state docs) gets one dedicated context entry
            // ordered at the session's opened-at (or earliest message time).
            if let Some((ticket, opened_at)) = self.session_ticket(session_id).await
                && let Some(context) =
                    ticket_context_entry(&ticket, opened_at, snapshot.first().map(|entry| entry.at))
            {
                let existing = snapshot
                    .iter()
                    .find(|entry| entry.speaker == "context" && entry.content == context.content)
                    .cloned();
                snapshot.retain(|entry| entry.speaker != "context");
                snapshot.push(existing.unwrap_or(context));
                snapshot.sort_by(|a, b| {
                    a.at.cmp(&b.at)
                        .then_with(|| (b.speaker == "context").cmp(&(a.speaker == "context")))
                });
            }
            if self
                .transcripts
                .replace(session_id, &expected, &snapshot)
                .await
                .map_err(|error| TranscriptFetchError::Other(error.to_string()))?
            {
                return Ok(());
            }
        }
        Err(TranscriptFetchError::Other(
            "transcript changed during snapshot".to_string(),
        ))
    }

    /// Finalize every open session linked to a ticket (audit-factory-runs
    /// design D3): registry entries plus persisted open records, deduplicated.
    /// Each session is snapshotted first; only a successful snapshot closes
    /// OpenCode, records persisted closure, and marks the live registry
    /// entry closed. A snapshot failure logs a warning and leaves that session
    /// open for a later retry; repeated calls skip already-closed sessions.
    pub async fn finalize_ticket_sessions(&self, id: TicketId) -> Result<u32, String> {
        let _guard = self.registry.finalization_lock.lock().await;
        let mut open_ids: Vec<String> = self
            .registry
            .open_for_ticket(&id)
            .into_iter()
            .map(|entry| entry.session_id)
            .collect();
        let mut seen: HashSet<String> = open_ids.iter().cloned().collect();
        let mut closing_phases: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        for record in self
            .session_store
            .list_session_records_for_ticket(id)
            .await
            .map_err(|e| e.to_string())?
        {
            if !record.closed && seen.insert(record.handle.session_id.clone()) {
                open_ids.push(record.handle.session_id.clone());
            }
            if record.closing {
                closing_phases.insert(record.handle.session_id.clone(), record.closing_phase);
            }
        }

        let mut closed = 0u32;
        for session_id in open_ids {
            let phase = closing_phases
                .get(&session_id)
                .and_then(|phase| phase.as_deref());
            let mut remote_confirmed =
                phase == Some("remote_closed") || self.registry.remote_closed(&session_id);

            if !remote_confirmed {
                // snapshot_saved means the snapshot is durable but remote DELETE
                // remains ambiguous.  Resnapshot on this retry so a failed DELETE
                // cannot omit transcript growth after the first snapshot.
                let snapshot_result = self.snapshot_session_transcript_locked(&session_id).await;
                if let Err(error) = snapshot_result {
                    let remote_is_gone = if error.is_remote_gone() {
                        tracing::debug!(
                            session = %session_id,
                            "remote session already gone during snapshot; finalizing session record"
                        );
                        true
                    } else {
                        // Secondary confirmation for a non-404 snapshot failure
                        // (for example an empty/unrenderable live list): only a
                        // prior durable snapshot_saved marker permits probing
                        // the remote session.
                        let has_snapshot_marker = closing_phases
                            .get(&session_id)
                            .and_then(|phase| phase.as_deref())
                            == Some("snapshot_saved");
                        if has_snapshot_marker {
                            matches!(
                                self.client.get_session(&session_id).await,
                                Err(unicron_opencode_client::ClientError::Status {
                                    status: 404,
                                    ..
                                })
                            )
                        } else {
                            false
                        }
                    };
                    if remote_is_gone {
                        self.registry.mark_remote_closed(&session_id);
                        remote_confirmed = true;
                        if let Err(error) = self.session_store.mark_remote_closed(&session_id).await
                        {
                            tracing::warn!(
                                session = %session_id,
                                "recording confirmed remote absence failed; in-process marker remains for closure retry: {error}"
                            );
                        }
                    } else {
                        tracing::warn!(
                            session = %session_id,
                            "saving transcript snapshot failed; leaving session open: {error}"
                        );
                        continue;
                    }
                } else if let Err(error) = self.session_store.mark_closing(&session_id).await {
                    tracing::warn!(
                        session = %session_id,
                        "persisting pre-delete closure marker failed; leaving session open: {error}"
                    );
                    continue;
                }

                if !remote_confirmed {
                    match self.sessions.close(&session_id).await {
                        Ok(()) => {}
                        Err(GatewayError::SessionNotFound(_))
                        | Err(GatewayError::SessionClosed(_)) => {}
                        Err(error) => {
                            tracing::warn!(
                                session = %session_id,
                                "closing remote session failed; durable closing marker remains for retry: {error}"
                            );
                            continue;
                        }
                    }

                    // Set the in-process marker immediately after DELETE success.
                    // A later DB outage must not make this process DELETE again.
                    self.registry.mark_remote_closed(&session_id);
                    remote_confirmed = true;
                    if let Err(error) = self.session_store.mark_remote_closed(&session_id).await {
                        tracing::warn!(
                            session = %session_id,
                            "recording remote-close phase failed after DELETE; retaining in-process marker for closure retry: {error}"
                        );
                    }
                }
            }

            if let Err(error) = self.session_store.record_closed(&session_id).await {
                tracing::warn!(
                    session = %session_id,
                    "recording closed session failed after remote close; durable closing marker remains for retry: {error}"
                );
                continue;
            }
            self.registry.mark_closed(&session_id);
            self.fanout.publish(BoardEvent::SessionActivity {
                ticket_id: id.to_string(),
                session_id: session_id.clone(),
                generating: false,
            });
            closed += 1;
        }
        Ok(closed)
    }

    // --- helpers ------------------------------------------------------------

    /// Resolve a session's ticket and the session's opened-at time, using the
    /// live registry first and the persisted session records as the fallback.
    async fn session_ticket(
        &self,
        session_id: &str,
    ) -> Option<(Ticket, Option<chrono::DateTime<chrono::Utc>>)> {
        if let Some(ticket_id) = self.registry.ticket_of(session_id) {
            let opened_at = self
                .registry
                .list_for_ticket(&ticket_id)
                .into_iter()
                .find(|entry| entry.session_id == session_id)
                .map(|entry| entry.opened_at);
            let ticket = self.tickets.get(ticket_id).await.ok().flatten()?;
            return Some((ticket, opened_at));
        }
        let tickets = self.tickets.list().await.ok()?;
        for ticket in tickets {
            let Ok(records) = self
                .session_store
                .list_session_records_for_ticket(ticket.id)
                .await
            else {
                continue;
            };
            if let Some(record) = records
                .into_iter()
                .find(|record| record.handle.session_id == session_id)
            {
                return Some((ticket, Some(record.handle.opened_at)));
            }
        }
        None
    }

    /// Applies automatic approval across the active project's tickets when the
    /// setting is turned on (design D2): unapproved linked proposals are
    /// approved, and tickets blocked on `proposal_approval` are approved and
    /// resumed to their prior status (which republishes the work trigger).
    /// The caller holds [`Self::binding_lock`]; every save goes through
    /// [`Self::save_and_publish_locked`] so CAS and publishes stay consistent.
    async fn sweep_auto_approve_locked(&self) -> Result<(), MutationError> {
        let Some(active) = self.project.get() else {
            return Ok(());
        };
        let tickets = self
            .tickets
            .list()
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        for mut ticket in tickets {
            if !self.ticket_in_project(&ticket, &active) {
                continue;
            }
            let blocked_proposal_approval = ticket.status == Status::Blocked
                && ticket
                    .blocked
                    .as_ref()
                    .is_some_and(|blocked| blocked.case == EscalationCase::ProposalApproval);
            if ticket.status == Status::Done
                || (ticket.status == Status::Blocked && !blocked_proposal_approval)
            {
                continue;
            }
            let has_proposal = ticket
                .openspec
                .as_ref()
                .is_some_and(|link| link.proposal.is_some());
            if !has_proposal {
                continue;
            }
            if !blocked_proposal_approval && ticket.approval.is_some() {
                continue;
            }
            if self
                .auto_approval_step_in_flight(&ticket)
                .await
                .map_err(|e| MutationError::new("storage", e.to_string()))?
            {
                tracing::debug!(
                    ticket = %ticket.id,
                    "deferring automatic proposal approval: a step session is in flight"
                );
                continue;
            }
            if ticket.approval.is_none() {
                ticket.approve_proposal_automatically();
            }
            if blocked_proposal_approval {
                resume(&mut ticket, Actor::system())
                    .map_err(|error| MutationError::new("invalid_state", error.to_string()))?;
            }
            if let Err(error) = self.save_and_publish_locked(&mut ticket).await {
                tracing::warn!(
                    ticket = %ticket.id,
                    "auto-approving the proposal during the settings sweep failed: {error}"
                );
            }
        }
        Ok(())
    }

    async fn ticket(&self, id: TicketId) -> Result<Ticket, MutationError> {
        self.tickets
            .get(id)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?
            .ok_or_else(|| MutationError::new("ticket_not_found", format!("ticket {id} not found")))
    }

    async fn save_and_publish(&self, ticket: &mut Ticket) -> Result<(), MutationError> {
        let _guard = self.lock_binding().await;
        self.save_and_publish_locked(ticket).await
    }

    /// The body of [`Self::save_and_publish`] for callers already holding
    /// [`Self::binding_lock`].
    pub(crate) async fn save_and_publish_locked(
        &self,
        ticket: &mut Ticket,
    ) -> Result<(), MutationError> {
        // The prior status decides whether the change delegates to an agent:
        // triggers publish only on status changes (a repeated trigger would
        // run the same step twice). A failed prior read is a real storage
        // problem — refusing the save beats guessing at the trigger (bug 2).
        let prior_status = match self.tickets.get(ticket.id).await {
            Ok(stored) => stored.map(|stored| stored.status),
            Err(error) => return Err(MutationError::new("storage", error.to_string())),
        };
        let will_trigger = prior_status.is_some_and(|prior| prior != ticket.status)
            && ticket.status.default_role().is_some();
        if will_trigger {
            // A transition that delegates to an agent works the ticket's
            // project: backfill any missing bootstrap pieces first and refuse
            // the transition if that fails, before anything is persisted.
            self.ensure_ticket_project_bootstrapped_locked(ticket)
                .await?;
        }
        self.tickets
            .save(ticket)
            .await
            .map_err(|e| MutationError::new("storage", e.to_string()))?;
        let entered_terminal = prior_status.is_some_and(|prior| prior != ticket.status)
            && matches!(ticket.status, Status::Done | Status::Blocked);
        if entered_terminal && let Err(error) = self.finalize_ticket_sessions(ticket.id).await {
            tracing::warn!(
                ticket = %ticket.id,
                status = %ticket.status,
                "finalizing ticket sessions failed: {error}"
            );
        }
        self.fanout.publish(BoardEvent::TicketUpdated {
            ticket_id: ticket.id.to_string(),
            status: ticket.status.to_string(),
        });
        // A fresh ticket has no prior status: its trigger is published
        // directly by `create_ticket`. A repeated trigger for an unchanged
        // status would run the same step twice. When a ticket reaches Done or
        // Blocked, its active-window slot frees (neither status occupies a
        // slot), so wake the next eligible ticket(s) in work order. A resumed
        // ticket leaving Blocked publishes its own status trigger when it is
        // inside the active window.
        if prior_status.is_some() && prior_status != Some(ticket.status) {
            if matches!(ticket.status, Status::Done | Status::Blocked) {
                if let Err(error) = self
                    .wake_next_ordered_ticket_after_done_locked(ticket, false)
                    .await
                {
                    tracing::warn!(
                        ticket = %ticket.id,
                        status = %ticket.status,
                        "waking the next eligible tickets after a terminal status failed: {error}"
                    );
                }
            } else {
                self.publish_status_trigger(ticket).await;
            }
        }
        Ok(())
    }

    /// Ordered wake-up for a ticket durably saved as `Done` (or `Blocked`) by
    /// a caller that does not hold the binding lock. The production runner's
    /// completion hook calls this after its direct repository save. Respects
    /// the live active project binding, the completed ticket's project, the
    /// project's active-ticket window, whether each status invokes a role, and
    /// the trigger sink; publishes triggers for every eligible active-window
    /// ticket not already in flight and returns the first woken ticket id.
    pub async fn wake_next_ordered_ticket_after_done(
        &self,
        completed: &Ticket,
    ) -> Result<Option<TicketId>, MutationError> {
        let _guard = self.lock_binding().await;
        self.wake_next_ordered_ticket_after_done_locked(completed, true)
            .await
    }

    /// The body of [`Self::wake_next_ordered_ticket_after_done`] for callers
    /// already holding the binding lock. `require_active_project` is true for
    /// the runner completion hook (an inactive project's trigger is not
    /// dispatched) and false for the pre-existing AppServices save path that
    /// already woke the completed ticket's project.
    async fn wake_next_ordered_ticket_after_done_locked(
        &self,
        completed: &Ticket,
        require_active_project: bool,
    ) -> Result<Option<TicketId>, MutationError> {
        if !matches!(completed.status, Status::Done | Status::Blocked) {
            return Ok(None);
        }
        let Some(project) = self.ticket_project(completed) else {
            return Ok(None);
        };
        if require_active_project && self.project.get().as_deref() != Some(project.as_path()) {
            return Ok(None);
        }
        let window = self
            .active_unfinished_ticket_ids_in_project(&project)
            .await
            .map_err(|error| MutationError::new("storage", error.to_string()))?;
        if window.is_empty() || self.triggers.is_none() {
            return Ok(None);
        }
        let mut first_woken = None;
        for id in window {
            let Some(ticket) = self
                .tickets
                .get(id)
                .await
                .map_err(|error| MutationError::new("storage", error.to_string()))?
            else {
                continue;
            };
            if ticket.status.default_role().is_none() {
                continue;
            }
            let in_flight = self
                .ticket_step_in_flight(&ticket)
                .await
                .map_err(|error| MutationError::new("storage", error.to_string()))?;
            if in_flight {
                continue;
            }
            self.publish_trigger_raw(&ticket);
            if first_woken.is_none() {
                first_woken = Some(ticket.id);
            }
        }
        Ok(first_woken)
    }

    fn publish_trigger_raw(&self, ticket: &Ticket) {
        let Some(sink) = &self.triggers else {
            return;
        };
        if ticket.status.default_role().is_none() {
            return;
        }
        sink.publish_trigger(WorkTrigger::for_status(ticket.id, ticket.status));
    }

    /// Delegates a status to the orchestrator lane: publishes the work
    /// trigger for the status's configured role, but only when the ticket is
    /// inside its project's active-ticket window (the first configured
    /// unfinished, non-blocked tickets in work order). No-op without a trigger
    /// sink (the in-memory stack has no lane) and for statuses that invoke no
    /// agent role (idea delegates to the planner, done/blocked to nobody).
    pub async fn publish_status_trigger(&self, ticket: &Ticket) {
        if ticket.status.default_role().is_none() {
            return;
        }
        match self.order_refusal_for_ticket(ticket).await {
            Ok(None) => self.publish_trigger_raw(ticket),
            Ok(Some(refusal)) => {
                tracing::debug!(
                    ticket = %ticket.id,
                    reason = %refusal.message,
                    "work-order gate suppressed the status trigger"
                );
            }
            Err(error) => {
                tracing::warn!(
                    ticket = %ticket.id,
                    %error,
                    "checking work order before publishing the status trigger failed"
                );
            }
        }
    }

    fn summary(&self, ticket: &Ticket) -> TicketSummary {
        let sessions = self.registry.list_for_ticket(&ticket.id);
        TicketSummary {
            id: ticket.id.to_string(),
            title: ticket.title.clone(),
            status: ticket.status.to_string(),
            work_order: ticket.work_order,
            change_id: ticket.openspec.as_ref().map(|o| o.change_id.clone()),
            has_proposal: ticket
                .openspec
                .as_ref()
                .map(|o| o.proposal.is_some())
                .unwrap_or(false),
            dashboard_facing: ticket.dashboard_facing,
            blocked: ticket.blocked.as_ref().map(blocked_info),
            active: self.registry.is_ticket_working(&ticket.id)
                || sessions.iter().any(|entry| entry.active && !entry.closed),
            session_count: sessions.len() as u32,
            updated_at: ticket.updated_at.to_rfc3339(),
        }
    }

    /// The project directory a ticket addresses (design D4): its own stamped
    /// project when it carries one, else the boot binding (legacy rows that
    /// predate the stamp — exactly where they lived before). The boot
    /// binding, not the live handle: the runner and the session gateway fall
    /// back to the boot-time value too (`RunnerOptions.factory_root`, the
    /// gateway's constructor directory), so the server's own reads must
    /// agree with them — after a switch A→B a live-binding fallback would
    /// attach project B's documents to a legacy ticket that works in A.
    /// `no_project` when neither: there is nowhere to look.
    fn project_dir_for(&self, ticket: &Ticket) -> Result<PathBuf, MutationError> {
        ticket
            .project
            .as_deref()
            .map(PathBuf::from)
            .or_else(|| self.boot_binding.clone())
            .ok_or_else(|| MutationError::new("no_project", "no factory project bound"))
    }

    /// The OpenSpec change directory a ticket addresses: its project (stamp
    /// first, boot binding as the legacy fallback) plus the change id.
    fn change_dir_for(&self, ticket: &Ticket, change_id: &str) -> Result<PathBuf, MutationError> {
        Ok(self
            .project_dir_for(ticket)?
            .join("openspec")
            .join("changes")
            .join(change_id))
    }

    /// Derives the Definition-of-Ready gate inputs from the OpenSpec change
    /// on disk (resolved ambiguity R1): the atomicity review reads the
    /// change's `checklist.md` or `tasks.md` — its presence is the breakdown evidence —
    /// and the current-state doc is seeded from `design.md`, falling back to
    /// `design-notes.md`. A change without those docs skips the input; the
    /// gate then reports it as an unmet criterion instead of guessing.
    async fn derive_ready_inputs(&self, ticket: &mut Ticket) {
        let Some(change_id) = ticket.openspec.as_ref().map(|link| link.change_id.clone()) else {
            return;
        };
        let dir = match self.change_dir_for(ticket, &change_id) {
            Ok(dir) => dir,
            // No project anywhere (an unbound legacy row): there is no change
            // directory to read — the gate then reports the missing inputs
            // instead of guessing.
            Err(_) => return,
        };
        let breakdown = match self.read_change_doc(&dir, "checklist.md").await {
            Some(checklist) => Some(checklist),
            None => self.read_change_doc(&dir, "tasks.md").await,
        };
        if let Some(breakdown) = breakdown {
            let lines = breakdown.content.lines().count();
            let rationale = format!(
                "the change's {} is present ({lines} lines of task breakdown)",
                breakdown.name
            );
            // Idempotent re-derivation (reconcile refresh): unchanged inputs
            // must not churn timestamps or bump the ticket version.
            let unchanged = ticket
                .atomicity
                .as_ref()
                .is_some_and(|verdict| verdict.atomic && verdict.rationale == rationale);
            if !unchanged
                && ticket
                    .atomicity
                    .as_ref()
                    .is_none_or(|verdict| verdict.decided_by.role == ActorRole::System)
            {
                ticket.record_atomicity(true, rationale, Actor::system());
            }
        }
        let current_state_doc = match self.read_change_doc(&dir, "design.md").await {
            Some(design) => Some(design),
            None => self.read_change_doc(&dir, "design-notes.md").await,
        };
        if let Some(doc) = current_state_doc
            && ticket.current_state_doc.as_deref() != Some(doc.content.as_str())
        {
            ticket.write_current_state_doc(doc.content);
        }
        // Design D1: attach the change's verification plan when parseable; a
        // missing/malformed file clears a stale plan so the DoR gate refuses
        // with its unmet criterion instead of letting stale evidence through.
        match tokio::fs::read_to_string(dir.join("verification-plan.json")).await {
            Ok(raw) => match serde_json::from_str::<unicron_core::VerificationPlan>(&raw) {
                Ok(plan) => {
                    if ticket.verification_plan.as_ref() != Some(&plan) {
                        ticket.attach_verification_plan(plan);
                    }
                }
                Err(_) => {
                    if ticket.verification_plan.is_some() {
                        ticket.verification_plan = None;
                        ticket.updated_at = chrono::Utc::now();
                    }
                }
            },
            Err(_) => {
                if ticket.verification_plan.is_some() {
                    ticket.verification_plan = None;
                    ticket.updated_at = chrono::Utc::now();
                }
            }
        }
        // Canonical environment preflight: attach when parseable, clear any
        // stale preflight when missing/malformed so DoR refuses instead of
        // consuming stale evidence. Only `NotFound` clears the recorded
        // diagnostic: other read failures (invalid UTF-8, permissions) keep
        // the previously persisted diagnostic or record the contextual read
        // error, matching `read_environment_preflight_detailed`.
        let preflight_path = dir.join("environment-preflight.json");
        match tokio::fs::read_to_string(&preflight_path).await {
            Ok(raw) => match unicron_core::EnvironmentPreflight::parse(&raw) {
                Ok(preflight) => {
                    if ticket.environment_preflight.as_ref() != Some(&preflight)
                        || ticket.environment_preflight_error.is_some()
                    {
                        ticket.attach_environment_preflight(preflight);
                    }
                }
                Err(error) => {
                    if ticket.environment_preflight.is_some()
                        || ticket.environment_preflight_error.as_deref() != Some(error.as_str())
                    {
                        ticket.clear_environment_preflight(Some(error));
                    }
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if ticket.environment_preflight.is_some()
                    || ticket.environment_preflight_error.is_some()
                {
                    ticket.clear_environment_preflight(None);
                }
            }
            Err(error) => {
                let diagnostic = ticket
                    .environment_preflight_error
                    .clone()
                    .filter(|existing| !existing.trim().is_empty())
                    .unwrap_or_else(|| {
                        format!(
                            "reading environment preflight `{}`: {error}",
                            preflight_path.display()
                        )
                    });
                if ticket.environment_preflight.is_some()
                    || ticket.environment_preflight_error.as_deref() != Some(diagnostic.as_str())
                {
                    ticket.clear_environment_preflight(Some(diagnostic));
                }
            }
        }
    }

    /// Runs PRD discovery over uploaded documents as a preview: deterministic
    /// extraction, bestpractices-guided atomic idea drafting, and Lean proof
    /// verification against the actual stored source bytes. Verified results
    /// are stored with no tickets or triggers created; callers explicitly
    /// promote selected idea candidates with [`Self::prd_discovery_promote`].
    /// A refused proof creates no tickets and returns a `prd_discovery` gate
    /// refusal.
    pub async fn prd_discovery(
        &self,
        files: Vec<PrdFile>,
    ) -> Result<crate::dto::PrdDiscoveryRecordDto, MutationError> {
        let binding = self.project.get().ok_or_else(|| {
            MutationError::new(
                "no_project",
                "no factory project bound — create a project first",
            )
        })?;
        self.ensure_project_bootstrapped(&binding).await?;
        let library_ids: Option<Vec<String>> =
            self.best_practices_library.as_ref().map(|library| {
                library
                    .documents()
                    .iter()
                    .map(|document| document.id.clone())
                    .collect()
            });
        let guideline_documents = resolve_guideline_documents(library_ids.as_deref());
        let discovery_id = new_discovery_id();

        let prepared = {
            let discovery_id = discovery_id.clone();
            tokio::task::spawn_blocking(move || {
                prepare_discovery(&discovery_id, files, guideline_documents)
            })
            .await
            .map_err(|error| {
                MutationError::internal(format!("PRD discovery preparation panicked: {error}"))
            })?
            .map_err(map_prd_error)?
        };

        let project_root = binding.clone();
        let verifier = self.prd_proof_verifier.clone();
        let (manifest, proof) = tokio::task::spawn_blocking(
            move || -> Result<(PrdDiscoveryManifest, PrdDiscoveryProofResult), PrdError> {
                let prepared_manifest = prepared.manifest;
                let dir = discovery_dir(&project_root, &prepared_manifest.discovery_id)?;
                let store_result = (|| -> Result<(), PrdError> {
                    for source_file in &prepared.source_files {
                        write_discovery_source(
                            &project_root,
                            &prepared_manifest.discovery_id,
                            &source_file.stored_path,
                            &source_file.bytes,
                        )?;
                    }
                    write_manifest(&project_root, &prepared_manifest)?;
                    Ok(())
                })();
                if let Err(error) = store_result {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(error);
                }
                let mut manifest = prepared_manifest;
                let proof = match verifier {
                    Some(verifier) => {
                        verifier.verify(&project_root, &manifest.discovery_id)
                    }
                    None => PrdDiscoveryProofResult::failed(
                        &manifest.discovery_id,
                        "isolated Lean PRD discovery verifier is unavailable: no verifier socket configured",
                    ),
                };
                manifest.proof = Some(proof.clone());
                write_manifest(&project_root, &manifest)?;
                Ok((manifest, proof))
            },
        )
        .await
        .map_err(|error| {
            MutationError::internal(format!("PRD discovery verification panicked: {error}"))
        })?
        .map_err(map_prd_error)?;

        if !proof.verified {
            let mut unmet = coverage_gaps(&manifest);
            if let Some(error) = &proof.error {
                unmet.push(error.clone());
            }
            if unmet.is_empty() {
                unmet.push("PRD discovery coverage proof did not verify".to_string());
            }
            let message = proof
                .error
                .clone()
                .unwrap_or_else(|| "PRD discovery coverage proof did not verify".to_string());
            return Err(MutationError::new("gate_refused", message)
                .with_gate("prd_discovery")
                .with_unmet_criteria(unmet));
        }

        Ok(crate::prd::record_dto(&manifest))
    }

    /// Promotes explicitly selected idea candidates from a verified PRD
    /// discovery into `idea` tickets. Selecting any candidate selects its
    /// whole derived promotion group, iterating selected groups in evaluated
    /// work order; groups containing any already-promoted idea are skipped
    /// idempotently. At most [`MAX_PRD_PROMOTE_IDEAS`] candidates may be
    /// selected per request.
    ///
    /// Promotions serialize per `(project, discovery)` rather than on the
    /// global binding lock, so slow Lean re-verification does not block
    /// unrelated binding-sensitive operations. After verification completes,
    /// the global binding lock is acquired briefly to recheck the active
    /// binding and current manifest/proof inputs before tickets are created.
    pub async fn prd_discovery_promote(
        &self,
        discovery_id: &str,
        idea_ids: Vec<String>,
    ) -> Result<crate::dto::PrdDiscoveryRecordDto, MutationError> {
        // Snapshot the active binding under a brief global lock. Verification
        // runs outside that lock, so capture the binding it must verify and
        // stamp tickets with, then recheck it before committing.
        let binding = {
            let _guard = self.lock_binding().await;
            self.project.get().ok_or_else(|| {
                MutationError::new(
                    "no_project",
                    "no factory project bound — create a project first",
                )
            })?
        };
        if !valid_discovery_id(discovery_id) {
            return Err(MutationError::new(
                "invalid_input",
                format!("invalid PRD discovery id `{discovery_id}`"),
            ));
        }
        self.prd_discovery_promote_locked(&binding, discovery_id, idea_ids)
            .await
    }

    /// Shared manual/automatic promotion wrapper. Serializes promotions per
    /// `(project, discovery)`, verifies outside the global binding lock, then
    /// briefly acquires [`Self::binding_lock`] to recheck the active binding
    /// and manifest/proof inputs before creating tickets and writing markers.
    async fn prd_discovery_promote_locked(
        &self,
        binding: &Path,
        discovery_id: &str,
        idea_ids: Vec<String>,
    ) -> Result<crate::dto::PrdDiscoveryRecordDto, MutationError> {
        let promotion_lock = self.binding_lock.promotion_lock(binding, discovery_id);
        let promotion_guard = promotion_lock.lock_owned().await;
        self.prd_discovery_promote_guarded(binding, discovery_id, idea_ids, promotion_guard)
            .await
    }

    /// Promotion body for callers already holding the per-`(project,
    /// discovery)` promotion guard. Keeps that guard alive for the whole
    /// load/verify/commit sequence while releasing the global binding lock
    /// during verification.
    async fn prd_discovery_promote_guarded(
        &self,
        binding: &Path,
        discovery_id: &str,
        idea_ids: Vec<String>,
        _promotion_guard: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<crate::dto::PrdDiscoveryRecordDto, MutationError> {
        let binding = binding.to_path_buf();
        let id = discovery_id.to_string();

        let load_binding = binding.clone();
        let load_id = id.clone();
        let mut manifest =
            tokio::task::spawn_blocking(move || -> Result<PrdDiscoveryManifest, MutationError> {
                let dir = discovery_dir(&load_binding, &load_id).map_err(map_prd_error)?;
                if !dir.join(unicron_core::PRD_DISCOVERY_MANIFEST).is_file() {
                    return Err(MutationError::new(
                        "not_found",
                        format!("PRD discovery `{load_id}` not found"),
                    ));
                }
                load_manifest(&load_binding, &load_id)
                    .map_err(|error| MutationError::new("storage", error))
            })
            .await
            .map_err(|error| {
                MutationError::internal(format!("PRD discovery load panicked: {error}"))
            })??;

        // Validate the requested selection before any proof metadata check or
        // verifier invocation so empty, unknown, and over-limit requests fail
        // fast without waiting on expensive verification.
        let mut selected: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for raw in idea_ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if seen.insert(trimmed.to_string()) {
                selected.push(trimmed.to_string());
            }
        }
        if selected.is_empty() {
            return Err(MutationError::new(
                "invalid_input",
                "select at least one idea candidate to promote",
            ));
        }
        if selected.len() > MAX_PRD_PROMOTE_IDEAS {
            return Err(MutationError::new(
                "invalid_input",
                format!(
                    "selected {} idea candidates exceeds the promotion limit of {MAX_PRD_PROMOTE_IDEAS} per request; select at most {MAX_PRD_PROMOTE_IDEAS} candidates at a time",
                    selected.len()
                ),
            ));
        }
        let known_ideas: HashSet<&str> =
            manifest.ideas.iter().map(|idea| idea.id.as_str()).collect();
        let unknown: Vec<&str> = selected
            .iter()
            .map(String::as_str)
            .filter(|idea_id| !known_ideas.contains(idea_id))
            .collect();
        if !unknown.is_empty() {
            return Err(MutationError::new(
                "invalid_input",
                format!("unknown idea candidate(s): {}", unknown.join(", ")),
            ));
        }

        if !manifest.proof.as_ref().is_some_and(|proof| proof.verified) {
            let mut unmet = coverage_gaps(&manifest);
            let message = manifest
                .proof
                .as_ref()
                .and_then(|proof| proof.error.clone())
                .unwrap_or_else(|| {
                    "PRD discovery coverage proof has not been verified".to_string()
                });
            if !unmet.contains(&message) {
                unmet.push(message.clone());
            }
            return Err(MutationError::new("gate_refused", message)
                .with_gate("prd_discovery")
                .with_unmet_criteria(unmet));
        }

        // The stored `verified` flag alone is not evidence about the current
        // manifest or stored source bytes: reject a proof whose declared
        // metadata no longer matches the manifest, then reverify the current
        // inputs with the configured verifier. Production fails closed when
        // no verifier is configured rather than degrading to structural-only
        // verification. Gate refusals happen before any ticket or trigger is
        // created.
        let stale_proof = stale_proof_failures(&manifest);
        if !stale_proof.is_empty() {
            let message = stale_proof[0].clone();
            let mut unmet = coverage_gaps(&manifest);
            for failure in stale_proof {
                if !unmet.contains(&failure) {
                    unmet.push(failure);
                }
            }
            return Err(MutationError::new("gate_refused", message)
                .with_gate("prd_discovery")
                .with_unmet_criteria(unmet));
        }
        let snapshot = manifest.clone();
        let verify_root = binding.clone();
        let verify_id = id.clone();
        let verifier = self.prd_proof_verifier.clone();
        let reverified = tokio::task::spawn_blocking(move || match verifier {
            Some(verifier) => verifier.verify(&verify_root, &verify_id),
            None => PrdDiscoveryProofResult::failed(
                &verify_id,
                "no PRD proof verifier configured; Lean verification is required",
            ),
        })
        .await
        .map_err(|error| {
            MutationError::internal(format!("PRD discovery verification panicked: {error}"))
        })?;
        if !reverified.verified {
            let mut unmet = coverage_gaps(&manifest);
            if let Some(error) = &reverified.error
                && !unmet.contains(error)
            {
                unmet.push(error.clone());
            }
            let message = reverified.error.clone().unwrap_or_else(|| {
                "PRD discovery coverage proof no longer verifies against the stored sources"
                    .to_string()
            });
            if !unmet.contains(&message) {
                unmet.push(message.clone());
            }
            return Err(MutationError::new("gate_refused", message)
                .with_gate("prd_discovery")
                .with_unmet_criteria(unmet));
        }

        // Recheck the current manifest/proof inputs and stored sources after
        // verification, still outside the global binding lock.
        let recheck_root = binding.clone();
        let recheck_id = id.clone();
        let recheck_snapshot = snapshot.clone();
        let recheck_proof = reverified.clone();
        let fresh_manifest =
            tokio::task::spawn_blocking(move || -> Result<PrdDiscoveryManifest, Vec<String>> {
                recheck_verified_inputs(
                    &recheck_root,
                    &recheck_id,
                    &recheck_snapshot,
                    &recheck_proof,
                )
            })
            .await
            .map_err(|error| {
                MutationError::internal(format!("PRD discovery input recheck panicked: {error}"))
            })?;
        let fresh_manifest = match fresh_manifest {
            Ok(manifest) => manifest,
            Err(failures) => {
                let message = failures
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "PRD discovery verified inputs changed".to_string());
                return Err(MutationError::new("gate_refused", message)
                    .with_gate("prd_discovery")
                    .with_unmet_criteria(failures));
            }
        };

        // Briefly acquire the global binding lock for the commit phase: verify
        // the binding did not change while verification ran, reload the
        // manifest one last time under the lock, then create tickets and
        // record promotions atomically with respect to other binding-sensitive
        // operations. The per-discovery guard remains held throughout.
        let _guard = self.lock_binding().await;
        let active = self.project.get().ok_or_else(|| {
            MutationError::new(
                "no_project",
                "no factory project bound — create a project first",
            )
        })?;
        if active != binding {
            return Err(MutationError::new(
                "wrong_project",
                format!(
                    "active project changed during PRD discovery verification: verified `{}` but active project is `{}`",
                    binding.display(),
                    active.display()
                ),
            ));
        }
        let locked_root = binding.clone();
        let locked_id = id.clone();
        let locked_manifest =
            tokio::task::spawn_blocking(move || -> Result<PrdDiscoveryManifest, MutationError> {
                load_manifest(&locked_root, &locked_id)
                    .map_err(|error| MutationError::new("storage", error))
            })
            .await
            .map_err(|error| {
                MutationError::internal(format!("PRD discovery load panicked: {error}"))
            })??;
        if locked_manifest != fresh_manifest {
            return Err(MutationError::new(
                "gate_refused",
                "PRD discovery manifest changed before tickets could be created",
            )
            .with_gate("prd_discovery")
            .with_unmet_criteria(vec![
                "PRD discovery manifest changed before tickets could be created".to_string(),
            ]));
        }
        let locked_proof_failures = reverified_proof_failures(&reverified, &locked_manifest);
        if !locked_proof_failures.is_empty() {
            let message = locked_proof_failures[0].clone();
            return Err(MutationError::new("gate_refused", message)
                .with_gate("prd_discovery")
                .with_unmet_criteria(locked_proof_failures));
        }
        manifest = locked_manifest;

        // Derive deterministic promotion groups only after the locked manifest
        // has been reverified, and fail before creating any ticket if grouping
        // no longer partitions the atomic ideas and intents cleanly.
        let groups = group_atomic_ideas(&manifest);
        let grouping_gaps = group_coverage_gaps(&manifest, &groups);
        if !grouping_gaps.is_empty() {
            let message = grouping_gaps.first().cloned().unwrap_or_else(|| {
                "PRD discovery promotion grouping failed coverage validation".to_string()
            });
            return Err(MutationError::new("gate_refused", message)
                .with_gate("prd_discovery")
                .with_unmet_criteria(grouping_gaps));
        }

        let selected_set: HashSet<&str> = selected.iter().map(String::as_str).collect();
        let mut promoted: HashSet<String> = manifest
            .created_tickets
            .iter()
            .flat_map(|ticket| ticket.promoted_idea_ids())
            .collect();
        // Selecting any idea selects its whole group. Groups containing any
        // already-promoted idea are skipped idempotently, including legacy
        // promoted tickets carrying only their anchor idea id.
        let selected_groups: Vec<&unicron_core::prd_discovery::IdeaGroup> = groups
            .iter()
            .filter(|group| {
                group
                    .idea_ids
                    .iter()
                    .any(|idea_id| selected_set.contains(idea_id.as_str()))
                    && !group
                        .idea_ids
                        .iter()
                        .any(|idea_id| promoted.contains(idea_id))
            })
            .collect();
        let source_by_id: HashMap<&str, &SourceDocument> = manifest
            .sources
            .iter()
            .map(|source| (source.id.as_str(), source))
            .collect();
        let intent_by_id: HashMap<&str, &DocumentIntent> = manifest
            .document_intents
            .iter()
            .map(|intent| (intent.id.as_str(), intent))
            .collect();
        // Allocate the batch's ranks and change-id collision set from one
        // lightweight project-scoped read each instead of re-listing the
        // whole repository for every promotion group.
        let project_key = binding.to_string_lossy();
        let include_unstamped = self.boot_binding.as_deref() == Some(binding.as_path());
        let mut next_work_order = self
            .tickets
            .max_work_order_in_project(&project_key, include_unstamped)
            .await
            .map_err(|error| MutationError::new("storage", error.to_string()))?
            .saturating_add(1);
        let taken_change_ids = self.linked_change_ids(&binding).await?;
        for group in selected_groups {
            let mut constraints = Vec::new();
            let mut seen_covers = HashSet::new();
            for intent_id in &group.covers {
                if !seen_covers.insert(intent_id.as_str()) {
                    continue;
                }
                let intent = intent_by_id.get(intent_id.as_str());
                let source = intent.and_then(|intent| source_by_id.get(intent.source_id.as_str()));
                match (intent, source) {
                    (Some(intent), Some(source)) => constraints.push(format!(
                        "{}:{} ({})",
                        source.filename, intent.locator, intent.id
                    )),
                    _ => constraints.push(format!("document intent {intent_id}")),
                }
            }
            let goal = (!group.intents.is_empty())
                .then(|| group.intents.join("\n\n"))
                .filter(|goal| !goal.trim().is_empty());
            let source_excerpt =
                source_excerpt_for_group(&manifest, group, PRD_SOURCE_EXCERPT_MAX_CHARS);
            let intake = match Intake::from_parts(goal, constraints, group.acceptance.clone()) {
                Some(intake) => Some(intake.with_source_excerpt(source_excerpt)),
                None => source_excerpt.and_then(|excerpt| {
                    let excerpt = excerpt.trim();
                    (!excerpt.is_empty()).then(|| Intake {
                        goal: None,
                        constraints: Vec::new(),
                        acceptance: Vec::new(),
                        source_excerpt: Some(excerpt.to_string()),
                    })
                }),
            };
            let stable_id = promotion_ticket_id(&binding, discovery_id, &group.id);
            let existing_ticket = match self.tickets.get(stable_id).await {
                Ok(existing) => existing,
                Err(error) => return Err(MutationError::new("storage", error.to_string())),
            };
            let created = match existing_ticket {
                Some(existing) => CreatedDiscoveryTicket {
                    id: existing.id.to_string(),
                    title: existing.title,
                    idea_id: group.idea_ids.first().cloned().unwrap_or_default(),
                    idea_ids: group.idea_ids.clone(),
                    group_id: Some(group.id.clone()),
                },
                None => {
                    let title = if group.title.trim().is_empty() {
                        let fallback = group
                            .intents
                            .first()
                            .map(String::as_str)
                            .unwrap_or(group.id.as_str())
                            .trim();
                        if fallback.is_empty() {
                            group.id.clone()
                        } else {
                            fallback.chars().take(120).collect()
                        }
                    } else {
                        group.title.clone()
                    };
                    match self
                        .create_ticket_with_binding(
                            &binding,
                            &title,
                            CreateTicketOptions {
                                intake,
                                ticket_id: Some(stable_id),
                                preallocated_work_order: Some(next_work_order),
                                publish_trigger: true,
                                taken_change_ids: Some(&taken_change_ids),
                                ..CreateTicketOptions::default()
                            },
                        )
                        .await
                    {
                        Ok(summary) => {
                            next_work_order = next_work_order.saturating_add(1);
                            CreatedDiscoveryTicket {
                                id: summary.id,
                                title: summary.title,
                                idea_id: group.idea_ids.first().cloned().unwrap_or_default(),
                                idea_ids: group.idea_ids.clone(),
                                group_id: Some(group.id.clone()),
                            }
                        }
                        Err(error) => {
                            if !manifest.created_tickets.is_empty() {
                                let root = binding.clone();
                                let partial = manifest.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    write_manifest(&root, &partial)
                                })
                                .await;
                            }
                            return Err(error);
                        }
                    }
                }
            };
            for idea_id in &group.idea_ids {
                promoted.insert(idea_id.clone());
            }
            manifest.created_tickets.push(created);
            let root = binding.clone();
            let snapshot = manifest.clone();
            tokio::task::spawn_blocking(move || write_manifest(&root, &snapshot))
                .await
                .map_err(|error| {
                    MutationError::internal(format!(
                        "PRD discovery manifest write panicked: {error}"
                    ))
                })?
                .map_err(map_prd_error)?;
        }
        Ok(crate::prd::record_dto(&manifest))
    }

    /// Controlled automatic processing of verified PRD discoveries: promotes
    /// the next batch of unpromoted promotion groups in evaluated work order
    /// while admitting whole groups keeps the constituent idea count at most
    /// [`PRD_AUTO_PROMOTE_BATCH`], when the active project has at most
    /// [`PRD_AUTO_REFILL_BELOW`] unfinished tickets and the broker role queues
    /// are not backlogged. Returns the number of tickets created in this pass
    /// (0 when admission control defers).
    pub async fn auto_promote_prd_discoveries(&self) -> Result<usize, MutationError> {
        // Snapshot the active binding under a brief global lock, then scan and
        // select candidates outside it. Each discovery promotion acquires its
        // own per-`(project, discovery)` guard and rechecks the binding and
        // proof inputs under the global lock only for its commit phase, so a
        // slow Lean re-verification never blocks unrelated binding-sensitive
        // operations.
        let binding = {
            let _guard = self.lock_binding().await;
            let Some(binding) = self.project.get() else {
                return Ok(0);
            };
            binding
        };
        // Discover stored manifests first: projects without PRD discoveries
        // need no ticket-list pass or queue-metrics lookup.
        let root = binding.join(unicron_core::PRD_DISCOVERY_ROOT);
        let mut discovery_ids: Vec<String> = match tokio::fs::read_dir(&root).await {
            Ok(mut entries) => {
                let mut ids = Vec::new();
                while let Some(entry) = entries
                    .next_entry()
                    .await
                    .map_err(|error| MutationError::new("storage", error.to_string()))?
                {
                    let Ok(name) = entry.file_name().into_string() else {
                        continue;
                    };
                    if !valid_discovery_id(&name) {
                        continue;
                    }
                    if entry
                        .path()
                        .join(unicron_core::PRD_DISCOVERY_MANIFEST)
                        .is_file()
                    {
                        ids.push(name);
                    }
                }
                ids
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(MutationError::new("storage", error.to_string())),
        };
        if discovery_ids.is_empty() {
            return Ok(0);
        }
        discovery_ids.sort();
        // Queue-aware admission: do not enqueue more promotion work while any
        // role consumer already carries a pending backlog at the reconcile
        // guard limit.
        if let Some(sink) = self.triggers.as_ref()
            && let Ok(Some(metrics)) = sink.queue_metrics().await
            && metrics
                .consumers
                .iter()
                .any(|consumer| consumer.pending >= crate::real::RECONCILE_ROLE_PENDING_LIMIT)
        {
            return Ok(0);
        }
        let tickets = self
            .tickets
            .list()
            .await
            .map_err(|error| MutationError::new("storage", error.to_string()))?;
        let unfinished = tickets
            .iter()
            .filter(|ticket| {
                self.ticket_in_project(ticket, &binding) && ticket.status != Status::Done
            })
            .count();
        if unfinished > PRD_AUTO_REFILL_BELOW {
            return Ok(0);
        }
        for discovery_id in discovery_ids {
            // Automatic promotion is best-effort background work: never wait
            // behind an in-progress manual or earlier automatic promotion for
            // the same discovery, which may be blocked in slow verification
            // while holding the per-discovery guard. Skipping keeps reconcile
            // and unrelated binding operations responsive; the next pass
            // retries after the guard is released.
            let promotion_lock = self.binding_lock.promotion_lock(&binding, &discovery_id);
            let Ok(promotion_guard) = promotion_lock.try_lock_owned() else {
                tracing::debug!(
                    discovery = %discovery_id,
                    "skipping automatic PRD promotion: promotion already in progress"
                );
                continue;
            };
            let root = binding.clone();
            let id = discovery_id.clone();
            let manifest =
                match tokio::task::spawn_blocking(move || load_manifest(&root, &id)).await {
                    Ok(Ok(manifest)) => manifest,
                    Ok(Err(error)) => {
                        tracing::warn!(
                            discovery = %discovery_id,
                            %error,
                            "skipping unreadable or malformed PRD discovery manifest"
                        );
                        continue;
                    }
                    Err(error) => {
                        tracing::warn!(
                            discovery = %discovery_id,
                            %error,
                            "PRD discovery manifest load panicked; skipping discovery"
                        );
                        continue;
                    }
                };
            if !manifest.proof.as_ref().is_some_and(|proof| proof.verified) {
                continue;
            }
            let promoted: HashSet<String> = manifest
                .created_tickets
                .iter()
                .flat_map(|ticket| ticket.promoted_idea_ids())
                .collect();
            let groups = group_atomic_ideas(&manifest);
            let grouping_gaps = group_coverage_gaps(&manifest, &groups);
            if !grouping_gaps.is_empty() {
                tracing::warn!(
                    discovery = %discovery_id,
                    gaps = ?grouping_gaps,
                    "skipping PRD discovery automatic promotion: grouping failed coverage validation"
                );
                continue;
            }
            let mut batch = Vec::new();
            let mut batch_idea_count = 0usize;
            for group in &groups {
                if group
                    .idea_ids
                    .iter()
                    .any(|idea_id| promoted.contains(idea_id))
                {
                    continue;
                }
                let group_size = group.idea_ids.len();
                if group_size == 0 {
                    continue;
                }
                if batch_idea_count.saturating_add(group_size) > PRD_AUTO_PROMOTE_BATCH {
                    break;
                }
                batch_idea_count += group_size;
                batch.extend(group.idea_ids.iter().cloned());
                if batch_idea_count >= PRD_AUTO_PROMOTE_BATCH {
                    break;
                }
            }
            if batch.is_empty() {
                continue;
            }
            let promoted_before = manifest.created_tickets.len();
            let record = match self
                .prd_discovery_promote_guarded(&binding, &discovery_id, batch, promotion_guard)
                .await
            {
                Ok(record) => record,
                Err(error) if error.code == "gate_refused" => {
                    tracing::warn!(
                        discovery = %discovery_id,
                        %error,
                        "PRD discovery automatic promotion was gate-refused; continuing scan"
                    );
                    continue;
                }
                Err(error) => return Err(error),
            };
            return Ok(record.created_tickets.len().saturating_sub(promoted_before));
        }
        Ok(0)
    }

    /// Loads a stored PRD discovery result for the bound project.
    pub async fn prd_discovery_detail(
        &self,
        discovery_id: &str,
    ) -> Result<crate::dto::PrdDiscoveryRecordDto, MutationError> {
        let binding = self.project.get().ok_or_else(|| {
            MutationError::new(
                "no_project",
                "no factory project bound — create a project first",
            )
        })?;
        if !valid_discovery_id(discovery_id) {
            return Err(MutationError::new(
                "invalid_input",
                format!("invalid PRD discovery id `{discovery_id}`"),
            ));
        }
        let id = discovery_id.to_string();
        let manifest =
            tokio::task::spawn_blocking(move || -> Result<PrdDiscoveryManifest, MutationError> {
                let dir = discovery_dir(&binding, &id).map_err(map_prd_error)?;
                if !dir.join(unicron_core::PRD_DISCOVERY_MANIFEST).is_file() {
                    return Err(MutationError::new(
                        "not_found",
                        format!("PRD discovery `{id}` not found"),
                    ));
                }
                load_manifest(&binding, &id).map_err(|error| MutationError::new("storage", error))
            })
            .await
            .map_err(|error| {
                MutationError::internal(format!("PRD discovery load panicked: {error}"))
            })??;
        Ok(crate::prd::record_dto(&manifest))
    }

    async fn read_change_doc(&self, dir: &Path, name: &str) -> Option<Doc> {
        let content = tokio::fs::read_to_string(dir.join(name)).await.ok()?;
        Some(Doc {
            name: name.to_string(),
            content,
        })
    }
}

impl unicron_orchestrator::runner::DoneWake for AppServices {
    fn wake_next<'a>(&'a self, ticket: &'a Ticket) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.wake_next_ordered_ticket_after_done(ticket)
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
    }
}

/// Stable ticket identity for one promoted PRD discovery idea. A versioned
/// SHA-256 digest over the canonical project path, discovery id, and idea id
/// is encoded into UUID bytes with fixed version/variant bits, so a retry
/// after a lost manifest promotion marker converges on the same ticket id
/// instead of creating a duplicate ticket/change/trigger.
fn promotion_ticket_id(project: &Path, discovery_id: &str, idea_id: &str) -> TicketId {
    const DOMAIN: &str = "unicron.prd-discovery.promoted-ticket.v1";
    let canonical = std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let canonical = canonical.to_string_lossy();
    let mut material = String::from(DOMAIN);
    for field in [canonical.as_ref(), discovery_id, idea_id] {
        material.push('\n');
        material.push_str(&field.len().to_string());
        material.push(':');
        material.push_str(field);
    }
    let digest = unicron_core::sha256_bytes(material.as_bytes());
    let mut bytes = [0u8; 16];
    for (index, slot) in bytes.iter_mut().enumerate() {
        let pair = &digest[index * 2..index * 2 + 2];
        *slot = u8::from_str_radix(pair, 16).expect("sha256_bytes returns hex digits");
    }
    // RFC 4122 variant + fixed version 5 bits: the id is deterministic, not
    // a time-ordered UUID, so retries reproduce it byte-for-byte.
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    TicketId::from_bytes(bytes)
}

fn expected_source_bindings(manifest: &PrdDiscoveryManifest) -> Vec<PrdSourceBinding> {
    manifest
        .sources
        .iter()
        .map(|source| PrdSourceBinding {
            id: source.id.clone(),
            filename: source.filename.clone(),
            format: source.format,
            sha256: source.sha256.clone(),
        })
        .collect()
}

/// Checks that a verifier result actually attests the manifest currently on
/// disk (identity, source bindings/digests, and intent/idea counts).
fn reverified_proof_failures(
    proof: &PrdDiscoveryProofResult,
    manifest: &PrdDiscoveryManifest,
) -> Vec<String> {
    let mut failures = Vec::new();
    if !proof.verified {
        failures.push("PRD discovery coverage proof did not reverify".to_string());
    }
    if proof.discovery_id != manifest.discovery_id {
        failures.push(format!(
            "reverified proof discovery id `{}` does not match manifest discovery id `{}`",
            proof.discovery_id, manifest.discovery_id
        ));
    }
    if proof.sources != expected_source_bindings(manifest) {
        failures.push(
            "reverified proof source bindings do not match the current manifest sources"
                .to_string(),
        );
    }
    if proof.document_intents != manifest.document_intents.len() {
        failures.push(format!(
            "reverified proof covers {} document intents but the manifest declares {}",
            proof.document_intents,
            manifest.document_intents.len()
        ));
    }
    if proof.ideas != manifest.ideas.len() {
        failures.push(format!(
            "reverified proof covers {} idea candidates but the manifest declares {}",
            proof.ideas,
            manifest.ideas.len()
        ));
    }
    failures
}

/// Rechecks the current manifest, stored sources, and reverified proof after
/// verification completes (outside the global binding lock). Returns the fresh
/// manifest only when it still matches the snapshot and proof bindings.
fn recheck_verified_inputs(
    project_root: &Path,
    discovery_id: &str,
    snapshot: &PrdDiscoveryManifest,
    reverified: &PrdDiscoveryProofResult,
) -> Result<PrdDiscoveryManifest, Vec<String>> {
    let fresh = match load_manifest(project_root, discovery_id) {
        Ok(manifest) => manifest,
        Err(error) => return Err(vec![error]),
    };
    let mut failures = Vec::new();
    if &fresh != snapshot {
        failures.push("PRD discovery manifest changed during verification".to_string());
    }
    failures.extend(reverified_proof_failures(reverified, &fresh));
    for failure in stale_proof_failures(&fresh) {
        if !failures.contains(&failure) {
            failures.push(failure);
        }
    }
    for gap in coverage_gaps(&fresh) {
        if !failures.contains(&gap) {
            failures.push(gap);
        }
    }
    if failures.is_empty() {
        match unicron_core::prd_discovery::validate_sources_and_intents(
            project_root,
            discovery_id,
            &fresh,
        ) {
            Ok((bindings, _intents)) => {
                if bindings != expected_source_bindings(&fresh) {
                    failures.push("stored source bindings changed after verification".to_string());
                }
            }
            Err(error) => failures.push(error),
        }
    }
    if failures.is_empty() {
        Ok(fresh)
    } else {
        Err(failures)
    }
}

/// Declared proof metadata that no longer matches the manifest currently on
/// disk (discovery id, source bindings/digests, and intent/idea counts).
fn stale_proof_failures(manifest: &PrdDiscoveryManifest) -> Vec<String> {
    let Some(proof) = manifest.proof.as_ref() else {
        return vec!["PRD discovery coverage proof has not been verified".to_string()];
    };
    let mut failures = Vec::new();
    if proof.discovery_id != manifest.discovery_id {
        failures.push(format!(
            "stored proof discovery id `{}` does not match manifest discovery id `{}`",
            proof.discovery_id, manifest.discovery_id
        ));
    }
    let expected_sources: Vec<PrdSourceBinding> = manifest
        .sources
        .iter()
        .map(|source| PrdSourceBinding {
            id: source.id.clone(),
            filename: source.filename.clone(),
            format: source.format,
            sha256: source.sha256.clone(),
        })
        .collect();
    if proof.sources != expected_sources {
        failures
            .push("stored proof source bindings no longer match the manifest sources".to_string());
    }
    if proof.document_intents != manifest.document_intents.len() {
        failures.push(format!(
            "stored proof covers {} document intents but the manifest now declares {}",
            proof.document_intents,
            manifest.document_intents.len()
        ));
    }
    if proof.ideas != manifest.ideas.len() {
        failures.push(format!(
            "stored proof covers {} idea candidates but the manifest now declares {}",
            proof.ideas,
            manifest.ideas.len()
        ));
    }
    if !proof.verified {
        failures.push("PRD discovery coverage proof has not been verified".to_string());
    }
    failures
}

/// Maps a named PRD discovery failure into the API's structured refusal.
fn map_prd_error(error: PrdError) -> MutationError {
    match &error {
        PrdError::InvalidManifest { .. } => {
            MutationError::new("gate_refused", error.to_string()).with_gate("prd_discovery")
        }
        PrdError::Storage(_) => MutationError::new("storage", error.to_string()),
        PrdError::NoFiles
        | PrdError::UnsupportedFormat { .. }
        | PrdError::TooManyFiles { .. }
        | PrdError::EmptyFile { .. }
        | PrdError::FileTooLarge { .. }
        | PrdError::TotalTooLarge { .. }
        | PrdError::TooManyIntents { .. }
        | PrdError::TooManyIdeas { .. }
        | PrdError::NoTangibleIntents
        | PrdError::Extraction { .. }
        | PrdError::InvalidDiscoveryId { .. } => {
            MutationError::new("invalid_input", error.to_string())
        }
    }
}

// --- project names ----------------------------------------------------------

/// The project-name contract (design D5): 1..=64 characters, the first an
/// ASCII letter or digit, the rest letters, digits, `.`, `_`, `-`. The name
/// becomes a folder name under the projects root, so path separators and
/// leading dots/separators must never pass (no traversal, no hidden folders,
/// no `-flag`-style names). Hand-rolled char checks — no new dependency.
fn valid_project_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    let mut count = 1usize;
    for c in chars {
        count += 1;
        if count > 64 || !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
            return false;
        }
    }
    true
}

// --- OpenCode auth ----------------------------------------------------------

/// Basic-auth username and password for an already-running OpenCode server.
/// OpenCode v2 always answers behind basic auth: the username is
/// `DEFAULT_OPENCODE_USERNAME` unless `ENV_OPENCODE_USERNAME` says
/// otherwise, and the password comes from `ENV_OPENCODE_PASSWORD` (or its
/// legacy alias) unless the caller hands one over — a spawned instance's
/// generated password, which no environment ever carries. The variable
/// names and the default username live in `unicron-config`, the single
/// source of env names (`serve.rs` reads the same consts).
///
/// Attaches basic auth to the client: the caller's password when it has one
/// (a spawned instance's), the environment's otherwise. Without either, the
/// client stays unauthenticated — right for passwordless servers (the stub),
/// and 401s from a passworded one surface loudly where sessions are opened.
pub fn apply_opencode_auth(client: OpenCodeClient, password: Option<&str>) -> OpenCodeClient {
    let resolved = password
        .map(str::to_string)
        .or_else(|| std::env::var(ENV_OPENCODE_PASSWORD).ok())
        .or_else(|| std::env::var(ENV_OPENCODE_SERVER_PASSWORD).ok())
        .filter(|value| !value.is_empty());
    match resolved {
        Some(password) => {
            let username = std::env::var(ENV_OPENCODE_USERNAME)
                .ok()
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| DEFAULT_OPENCODE_USERNAME.to_string());
            client.with_basic_auth(username, password)
        }
        None => client,
    }
}
