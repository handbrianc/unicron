//! Agent orchestrator (agent-orchestration spec, tasks 6.1–6.4): work queue,
//! role runner, escalation engine, and board event fan-out.
//!
//! The orchestrator is the factory's engine room: it consumes work triggers
//! from a NATS JetStream queue ([`queue`]), invokes the configured agent role
//! through the OpenCode session gateway ([`gateway`]), judges the step's
//! outcome with the escalation rules ([`engine`]), and publishes every domain
//! event to the board fan-out ([`fanout`]).
//!
//! Everything composes through the core ports ([`unicron_core`]), so the
//! production wiring — [`NatsWorkQueue`] + [`OpenCodeSessionGateway`] +
//! [`NatsEventFanout`] — and the test wiring — core's in-memory queue plus
//! the [`stub::StubSessionGateway`] and [`CollectorFanout`] — run the same
//! [`runner::RoleRunner`].

pub mod engine;
pub mod error;
pub mod fanout;
pub mod gateway;
pub mod models;
pub mod queue;
pub mod runner;
pub mod stub;

pub use engine::{EscalationEngine, OutcomeKind, RoleOutcome};
pub use error::OrchestrationError;
pub use fanout::{CollectorFanout, EventFanout, NatsEventFanout};
pub use gateway::OpenCodeSessionGateway;
pub use models::{RoleModels, config_role};
pub use queue::{
    NatsWorkQueue, STREAM_NAME, STREAM_SUBJECTS, TRIGGER_SEGMENT, role_filter_subject,
    trigger_subject,
};
pub use runner::{RoleRunner, RunnerOptions, VERDICT_PREFIX, Verdict, parse_verdict};
pub use stub::StubSessionGateway;
