//! NATS JetStream work queue (design D2, task 6.1).
//!
//! Subject scheme — everything the factory exchanges lives under
//! `factory.ticket.>` inside the [`STREAM_NAME`] stream:
//!
//! - **Work triggers** publish on
//!   `factory.ticket.<ticket_id>.trigger.<role>` (role-less triggers on
//!   `.trigger.none`, where no consumer listens). One durable pull consumer
//!   per role filters `factory.ticket.*.trigger.<role>`, so a role only ever
//!   sees triggers addressed to it.
//! - **Domain events** (board fan-out) publish on
//!   `factory.ticket.<ticket_id>.<event>` — [`unicron_core::DomainEvent::subject`].
//!
//! Triggers and events alike are captured by the stream, so broker restarts
//! never lose work (durable consumers resume their cursors); observers get
//! the same traffic over core NATS pub/sub.
//!
//! # Ownership semantics of [`WorkQueue::receive`]
//!
//! The port transfers ownership on receive — an in-memory queue pops the
//! trigger, and this implementation acks it. `receive` long-polls for
//! [`RECEIVE_EXPIRES`] and returns `Ok(None)` when nothing arrives. A trigger
//! lost between receive and processing degrades latency, never correctness:
//! per design D8, pending work triggers are re-derivable from ticket status
//! (idempotent re-publish on startup). Malformed payloads are terminated
//! (poison-pill quarantine) instead of redelivering forever.

use std::time::Duration;

use async_nats::jetstream::{
    self, Context,
    consumer::{AckPolicy, DeliverPolicy, PullConsumer},
};
use futures_util::StreamExt;
use tracing::{debug, warn};
use unicron_config::Role;
use unicron_core::{NATS_SUBJECT_PREFIX, QueueError, WorkQueue, WorkTrigger};

/// Name of the JetStream stream holding all factory ticket traffic.
pub const STREAM_NAME: &str = "unicron";
/// Maximum bytes retained by the factory stream (256 MiB).
pub const STREAM_MAX_BYTES: i64 = 256 * 1024 * 1024;
/// Maximum messages retained by the factory stream.
pub const STREAM_MAX_MESSAGES: i64 = 500_000;
/// Maximum age of retained messages (24 hours).
pub const STREAM_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

fn stream_config(stream_name: &str) -> jetstream::stream::Config {
    jetstream::stream::Config {
        name: stream_name.to_string(),
        subjects: stream_subjects(),
        max_bytes: STREAM_MAX_BYTES,
        max_messages: STREAM_MAX_MESSAGES,
        max_age: STREAM_MAX_AGE,
        ..Default::default()
    }
}

/// Whether a retention limit is unbounded (`<= 0`, including JetStream's
/// `-1` unlimited sentinel) or looser than the factory's cap.
fn retention_limit_needs_tightening(current: i64, cap: i64) -> bool {
    current <= 0 || current > cap
}

/// Whether an existing stream's retention limits are unbounded or looser
/// than the factory's bounds and should be tightened in place.
fn stream_needs_bounds_update(config: &jetstream::stream::Config) -> bool {
    retention_limit_needs_tightening(config.max_bytes, STREAM_MAX_BYTES)
        || retention_limit_needs_tightening(config.max_messages, STREAM_MAX_MESSAGES)
        || config.max_age.is_zero()
        || config.max_age > STREAM_MAX_AGE
}

/// Tighten each retention limit independently, leaving any stricter
/// operator-imposed bound untouched.
fn tighten_stream_bounds(config: &mut jetstream::stream::Config) {
    if retention_limit_needs_tightening(config.max_bytes, STREAM_MAX_BYTES) {
        config.max_bytes = STREAM_MAX_BYTES;
    }
    if retention_limit_needs_tightening(config.max_messages, STREAM_MAX_MESSAGES) {
        config.max_messages = STREAM_MAX_MESSAGES;
    }
    if config.max_age.is_zero() || config.max_age > STREAM_MAX_AGE {
        config.max_age = STREAM_MAX_AGE;
    }
}

/// Subject wildcard the stream captures: every `factory.ticket.*` subject.
/// Built from [`unicron_core::NATS_SUBJECT_PREFIX`] so the scheme has one
/// spelling (design D1); a `const` cannot format, so this is a function.
pub fn stream_subjects() -> Vec<String> {
    vec![format!("{NATS_SUBJECT_PREFIX}>")]
}

/// Subject segment marking work triggers (as opposed to domain events).
pub const TRIGGER_SEGMENT: &str = "trigger";

/// Subject for a role-less trigger: no consumer filters it, so the trigger is
/// stored (auditable) but invokes no agent — matching the spec's "status
/// without a configured role: no agent is invoked".
const NO_ROLE_SEGMENT: &str = "none";

/// How long [`WorkQueue::receive`]'s long poll waits for a trigger before
/// reporting an empty queue.
const RECEIVE_EXPIRES: Duration = Duration::from_millis(250);

/// The NATS subject a work trigger publishes on (design D2):
/// `factory.ticket.<ticket_id>.trigger.<role>`.
pub fn trigger_subject(trigger: &WorkTrigger) -> String {
    let role = trigger
        .role
        .map(|role| role.as_str())
        .unwrap_or(NO_ROLE_SEGMENT);
    format!(
        "{NATS_SUBJECT_PREFIX}{}.{}.{}",
        trigger.ticket_id, TRIGGER_SEGMENT, role
    )
}

/// The filter subject of a role's durable pull consumer:
/// `factory.ticket.*.trigger.<role>`.
pub fn role_filter_subject(role: Role) -> String {
    format!("{NATS_SUBJECT_PREFIX}*.{TRIGGER_SEGMENT}.{role}")
}

/// Work queue over NATS JetStream: one durable pull consumer per role.
#[derive(Debug, Clone)]
pub struct NatsWorkQueue {
    context: Context,
    consumer: PullConsumer,
}

impl NatsWorkQueue {
    /// Connects to NATS and ensures the [`STREAM_NAME`] stream and this
    /// role's durable pull consumer exist. Idempotent — safe to call on every
    /// orchestrator startup (an existing consumer keeps its durable cursor;
    /// the config is only applied at first creation).
    pub async fn connect(nats_url: &str, role: Role) -> Result<Self, QueueError> {
        Self::connect_scoped(
            nats_url,
            STREAM_NAME,
            role.as_str(),
            &role_filter_subject(role),
        )
        .await
    }

    /// Lower-level constructor with an explicit stream, durable consumer
    /// name, and filter subject. Integration tests scope a consumer to an
    /// exact ticket id so repeated runs against one shared broker stay
    /// isolated; production uses [`NatsWorkQueue::connect`].
    pub async fn connect_scoped(
        nats_url: &str,
        stream: &str,
        durable: &str,
        filter_subject: &str,
    ) -> Result<Self, QueueError> {
        let client = async_nats::connect(nats_url).await.map_err(|error| {
            QueueError::Backend(format!("connecting to NATS at {nats_url}: {error}"))
        })?;
        let context = jetstream::new(client);
        let stream_name = stream.to_string();
        let stream_config = stream_config(&stream_name);
        let mut stream = context
            .get_or_create_stream(stream_config.clone())
            .await
            .map_err(|error| {
                QueueError::Backend(format!("ensuring stream {stream_name}: {error}"))
            })?;
        // Existing streams created before these bounds keep their old config
        // under get_or_create_stream; update only unbounded/excessive limits
        // in place while preserving subjects and retention policy.
        let current = stream.cached_info().config.clone();
        if stream_needs_bounds_update(&current) {
            let mut updated = current;
            tighten_stream_bounds(&mut updated);
            context.update_stream(&updated).await.map_err(|error| {
                QueueError::Backend(format!(
                    "updating stream {stream_name} retention bounds: {error}"
                ))
            })?;
            stream = context.get_stream(&stream_name).await.map_err(|error| {
                QueueError::Backend(format!("reloading stream {stream_name}: {error}"))
            })?;
        }
        let consumer = stream
            .get_or_create_consumer(
                durable,
                jetstream::consumer::pull::Config {
                    durable_name: Some(durable.to_string()),
                    filter_subject: filter_subject.to_string(),
                    deliver_policy: DeliverPolicy::New,
                    ack_policy: AckPolicy::Explicit,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| {
                QueueError::Backend(format!(
                    "ensuring durable consumer {durable} on stream {stream_name}: {error}"
                ))
            })?;
        debug!(stream = %stream_name, durable, filter_subject, "work queue ready");
        Ok(Self { context, consumer })
    }

    /// The durable consumer's state (pending/ack-pending counts) — used by
    /// tests and useful for operations.
    pub async fn consumer_info(&self) -> Result<async_nats::jetstream::consumer::Info, QueueError> {
        self.consumer
            .get_info()
            .await
            .map_err(|error| QueueError::Backend(format!("consumer info: {error}")))
    }
}

impl WorkQueue for NatsWorkQueue {
    async fn publish(&self, trigger: WorkTrigger) -> Result<(), QueueError> {
        let subject = trigger_subject(&trigger);
        let payload = serde_json::to_vec(&trigger)
            .map_err(|error| QueueError::Backend(format!("serializing trigger: {error}")))?;
        // JetStream publish: resolves once the server has durably accepted
        // the message, so a receive after publish is guaranteed to see it.
        self.context
            .publish(subject.clone(), payload.into())
            .await
            .map_err(|error| QueueError::Backend(format!("publishing {subject}: {error}")))?
            .await
            .map_err(|error| QueueError::Backend(format!("publish ack for {subject}: {error}")))?;
        Ok(())
    }

    async fn receive(&self) -> Result<Option<WorkTrigger>, QueueError> {
        // Long poll: the pull request is stored on the server for
        // [`RECEIVE_EXPIRES`] and the trigger is delivered the moment it is
        // available; an empty queue ends the batch with the 408 timeout
        // status. (`fetch()` always sets `no_wait`, which 404s immediately —
        // and, against a consumer whose next message is maturing on the
        // redelivery schedule, unreliably — so the batch API is used here.)
        let mut batch = self
            .consumer
            .batch()
            .max_messages(1)
            .expires(RECEIVE_EXPIRES)
            .messages()
            .await
            .map_err(|error| QueueError::Backend(format!("fetching triggers: {error}")))?;
        let Some(delivery) = batch.next().await else {
            return Ok(None);
        };
        let delivery =
            delivery.map_err(|error| QueueError::Backend(format!("receiving trigger: {error}")))?;

        match serde_json::from_slice::<WorkTrigger>(&delivery.message.payload) {
            Ok(trigger) => {
                // Ownership transfers with receive (the port's contract, same
                // as an in-memory queue pop): ack so JetStream never
                // redelivers this trigger.
                delivery
                    .ack()
                    .await
                    .map_err(|error| QueueError::Backend(format!("acking trigger: {error}")))?;
                Ok(Some(trigger))
            }
            Err(error) => {
                // Poison pill: terminate the delivery (no redelivery) and
                // report an empty poll; the payload is logged for diagnosis.
                warn!(
                    subject = %delivery.message.subject,
                    %error,
                    "terminating malformed work trigger"
                );
                delivery
                    .ack_with(async_nats::jetstream::AckKind::Term)
                    .await
                    .map_err(|error| {
                        QueueError::Backend(format!("terminating trigger: {error}"))
                    })?;
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicron_core::{ActorRole, Status, Ticket};

    #[test]
    fn stream_config_carries_bounded_retention_limits() {
        let config = stream_config("unicron");
        assert_eq!(config.name, "unicron");
        assert_eq!(config.max_bytes, STREAM_MAX_BYTES);
        assert_eq!(config.max_messages, STREAM_MAX_MESSAGES);
        assert_eq!(config.max_age, STREAM_MAX_AGE);
        assert!(config.max_bytes > 0 && config.max_messages > 0 && !config.max_age.is_zero());
        assert!(!stream_needs_bounds_update(&config));
        let unbounded = jetstream::stream::Config {
            name: "legacy".to_string(),
            ..Default::default()
        };
        assert!(stream_needs_bounds_update(&unbounded));
        let negative = jetstream::stream::Config {
            max_bytes: -1,
            max_messages: -1,
            max_age: STREAM_MAX_AGE,
            ..stream_config("negative")
        };
        assert!(
            stream_needs_bounds_update(&negative),
            "negative JetStream limits are unlimited, not bounded"
        );
        let excessive = jetstream::stream::Config {
            max_bytes: STREAM_MAX_BYTES + 1,
            max_messages: STREAM_MAX_MESSAGES + 1,
            max_age: STREAM_MAX_AGE + Duration::from_secs(1),
            ..stream_config("excessive")
        };
        assert!(stream_needs_bounds_update(&excessive));
    }

    #[test]
    fn stream_bounds_update_tightens_each_limit_independently() {
        // A stricter byte cap and a shorter max_age are preserved while the
        // unbounded message limit is tightened.
        let mut mixed = jetstream::stream::Config {
            max_bytes: 1024 * 1024,
            max_messages: 0,
            max_age: Duration::from_secs(60),
            ..stream_config("mixed")
        };
        assert!(stream_needs_bounds_update(&mixed));
        tighten_stream_bounds(&mut mixed);
        assert_eq!(mixed.max_bytes, 1024 * 1024, "stricter byte cap kept");
        assert_eq!(mixed.max_messages, STREAM_MAX_MESSAGES);
        assert_eq!(mixed.max_age, Duration::from_secs(60), "stricter age kept");

        // JetStream's `-1` unlimited sentinels are tightened on both limits
        // without touching an already-tight age.
        let mut unlimited = jetstream::stream::Config {
            max_bytes: -1,
            max_messages: -1,
            max_age: STREAM_MAX_AGE,
            ..stream_config("unlimited")
        };
        assert!(stream_needs_bounds_update(&unlimited));
        tighten_stream_bounds(&mut unlimited);
        assert_eq!(unlimited.max_bytes, STREAM_MAX_BYTES);
        assert_eq!(unlimited.max_messages, STREAM_MAX_MESSAGES);
        assert_eq!(unlimited.max_age, STREAM_MAX_AGE);

        // All limits stricter than or equal to the factory bounds: no update.
        let tighter = jetstream::stream::Config {
            max_bytes: STREAM_MAX_BYTES - 1,
            max_messages: STREAM_MAX_MESSAGES - 1,
            max_age: STREAM_MAX_AGE - Duration::from_secs(1),
            ..stream_config("tighter")
        };
        assert!(!stream_needs_bounds_update(&tighter));
        let mut untouched = tighter.clone();
        tighten_stream_bounds(&mut untouched);
        assert_eq!(untouched, tighter);
    }

    #[test]
    fn trigger_subjects_follow_the_d2_scheme() {
        let ticket = Ticket::new("subject scheme");
        let trigger = WorkTrigger::for_status(ticket.id, Status::Implementing);
        assert_eq!(
            trigger_subject(&trigger),
            format!("factory.ticket.{}.trigger.implementer", ticket.id)
        );
        assert!(trigger_subject(&trigger).starts_with("factory.ticket."));

        let roleless = WorkTrigger {
            role: None,
            ..WorkTrigger::for_status(ticket.id, Status::Done)
        };
        assert_eq!(
            trigger_subject(&roleless),
            format!("factory.ticket.{}.trigger.none", ticket.id)
        );
    }

    #[test]
    fn role_filter_subjects_narrow_to_their_role() {
        assert_eq!(
            role_filter_subject(Role::Planner),
            "factory.ticket.*.trigger.planner"
        );
        assert_eq!(
            role_filter_subject(Role::Gatekeeper),
            "factory.ticket.*.trigger.gatekeeper"
        );
        // The wildcard still matches the concrete trigger subject.
        let ticket = Ticket::new("filter match");
        let subject = trigger_subject(&WorkTrigger::for_status(ticket.id, Status::Ready));
        let filter = role_filter_subject(Role::Implementer);
        assert!(
            subject_matches(&subject, &filter),
            "{subject} should match {filter}"
        );
        // …and a foreign role does not match.
        assert!(!subject_matches(
            &subject,
            &role_filter_subject(Role::Verifier)
        ));
        assert_eq!(
            WorkTrigger::for_status(ticket.id, Status::Ready).role,
            Some(ActorRole::Implementer)
        );
    }

    /// Minimal wildcard check for the one wildcard shape the queue uses
    /// (`*` matches exactly one token) — enough to assert the filter scheme.
    fn subject_matches(subject: &str, filter: &str) -> bool {
        let subject: Vec<&str> = subject.split('.').collect();
        let filter: Vec<&str> = filter.split('.').collect();
        subject.len() == filter.len()
            && subject
                .iter()
                .zip(filter.iter())
                .all(|(token, pattern)| pattern == &"*" || token == pattern)
    }
}
