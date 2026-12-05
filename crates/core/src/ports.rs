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

use crate::event::ActorRole;
use crate::status::Status;
use crate::ticket::{Ticket, TicketId};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StorageError {
    #[error("storage backend failure: {0}")]
    Backend(String),
    #[error("serialization failure: {0}")]
    Serde(String),
}

/// Persistence port for the ticket aggregate. `save` upserts the ticket
/// including its appended events (the sqlx implementation persists events
/// with sequence numbers greater than what it already stored).
pub trait TicketRepository: Send + Sync {
    fn save(&self, ticket: &Ticket) -> impl Future<Output = Result<(), StorageError>> + Send;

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
            at: Utc::now(),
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
    /// Role instruction context (guardrails/guidance injected at creation).
    pub instructions: Option<String>,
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

/// One transcript entry, mirroring the OpenCode message stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub speaker: String,
    pub content: String,
    pub at: DateTime<Utc>,
}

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

    fn transcript(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<Vec<TranscriptEntry>, GatewayError>> + Send;

    fn close(&self, session_id: &str) -> impl Future<Output = Result<(), GatewayError>> + Send;
}
