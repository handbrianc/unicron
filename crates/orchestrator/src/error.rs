//! Errors surfaced by the orchestrator.

use unicron_config::ConfigError;
use unicron_core::{GatewayError, QueueError, StorageError, TransitionError};

/// Errors from the orchestrator's ports and domain calls.
#[derive(Debug, thiserror::Error)]
pub enum OrchestrationError {
    /// The work queue (NATS JetStream in production, in-memory in tests).
    #[error("work queue failure: {0}")]
    Queue(#[from] QueueError),

    /// Ticket persistence.
    #[error("ticket storage failure: {0}")]
    Storage(#[from] StorageError),

    /// Driving the OpenCode session for a role.
    #[error("session gateway failure: {0}")]
    Gateway(#[from] GatewayError),

    /// A domain transition (advance/escalate) was refused.
    #[error("ticket transition refused: {0}")]
    Transition(#[from] TransitionError),

    /// Configuration (per-role models, thresholds) is missing or invalid.
    #[error("configuration failure: {0}")]
    Config(#[from] ConfigError),

    /// A NATS-level failure outside the queue port (fan-out connection).
    #[error("message broker failure: {0}")]
    Nats(String),
}
