//! Agent orchestrator (agent-orchestration spec, tasks 6.1–6.4): work queue,
//! role runner, escalation engine, board event fan-out, and the transcript
//! mirror (session-linkage spec, task 5.2).
//!
//! The orchestrator is the factory's engine room: it consumes work triggers
//! from a NATS JetStream queue ([`queue`]), invokes the configured agent role
//! through the OpenCode session gateway ([`gateway`]), judges the step's
//! outcome with the escalation rules ([`engine`]), publishes every domain
//! event to the board fan-out ([`fanout`]), and mirrors the OpenCode event
//! stream into the persisted transcripts ([`mirror`]).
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
pub mod mirror;
pub mod models;
pub mod queue;
pub mod runner;
pub mod stub;

pub use engine::{EscalationEngine, OutcomeKind, RoleOutcome};
pub use error::OrchestrationError;
pub use fanout::{CollectorFanout, EventFanout, NatsEventFanout};
pub use gateway::{OpenCodeSessionGateway, parse_session_title, session_title};
pub use mirror::{SessionObserver, TranscriptMirror};
pub use models::{RoleModels, config_role};
pub use queue::{
    NatsWorkQueue, STREAM_NAME, TRIGGER_SEGMENT, role_filter_subject, stream_subjects,
    trigger_subject,
};
pub use runner::{
    DEFAULT_RUNNER_POLL_MS, DOCUMENTS_PREFIX, HostToolInstallOutcome, HostToolProvisioner,
    NEEDFULNESS_PREFIX, NeedfulnessDecision, PIECES_PREFIX, PRACTICE_PREFIX,
    ParsedPracticeAttestations, QA_PREFIX, RoleRunner, RunnerOptions, SharedWorkGate,
    TranscriptFinalizer, VERDICT_PREFIX, Verdict, WorkAdmission, WorkGate,
    parse_document_selection, parse_needfulness, parse_piece_selection,
    parse_practice_attestation_line, parse_practice_attestations, parse_qa_adherence,
    parse_qa_line, parse_verdict,
};
pub use stub::StubSessionGateway;
