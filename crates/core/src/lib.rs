//! Unicron core: the domain heart of the factory.
//!
//! Layout (design D6/D7/D8 in `openspec/changes/establish-factory-baseline/design.md`):
//!
//! - [`status`] — statuses and the linear pipeline.
//! - [`ticket`] — the ticket aggregate: gate inputs (proposal, approval,
//!   atomicity, docs, test results), blocked state, failure counters, and the
//!   per-ticket audit trail of domain events.
//! - [`event`] — domain events and audit actors; each event maps to the NATS
//!   subject `factory.ticket.<ticket_id>.<event>` (design D2).
//! - [`gate`] — DoR/DoD gates as pure functions plus the [`gate::GateDecider`]
//!   seam for the later system-1 decision models.
//! - [`machine`] — the pipeline state machine (`machine::advance`).
//! - [`escalation`] — the eight human-in-the-loop cases: escalate, resume,
//!   failure counters, and the pure rule detectors.
//! - [`ports`] — ticket repository, work queue, session gateway, session and
//!   transcript stores, escalation store, and factory-state store ports (the
//!   sqlx and NATS lanes implement these).
//! - [`memory`] — in-memory implementations of the ports.
//! - [`pg`] — PostgreSQL implementations with embedded migrations (design
//!   D8), behind the `postgres` feature.
//!
//! The crate is framework-free by default: sqlx sits behind the `postgres`
//! feature and no other external framework is pulled in.

pub mod audit;
pub mod escalation;
pub mod event;
pub mod gate;
pub mod host_tool;
pub mod intent_proof;
pub mod machine;
pub mod memory;
pub mod openspec_fs;
#[cfg(feature = "postgres")]
pub mod pg;
pub mod ports;
pub mod prd_discovery;
pub mod preflight;
pub mod status;
pub mod ticket;
pub mod time;

/// Shared test fixtures: ticket builders and the change fixtures. Public
/// (doc-hidden) rather than `cfg(test)` so the crate's own integration tests
/// (`tests/pg_ticket_repo.rs`) import the same constants — an integration
/// test compiles this crate without `cfg(test)`, and a feature gate would
/// make `cargo test` skip it. Not part of the public API.
#[doc(hidden)]
pub mod test_support;

// Core domain surface, re-exported for downstream crates.
pub use audit::{
    AttestationWarning, AttestationWarningKind, BestPracticesAudit, CompactAttestation,
    KeptPieceAudit, OmissionReason, OmittedPieceAudit, PracticeAttestation,
    PracticeAttestationStatus, QaAdherence, StepOutcome, TurnLatencySummary,
};
pub use escalation::{
    DEFAULT_FAILURE_THRESHOLD, Escalation, EscalationCase, HostToolInstallItem,
    HostToolInstallRequest, escalate, failing_tests, failure_loop, proposal_awaiting_approval,
    record_failure, resume,
};
pub use event::{
    ActionOutcome, Actor, ActorRole, DomainEvent, EventKind, NATS_SUBJECT_PREFIX,
    ParseActorRoleError, SYSTEM_ACTOR_NAME,
};
pub use gate::{
    GateDecider, GateKind, GateResult, GateVerdict, RuleBasedGateDecider, check_definition_of_done,
    check_definition_of_done_without_lifecycle, check_definition_of_ready, check_proposal_present,
};
pub use host_tool::{
    is_valid_host_tool_name, validate_host_tool_basename, validate_host_tool_name,
};
pub use intent_proof::{
    ArtifactKind, ClaimArtifact, IntentClaim, IntentProofManifest, IntentProofResult,
    ProofArtifactBinding, VerifiedClaim, verify_intent_proof,
};
pub use machine::{TransitionError, advance};
pub use openspec_fs::{
    ChangeArtifacts, apply_change_artifacts, change_ids_on_disk, proof_change_ids_on_disk,
    read_change_artifacts, read_environment_preflight, read_environment_preflight_detailed,
    read_test_results, read_verification_plan, valid_change_id,
};
pub use ports::{
    EscalationRecord, EscalationStore, FactoryStateStore, GatewayError, QueueError, SessionGateway,
    SessionHandle, SessionRequest, SessionStore, StorageError, TOOL_ERROR_MAX_CHARS,
    TOOL_INPUT_MAX_CHARS, TOOL_OUTPUT_MAX_CHARS, TicketRepository, TranscriptEntry,
    TranscriptModel, TranscriptStore, TranscriptToolCall, USER_SPEAKER, WorkQueue, WorkTrigger,
    redact_sensitive, sanitize_tool_text,
};
pub use prd_discovery::{
    CreatedDiscoveryTicket, DocumentIntent, IdeaCandidate, IdeaWorkOrder, MAX_PRD_IDEA_CANDIDATES,
    MAX_PRD_PROMOTE_IDEAS, PRD_DISCOVERY_MANIFEST, PRD_DISCOVERY_ROOT,
    PRD_SOURCE_EXCERPT_MAX_CHARS, PrdDiscoveryManifest, PrdDiscoveryProofResult, PrdError, PrdFile,
    PrdSourceBinding, PreparedDiscovery, SourceDocument, SourceFormat, coverage_gaps,
    discovery_dir, draft_atomic_ideas, evaluate_work_order, extract_document_intents,
    extract_document_text, load_manifest, new_discovery_id, prepare_discovery,
    resolve_guideline_documents, sha256_bytes, source_excerpt_for_idea, valid_discovery_id,
    verify_prd_discovery, verify_prd_discovery_structure, write_discovery_source, write_manifest,
};
pub use preflight::{
    EnvironmentPreflight, ProbedExecutable, command_executable, project_preflight_path,
    read_project_preflight, write_project_preflight,
};
pub use status::Status;
pub use ticket::{
    AtomicityVerdict, BlockInfo, BrowserVerification, BrowserVerificationStatus, FailureRecord,
    HumanApproval, Intake, LifecycleReport, OpenSpecLink, PlannedSuite, SuiteResult, SuiteStatus,
    TestResults, Ticket, TicketId, VerificationPlan, is_repo_relative_path,
};
