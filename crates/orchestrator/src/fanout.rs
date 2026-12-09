//! Board event fan-out (task 6.4): every domain event the orchestrator
//! produces is published to NATS on its design-D2 subject
//! (`factory.ticket.<ticket_id>.<event>`), where the server lane's
//! broadcaster subscribes and feeds the SSE stream.
//!
//! Publishing uses core NATS pub/sub (the observer pattern, design D2) and
//! flushes before returning, so an observer sees the event once `publish`
//! resolves. The `unicron` stream's subjects (`factory.ticket.>`) capture the
//! same traffic into JetStream, so observers can also replay history from
//! the stream if a later change needs it. Fan-out is best-effort by design:
//! the board's persistent state is the source of truth (design D8), so a
//! missed event costs one refresh, never correctness.

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use async_nats::Client;
use unicron_core::{DomainEvent, QueueError};

/// Locks a std mutex, recovering the guarded data after a poison (design
/// D2): poisoning only happens after another panic already unwound through
/// the lock, and the collected event list is small — recovering beats
/// panicking the publisher.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Publishes domain events for observers (the board's SSE broadcaster).
pub trait EventFanout: Send + Sync {
    fn publish(&self, event: &DomainEvent) -> impl Future<Output = Result<(), QueueError>> + Send;

    /// Publishes events in order (a step's new audit trail, for instance).
    fn publish_all(
        &self,
        events: &[DomainEvent],
    ) -> impl Future<Output = Result<(), QueueError>> + Send {
        async move {
            for event in events {
                self.publish(event).await?;
            }
            Ok(())
        }
    }
}

/// Fan-out over core NATS pub/sub.
#[derive(Debug, Clone)]
pub struct NatsEventFanout {
    client: Client,
}

impl NatsEventFanout {
    /// Connects to NATS for event fan-out.
    pub async fn connect(nats_url: &str) -> Result<Self, QueueError> {
        let client = async_nats::connect(nats_url).await.map_err(|error| {
            QueueError::Backend(format!("connecting to NATS at {nats_url}: {error}"))
        })?;
        Ok(Self { client })
    }
}

impl EventFanout for NatsEventFanout {
    async fn publish(&self, event: &DomainEvent) -> Result<(), QueueError> {
        let subject = event.subject();
        let payload = serde_json::to_vec(event)
            .map_err(|error| QueueError::Backend(format!("serializing event: {error}")))?;
        self.client
            .publish(subject.clone(), payload.into())
            .await
            .map_err(|error| QueueError::Backend(format!("publishing {subject}: {error}")))?;
        // Core NATS publish is buffered; flush so observers (and tests)
        // observe the event once this call returns.
        self.client
            .flush()
            .await
            .map_err(|error| QueueError::Backend(format!("flushing {subject}: {error}")))?;
        Ok(())
    }
}

/// Collecting fan-out for tests and in-process wiring: every published event
/// is kept in order for inspection.
#[derive(Debug, Clone, Default)]
pub struct CollectorFanout {
    events: Arc<Mutex<Vec<DomainEvent>>>,
}

impl CollectorFanout {
    pub fn new() -> Self {
        Self::default()
    }

    /// The events published so far, in order.
    pub fn events(&self) -> Vec<DomainEvent> {
        lock(&self.events).clone()
    }

    pub fn len(&self) -> usize {
        lock(&self.events).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl EventFanout for CollectorFanout {
    async fn publish(&self, event: &DomainEvent) -> Result<(), QueueError> {
        lock(&self.events).push(event.clone());
        Ok(())
    }
}
