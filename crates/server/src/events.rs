//! Board event fan-out (design D3): every state change worth showing on the
//! board is published as a [`BoardEvent`] and fanned out to the SSE
//! subscribers.
//!
//! The seam is deliberately tiny so every source plugs into the same fan-out:
//! - the in-process API mutations (used while the in-memory stack is wired),
//! - the OpenCode relay ([`crate::relay`], session activity + transcripts),
//! - the orchestrator's NATS lane later (`factory.ticket.>` subjects) — it
//!   publishes into the same fan-out instead of replacing it.

use tokio::sync::broadcast;

use crate::dto::BoardEvent;

/// Publishes board events to all subscribers.
pub trait EventFanout: Send + Sync {
    fn publish(&self, event: BoardEvent);

    /// A fresh receiver: every SSE connection (and any internal consumer)
    /// subscribes with its own.
    fn subscribe(&self) -> broadcast::Receiver<BoardEvent>;
}

/// In-process fan-out over a tokio broadcast channel. Dropping the sender's
/// last clone closes the stream for subscribers.
#[derive(Debug, Clone)]
pub struct InMemoryFanout {
    tx: broadcast::Sender<BoardEvent>,
}

impl InMemoryFanout {
    /// Capacity bounds slow consumers: SSE readers that fall behind this many
    /// events receive a `Refresh` hint instead of stale events.
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { tx }
    }

    pub fn shared(capacity: usize) -> std::sync::Arc<dyn EventFanout> {
        std::sync::Arc::new(Self::new(capacity))
    }
}

impl EventFanout for InMemoryFanout {
    fn publish(&self, event: BoardEvent) {
        // A send with no subscribers is not an error, just a no-op.
        let _ = self.tx.send(event);
    }

    fn subscribe(&self) -> broadcast::Receiver<BoardEvent> {
        self.tx.subscribe()
    }
}
