//! Ports (design D2/D8 seams): ticket persistence, the work queue, and the
//! session gateway.
//!
//! The traits are async with native async-in-trait, desugared to
//! `impl Future<...> + Send` so generic callers can `tokio::spawn` their
//! futures without extra bounds. Later changes implement these ports with
//! sqlx (persistence) and NATS + the OpenCode HTTP API (orchestrator); this
//! crate ships in-memory implementations in [`crate::memory`].

use std::future::Future;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::escalation::{Escalation, EscalationCase};
use crate::event::ActorRole;
use crate::status::Status;
use crate::ticket::{Ticket, TicketId};
use crate::time::now;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StorageError {
    #[error("storage backend failure: {0}")]
    Backend(String),
    #[error("serialization failure: {0}")]
    Serde(String),
    /// The writer's view of the aggregate is stale (another writer saved
    /// first, design D2): the save was refused, nothing was overwritten.
    #[error("concurrent modification: {0}")]
    Conflict(String),
}

/// Persistence port for the ticket aggregate. `save` persists with
/// optimistic concurrency (design D2): the ticket's `version` is the
/// writer's view of the aggregate, the store refuses with
/// [`StorageError::Conflict`] when another writer saved since, and on
/// success bumps the ticket's version to the stored one — consecutive saves
/// from one aggregate keep comparing correctly. The caller's event list must
/// be the gap-free, 1-based audit trail; only the events the store does not
/// hold yet are appended.
pub trait TicketRepository: Send + Sync {
    fn save(&self, ticket: &mut Ticket) -> impl Future<Output = Result<(), StorageError>> + Send;

    fn get(
        &self,
        id: TicketId,
    ) -> impl Future<Output = Result<Option<Ticket>, StorageError>> + Send;

    fn list(&self) -> impl Future<Output = Result<Vec<Ticket>, StorageError>> + Send;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueueError {
    #[error("queue backend failure: {0}")]
    Backend(String),
}

/// A work trigger: a ticket entered a status and the role configured for
/// that status should act (agent-orchestration spec: "Status entry invokes
/// the configured agent role").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkTrigger {
    pub ticket_id: TicketId,
    pub status: Status,
    /// The role to invoke; `None` for statuses without a configured role
    /// (no agent is invoked and the ticket waits).
    pub role: Option<ActorRole>,
    pub at: DateTime<Utc>,
}

impl WorkTrigger {
    pub fn for_status(ticket_id: TicketId, status: Status) -> Self {
        Self {
            ticket_id,
            status,
            role: status.default_role(),
            at: now(),
        }
    }
}

/// Work-queue port for agent triggers (NATS JetStream durable pull consumers
/// in a later change; triggers delivered while the broker is down are
/// re-derivable from ticket status, so loss degrades latency, never
/// correctness).
pub trait WorkQueue: Send + Sync {
    fn publish(&self, trigger: WorkTrigger) -> impl Future<Output = Result<(), QueueError>> + Send;

    /// Poll for the next trigger; `Ok(None)` when the queue is empty.
    fn receive(&self) -> impl Future<Output = Result<Option<WorkTrigger>, QueueError>> + Send;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GatewayError {
    #[error("session {0} not found")]
    SessionNotFound(String),
    #[error("session {0} is closed")]
    SessionClosed(String),
    #[error("gateway failure: {0}")]
    Backend(String),
}

/// A request to open an agent session for a ticket (OpenCode server in a
/// later change; per-role model config is applied at session creation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRequest {
    pub ticket_id: TicketId,
    pub role: ActorRole,
    pub model: Option<String>,
    /// The directory agent sessions for this request run in (design D4): the
    /// ticket's stamped project, set by the callers. `None` = the gateway's
    /// default directory.
    pub directory: Option<String>,
}

/// The handle returned when a session is opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHandle {
    pub session_id: String,
    pub ticket_id: TicketId,
    pub role: ActorRole,
    pub model: Option<String>,
    pub opened_at: DateTime<Utc>,
}

/// Model identity and effort level recorded for a transcript entry.
///
/// `provider` and `id` name the OpenCode model; `variant` is the OpenCode
/// model variant selecting the effort level (for example `low`, `high`, or
/// `default`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TranscriptModel {
    pub provider: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

impl TranscriptModel {
    /// `provider/id` — the model reference without its effort suffix.
    pub fn model_ref(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    /// Effective effort level: OpenCode's variant, or `default` when absent.
    pub fn effort(&self) -> &str {
        self.variant.as_deref().unwrap_or("default")
    }

    /// One-line model and effort description used by text renderings.
    pub fn describe(&self) -> String {
        format!("{} (effort {})", self.model_ref(), self.effort())
    }
}

/// One transcript entry, mirroring the OpenCode message stream.
///
/// Model metadata is optional and defaults for pre-existing persisted rows:
/// assistant entries carry the model they ran under, and `model-switched`
/// entries carry the new model plus the previous one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub speaker: String,
    pub content: String,
    pub at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<TranscriptModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_model: Option<TranscriptModel>,
}

/// The speaker name of the entries the factory itself produces when it sends
/// a prompt: the transcript pane's `user` role. One spelling for every
/// producer ([`crate::memory`]'s gateway, the OpenCode gateway, the server's
/// snapshot path).
pub const USER_SPEAKER: &str = "user";

/// Session gateway port: drive agent sessions for tickets and read their
/// transcripts (the live transcript pane and failure evidence both come
/// through here).
pub trait SessionGateway: Send + Sync {
    fn open(
        &self,
        request: SessionRequest,
    ) -> impl Future<Output = Result<SessionHandle, GatewayError>> + Send;

    fn send_prompt(
        &self,
        session_id: &str,
        prompt: String,
    ) -> impl Future<Output = Result<(), GatewayError>> + Send;

    /// Run a selection turn with every tool denied. Unsupported gateways
    /// must fail rather than silently run the prompt with normal permissions.
    fn send_prompt_without_tools(
        &self,
        _session_id: &str,
        _prompt: String,
    ) -> impl Future<Output = Result<(), GatewayError>> + Send {
        async {
            Err(GatewayError::Backend(
                "tool-free prompts are not supported by this gateway".to_string(),
            ))
        }
    }

    /// Switch the model used by the session's next model call. Unsupported
    /// gateways must fail rather than silently ignore the switch.
    fn switch_model(
        &self,
        _session_id: &str,
        _model: &str,
    ) -> impl Future<Output = Result<(), GatewayError>> + Send {
        async {
            Err(GatewayError::Backend(
                "model switching is not supported by this gateway".to_string(),
            ))
        }
    }

    fn transcript(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<Vec<TranscriptEntry>, GatewayError>> + Send;

    fn close(&self, session_id: &str) -> impl Future<Output = Result<(), GatewayError>> + Send;
}

/// A persisted escalation occurrence (design D8 `escalations`): the case,
/// the reason, the evidence links, and when it was raised. The ticket's
/// *current* escalation lives on the ticket (`blocked`); this is the
/// append-only history, including resumed occurrences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscalationRecord {
    pub ticket_id: TicketId,
    pub case: EscalationCase,
    pub reason: String,
    pub evidence: Vec<String>,
    pub at: DateTime<Utc>,
}

/// A persisted session record: the session handle plus its persisted closure
/// state (`state` and `closed_at` in the `sessions` table). The handle alone
/// carries no state, so listing records is how a restart recovers whether a
/// session was already closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSession {
    pub handle: SessionHandle,
    pub closed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<DateTime<Utc>>,
    /// Snapshot is durable and remote-close completion is in progress.
    #[serde(default)]
    pub closing: bool,
    /// Snapshot/remote-close phase.  `remote_closed` permits retry to write
    /// closure state without deleting again.
    #[serde(default)]
    pub closing_phase: Option<String>,
}

/// Session persistence port (design D8 `sessions`): which agent session was
/// opened for which ticket and role, with its model and state. The
/// [`SessionGateway`] opens and drives sessions; this port records them so
/// the drill-down can list a ticket's sessions and failure evidence can link
/// back to transcripts.
pub trait SessionStore: Send + Sync {
    fn record_opened(
        &self,
        handle: &SessionHandle,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Mark a session closed. Errors when the session was never recorded.
    fn record_closed(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Persist the pre-delete phase marker.  The marker must be committed
    /// before a remote session is deleted.
    fn mark_closing(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    fn mark_remote_closed(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// The sessions recorded for a ticket, oldest first (open and closed).
    fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> impl Future<Output = Result<Vec<SessionHandle>, StorageError>> + Send;

    /// The sessions recorded for a ticket with their persisted closure state,
    /// oldest first. The default adapts [`SessionStore::list_for_ticket`]
    /// (all open, no `closed_at`) so existing test stores keep compiling;
    /// the Postgres and in-memory stores override it with real persisted
    /// state.
    fn list_session_records_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> impl Future<Output = Result<Vec<StoredSession>, StorageError>> + Send {
        async move {
            Ok(self
                .list_for_ticket(ticket_id)
                .await?
                .into_iter()
                .map(|handle| StoredSession {
                    handle,
                    closed: false,
                    closed_at: None,
                    closing: false,
                    closing_phase: None,
                })
                .collect())
        }
    }
}

/// Transcript persistence port (design D8 `transcripts`): the ordered
/// transcript of an agent session, mirrored from the OpenCode event stream
/// so it survives the session (the live transcript pane reads this; the
/// [`SessionGateway::transcript`] read is for the live session).
pub trait TranscriptStore: Send + Sync {
    /// Append one entry; the store assigns the next per-session ordinal.
    fn append(
        &self,
        session_id: &str,
        entry: &TranscriptEntry,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    /// Replace the transcript only if it still matches the previously read entries.
    fn replace(
        &self,
        session_id: &str,
        expected: &[TranscriptEntry],
        entries: &[TranscriptEntry],
    ) -> impl Future<Output = Result<bool, StorageError>> + Send;

    /// The full transcript in ordinal order.
    fn read(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<Vec<TranscriptEntry>, StorageError>> + Send;
}

/// Escalation persistence port (design D8 `escalations`): the append-only
/// history of escalations raised per ticket.
pub trait EscalationStore: Send + Sync {
    fn record(
        &self,
        ticket_id: TicketId,
        escalation: &Escalation,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;

    fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> impl Future<Output = Result<Vec<EscalationRecord>, StorageError>> + Send;
}

/// Factory-state persistence port (design D6): the single active project
/// binding, persisted in the one-row `factory_state` table so a restart
/// rebinds to the project the operator left active (the boot-time pin and
/// the config file still take precedence over it — design D2's resolution
/// order). `None` = no project is bound (the unbound state).
pub trait FactoryStateStore: Send + Sync {
    /// The active project binding's absolute path, if any.
    fn get_active(&self) -> impl Future<Output = Result<Option<String>, StorageError>> + Send;

    /// Replace the active project binding; `None` clears it (unused for now,
    /// but keeps the port honest).
    fn set_active(
        &self,
        path: Option<&str>,
    ) -> impl Future<Output = Result<(), StorageError>> + Send;
}
