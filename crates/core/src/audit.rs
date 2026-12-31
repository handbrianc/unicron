//! Structured bestpractices audit records (audit-factory-runs design D4).
//!
//! Every role step records what bestpractices guidance it actually received:
//! the selected documents, requested pieces, kept pieces with their character
//! lengths, omitted pieces with omission reasons, project memory metadata
//! (version, path, and reuse/rebuild flags), models and effort levels,
//! selection skip/failure metadata, the agent's per-piece attestations, and
//! (for verifier steps) QA adherence. The record rides the ticket's existing
//! audit trail as [`crate::event::EventKind::BestPracticesAudit`], so no SQL
//! schema migration is required.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::event::ActorRole;
use crate::time::now;

fn default_role() -> ActorRole {
    ActorRole::System
}

/// How a role step ended, mirroring the orchestrator's outcome vocabulary
/// without coupling core to the orchestrator crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcome {
    #[default]
    Completed,
    Skipped,
    Failed,
    FailingTests,
    ContradictoryRequirements,
    HostTool,
}

/// Timing summary for one step's transcript turns: how many assistant turns
/// occurred and the distribution of gaps between consecutive transcript
/// entries. Optional and serde-defaulted on audit records so legacy rows keep
/// decoding.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TurnLatencySummary {
    #[serde(default)]
    pub assistant_turns: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_gap_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p90_gap_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_gap_ms: Option<u64>,
}

/// Whether a kept piece was attested as applied, not applicable, or not
/// attested at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PracticeAttestationStatus {
    Applied,
    NotApplicable,
    Waived,
    #[default]
    Missing,
}

impl PracticeAttestationStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            PracticeAttestationStatus::Applied => "applied",
            PracticeAttestationStatus::NotApplicable => "not_applicable",
            PracticeAttestationStatus::Waived => "waived",
            PracticeAttestationStatus::Missing => "missing",
        }
    }
}

/// One kept piece's application attestation parsed from the role's final
/// assistant message. `evidence` carries the applied evidence or the
/// not-applicable reason.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PracticeAttestation {
    #[serde(default)]
    pub status: PracticeAttestationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

impl PracticeAttestation {
    pub fn applied(evidence: impl Into<String>) -> Self {
        let evidence = evidence.into();
        Self {
            status: PracticeAttestationStatus::Applied,
            evidence: (!evidence.is_empty()).then_some(evidence),
        }
    }

    pub fn not_applicable(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            status: PracticeAttestationStatus::NotApplicable,
            evidence: (!reason.is_empty()).then_some(reason),
        }
    }

    pub fn waived(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            status: PracticeAttestationStatus::Waived,
            evidence: (!reason.is_empty()).then_some(reason),
        }
    }

    pub fn missing() -> Self {
        Self::default()
    }

    pub fn is_missing(&self) -> bool {
        self.status == PracticeAttestationStatus::Missing
    }
}

/// One bestpractices piece applied to the role task: id, owning document id,
/// character length, and the parsed attestation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptPieceAudit {
    pub id: String,
    #[serde(default)]
    pub document_id: String,
    #[serde(default)]
    pub chars: usize,
    /// Legacy per-piece attestation; omitted when missing so new compact
    /// report records carry no per-piece missing flags.
    #[serde(default, skip_serializing_if = "PracticeAttestation::is_missing")]
    pub attestation: PracticeAttestation,
}

impl KeptPieceAudit {
    pub fn new(id: impl Into<String>, document_id: impl Into<String>, chars: usize) -> Self {
        Self {
            id: id.into(),
            document_id: document_id.into(),
            chars,
            attestation: PracticeAttestation::missing(),
        }
    }
}

/// Why a requested bestpractices piece was not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OmissionReason {
    DuplicateSubsumed,
    #[default]
    #[serde(other)]
    Unknown,
}

impl OmissionReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            OmissionReason::DuplicateSubsumed => "duplicate_subsumed",
            OmissionReason::Unknown => "unknown",
        }
    }
}

/// One requested piece that did not make it into the applied set, with the
/// reason it was omitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmittedPieceAudit {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chars: Option<usize>,
    #[serde(default)]
    pub reason: OmissionReason,
}

impl OmittedPieceAudit {
    pub fn duplicate_or_subsumed(
        id: impl Into<String>,
        document_id: impl Into<String>,
        chars: usize,
    ) -> Self {
        Self {
            id: id.into(),
            document_id: Some(document_id.into()),
            chars: Some(chars),
            reason: OmissionReason::DuplicateSubsumed,
        }
    }

    pub fn unknown(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            document_id: None,
            chars: None,
            reason: OmissionReason::Unknown,
        }
    }
}

/// Verifier QA adherence statement parsed from the final assistant message.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QaAdherence {
    Pass {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    Fail {
        #[serde(default)]
        reason: String,
    },
    #[default]
    Missing,
}

impl QaAdherence {
    pub fn passed(summary: Option<String>) -> Self {
        Self::Pass {
            summary: summary.filter(|summary| !summary.trim().is_empty()),
        }
    }

    pub fn failed(reason: impl Into<String>) -> Self {
        Self::Fail {
            reason: reason.into(),
        }
    }

    pub fn is_missing(&self) -> bool {
        matches!(self, QaAdherence::Missing)
    }

    pub fn is_failing(&self) -> bool {
        matches!(self, QaAdherence::Fail { .. })
    }

    pub fn is_passing(&self) -> bool {
        matches!(self, QaAdherence::Pass { .. })
    }
}

/// One compact best-practices attestation line accepted for a kept piece.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactAttestation {
    pub piece_id: String,
    pub status: PracticeAttestationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Why a compact attestation line was rejected or warned about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttestationWarningKind {
    UnknownId,
    DuplicateId,
    Malformed,
    OverLimit,
}

/// One compact attestation warning rendered in the drill-down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttestationWarning {
    pub kind: AttestationWarningKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piece_id: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

/// The complete bestpractices audit record for one role step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BestPracticesAudit {
    #[serde(default = "default_role")]
    pub role: ActorRole,
    #[serde(default)]
    pub outcome: StepOutcome,
    /// Whether the ticket was judged needed for the step's role; `None` when
    /// the step ended before a verdict was parsed.
    #[serde(default)]
    pub needed: Option<bool>,
    /// The agent's reason when it judged the ticket not needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needfulness_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_effort: Option<String>,
    /// Bestpractices library fingerprint recorded in the reused/rewritten
    /// project memory file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_version: Option<String>,
    /// Deterministic fingerprint over the library and bundle manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_fingerprint: Option<String>,
    /// Sidecar bundle manifest identity used to build this step's memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_manifest: Option<String>,
    /// Path of the role project memory file used for the step (legacy alias of
    /// `role_memory_path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_path: Option<String>,
    /// True when the step reused an existing valid role project memory file.
    #[serde(default)]
    pub memory_reused: bool,
    /// True when the step rebuilt the role project memory file.
    #[serde(default)]
    pub memory_rebuilt: bool,
    /// Path of the shared base project memory file used for the step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_memory_path: Option<String>,
    #[serde(default)]
    pub base_memory_reused: bool,
    #[serde(default)]
    pub base_memory_rebuilt: bool,
    /// Path of the role overlay project memory file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_memory_path: Option<String>,
    #[serde(default)]
    pub role_memory_reused: bool,
    #[serde(default)]
    pub role_memory_rebuilt: bool,
    #[serde(default)]
    pub selected_documents: Vec<String>,
    #[serde(default)]
    pub requested_pieces: Vec<String>,
    #[serde(default)]
    pub kept_pieces: Vec<KeptPieceAudit>,
    #[serde(default)]
    pub omitted_pieces: Vec<OmittedPieceAudit>,
    #[serde(default)]
    pub total_chars: usize,
    #[serde(default)]
    pub selection_ran: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_skipped_reason: Option<String>,
    /// Compact best-practices attestations accepted for this step's kept
    /// pieces.
    #[serde(default)]
    pub compact_attestations: Vec<CompactAttestation>,
    /// Unknown, duplicate, malformed, or over-limit attestation warnings.
    #[serde(default)]
    pub compact_attestation_warnings: Vec<AttestationWarning>,
    /// True when a step with kept pieces produced no compact compliance
    /// report; rendered once instead of per-piece missing flags.
    #[serde(default)]
    pub compact_report_missing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qa_adherence: Option<QaAdherence>,
    /// Wall-clock duration of the role step (session open through outcome
    /// classification), when measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_duration_ms: Option<u64>,
    /// How long the work trigger waited before this step began processing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_wait_ms: Option<u64>,
    /// Transcript turn-latency distribution for the task turn, when measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_latency: Option<TurnLatencySummary>,
    #[serde(default = "now")]
    pub timestamp: DateTime<Utc>,
}

impl Default for BestPracticesAudit {
    fn default() -> Self {
        Self {
            role: default_role(),
            outcome: StepOutcome::default(),
            needed: None,
            needfulness_reason: None,
            task_model: None,
            task_effort: None,
            selection_model: None,
            selection_effort: None,
            memory_version: None,
            bundle_fingerprint: None,
            bundle_manifest: None,
            memory_path: None,
            memory_reused: false,
            memory_rebuilt: false,
            base_memory_path: None,
            base_memory_reused: false,
            base_memory_rebuilt: false,
            role_memory_path: None,
            role_memory_reused: false,
            role_memory_rebuilt: false,
            selected_documents: Vec::new(),
            requested_pieces: Vec::new(),
            kept_pieces: Vec::new(),
            omitted_pieces: Vec::new(),
            total_chars: 0,
            selection_ran: false,
            selection_skipped_reason: None,
            compact_attestations: Vec::new(),
            compact_attestation_warnings: Vec::new(),
            compact_report_missing: false,
            failure_stage: None,
            qa_adherence: None,
            step_duration_ms: None,
            queue_wait_ms: None,
            turn_latency: None,
            timestamp: now(),
        }
    }
}

impl BestPracticesAudit {
    /// Start a fresh audit record for a role step.
    pub fn new(role: ActorRole) -> Self {
        Self {
            role,
            ..Self::default()
        }
    }

    /// The ids of the pieces applied to the step, in selection order.
    pub fn kept_piece_ids(&self) -> Vec<String> {
        self.kept_pieces
            .iter()
            .map(|piece| piece.id.clone())
            .collect()
    }

    /// Whether any kept piece still lacks an attestation. New compact-report
    /// records use `compact_report_missing` instead of per-piece flags.
    pub fn has_missing_attestations(&self) -> bool {
        if !self.compact_attestations.is_empty()
            || !self.compact_attestation_warnings.is_empty()
            || self.compact_report_missing
        {
            return false;
        }
        self.kept_pieces
            .iter()
            .any(|piece| piece.attestation.is_missing())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_records_round_trip_and_legacy_payloads_default() {
        let mut audit = BestPracticesAudit::new(ActorRole::Verifier);
        audit.outcome = StepOutcome::Completed;
        audit.needed = Some(true);
        audit.task_model = Some("provider/task-model#high".to_string());
        audit.task_effort = Some("high".to_string());
        audit.selection_model = Some("provider/selection-model".to_string());
        audit.selection_effort = Some("default".to_string());
        audit.memory_version = Some("0123456789abcdef".to_string());
        audit.memory_path = Some("/projects/demo/.unicron/memory/verifier.md".to_string());
        audit.memory_reused = true;
        audit.memory_rebuilt = false;
        audit.selected_documents = vec!["vol-01-code".to_string()];
        audit.requested_pieces = vec!["vol-01-code#1-1-clarity".to_string()];
        audit.kept_pieces = vec![{
            let mut piece = KeptPieceAudit::new("vol-01-code#1-1-clarity", "vol-01-code", 42);
            piece.attestation = PracticeAttestation::applied("tests added");
            piece
        }];
        audit.omitted_pieces = vec![
            OmittedPieceAudit::duplicate_or_subsumed("a#document", "a", 10),
            OmittedPieceAudit::unknown("bogus#id"),
        ];
        audit.total_chars = 42;
        audit.qa_adherence = Some(QaAdherence::passed(Some("guardrails satisfied".into())));
        audit.failure_stage = None;
        audit.selection_ran = true;

        let json = serde_json::to_string(&audit).unwrap();
        assert!(!json.contains("budget_chars"), "{json}");
        assert!(!json.contains("selection_reused"), "{json}");
        let back: BestPracticesAudit = serde_json::from_str(&json).unwrap();
        assert_eq!(back, audit);
        assert_eq!(back.kept_piece_ids(), vec!["vol-01-code#1-1-clarity"]);
        assert_eq!(back.memory_version.as_deref(), Some("0123456789abcdef"));
        assert_eq!(
            back.memory_path.as_deref(),
            Some("/projects/demo/.unicron/memory/verifier.md")
        );
        assert!(back.memory_reused);
        assert!(!back.memory_rebuilt);

        // Payloads written before newer audit fields default cleanly.
        let legacy: BestPracticesAudit = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.role, ActorRole::System);
        assert_eq!(legacy.outcome, StepOutcome::Completed);
        assert!(legacy.needed.is_none());
        assert!(legacy.needfulness_reason.is_none());
        assert!(legacy.kept_pieces.is_empty());
        assert!(legacy.selection_skipped_reason.is_none());
        assert!(legacy.memory_version.is_none());
        assert!(legacy.memory_path.is_none());
        assert!(!legacy.memory_reused);
        assert!(!legacy.memory_rebuilt);
        assert!(legacy.qa_adherence.is_none());

        // Legacy budget and selection-reuse fields are ignored rather than
        // refusing to decode.
        let legacy: BestPracticesAudit =
            serde_json::from_str(r#"{"budget_chars":100,"selection_reused":true}"#).unwrap();
        assert_eq!(legacy.role, ActorRole::System);
        assert!(legacy.memory_version.is_none());
        assert!(legacy.memory_path.is_none());
        assert!(!legacy.memory_reused);
        assert!(!legacy.memory_rebuilt);

        // The skipped outcome and needfulness decision serialize in snake_case
        // and round-trip.
        audit.outcome = StepOutcome::Skipped;
        audit.needed = Some(false);
        audit.needfulness_reason = Some("no privacy surface changed".to_string());
        let json = serde_json::to_string(&audit).unwrap();
        assert!(json.contains(r#""outcome":"skipped""#), "{json}");
        let back: BestPracticesAudit = serde_json::from_str(&json).unwrap();
        assert_eq!(back, audit);
        assert_eq!(back.outcome, StepOutcome::Skipped);
        assert_eq!(back.needed, Some(false));
        assert_eq!(
            back.needfulness_reason.as_deref(),
            Some("no privacy surface changed")
        );

        let kept: KeptPieceAudit =
            serde_json::from_str(r#"{"id":"doc#piece","document_id":"doc","chars":7}"#).unwrap();
        assert_eq!(kept.attestation, PracticeAttestation::missing());
        assert!(kept.attestation.is_missing());

        let omitted: OmittedPieceAudit = serde_json::from_str(r#"{"id":"doc#piece"}"#).unwrap();
        assert_eq!(omitted.reason, OmissionReason::Unknown);
        assert_eq!(omitted.reason.as_str(), "unknown");

        // Legacy `over_budget` omissions decode as Unknown via serde(other).
        let legacy_omitted: OmittedPieceAudit =
            serde_json::from_str(r#"{"reason":"over_budget","id":"x"}"#).unwrap();
        assert_eq!(legacy_omitted.id, "x");
        assert_eq!(legacy_omitted.reason, OmissionReason::Unknown);
        assert_eq!(
            serde_json::to_string(&OmissionReason::DuplicateSubsumed).unwrap(),
            r#""duplicate_subsumed""#
        );
        assert_eq!(
            serde_json::to_string(&OmissionReason::Unknown).unwrap(),
            r#""unknown""#
        );

        let qa: QaAdherence = serde_json::from_str(r#""missing""#).unwrap();
        assert!(qa.is_missing());
        let qa: QaAdherence = serde_json::from_str(r#"{"pass":{"summary":"ok"}}"#).unwrap();
        assert!(qa.is_passing());
    }

    #[test]
    fn compact_audit_records_round_trip_without_legacy_missing_flags() {
        let mut audit = BestPracticesAudit::new(ActorRole::Implementer);
        audit.outcome = StepOutcome::Completed;
        audit.needed = Some(true);
        audit.task_model = Some("provider/task-model".to_string());
        audit.bundle_fingerprint = Some("fedcba9876543210".to_string());
        audit.bundle_manifest = Some("bundles.json schema 1".to_string());
        audit.base_memory_path = Some("/proj/.unicron/memory/base.md".to_string());
        audit.base_memory_reused = true;
        audit.role_memory_path = Some("/proj/.unicron/memory/implementer.md".to_string());
        audit.role_memory_rebuilt = true;
        audit.kept_pieces = vec![
            KeptPieceAudit::new("vol-01#1-1", "vol-01", 42),
            KeptPieceAudit::new("vol-01#1-2", "vol-01", 17),
        ];
        audit.omitted_pieces = vec![OmittedPieceAudit::duplicate_or_subsumed(
            "vol-01#1-1",
            "vol-01",
            42,
        )];
        audit.total_chars = 59;
        audit.compact_attestations = vec![
            CompactAttestation {
                piece_id: "vol-01#1-1".to_string(),
                status: PracticeAttestationStatus::Applied,
                detail: Some("tests added".to_string()),
            },
            CompactAttestation {
                piece_id: "vol-01#1-2".to_string(),
                status: PracticeAttestationStatus::Waived,
                detail: Some("not applicable to docs-only change".to_string()),
            },
        ];
        audit.compact_attestation_warnings = vec![
            AttestationWarning {
                kind: AttestationWarningKind::UnknownId,
                piece_id: Some("nope#1".to_string()),
                message: "unknown piece id".to_string(),
                line: Some("unicron-practice: nope#1 applied — x".to_string()),
            },
            AttestationWarning {
                kind: AttestationWarningKind::DuplicateId,
                piece_id: Some("vol-01#1-1".to_string()),
                message: "duplicate piece id".to_string(),
                line: None,
            },
            AttestationWarning {
                kind: AttestationWarningKind::Malformed,
                piece_id: None,
                message: "malformed compact attestation".to_string(),
                line: Some("unicron-practice: broken".to_string()),
            },
            AttestationWarning {
                kind: AttestationWarningKind::OverLimit,
                piece_id: None,
                message: "beyond the eight-line cap".to_string(),
                line: None,
            },
        ];
        audit.compact_report_missing = false;

        let json = serde_json::to_string(&audit).unwrap();
        assert!(!json.contains("\"attestation\""), "{json}");
        assert!(!json.contains("\"selection_model\""), "{json}");
        assert!(!json.contains("budget_chars"), "{json}");
        assert!(json.contains("\"compact_attestations\""), "{json}");
        assert!(json.contains("\"bundle_fingerprint\""), "{json}");
        assert!(json.contains("\"duplicate_subsumed\""), "{json}");
        assert!(json.contains("\"unknown_id\""), "{json}");
        assert!(json.contains("\"over_limit\""), "{json}");
        let back: BestPracticesAudit = serde_json::from_str(&json).unwrap();
        assert_eq!(back, audit);
        assert!(!back.has_missing_attestations());
        assert_eq!(
            back.base_memory_path.as_deref(),
            Some("/proj/.unicron/memory/base.md")
        );
        assert!(back.base_memory_reused);
        assert!(back.role_memory_rebuilt);

        // A processed step with kept pieces and no compact report is flagged
        // once, not per retained piece.
        let mut missing_report = BestPracticesAudit::new(ActorRole::Verifier);
        missing_report.kept_pieces = vec![KeptPieceAudit::new("vol-01#1-1", "vol-01", 0)];
        missing_report.compact_report_missing = true;
        let json = serde_json::to_string(&missing_report).unwrap();
        assert!(!json.contains("\"attestation\""), "{json}");
        assert!(json.contains("\"compact_report_missing\":true"), "{json}");
        let back: BestPracticesAudit = serde_json::from_str(&json).unwrap();
        assert!(back.compact_report_missing);
        assert!(!back.has_missing_attestations());
    }

    #[test]
    fn legacy_audit_records_decode_missing_attestations_and_default_new_fields() {
        let raw = r#"{
            "role": "verifier",
            "outcome": "completed",
            "selection_model": "provider/old-selection",
            "selection_ran": true,
            "budget_chars": 4000,
            "kept_pieces": [{"id": "doc#piece", "document_id": "doc", "chars": 7}],
            "omitted_pieces": [{"id": "doc#other", "reason": "over_budget"}],
            "qa_adherence": "missing"
        }"#;
        let legacy: BestPracticesAudit = serde_json::from_str(raw).unwrap();
        assert_eq!(
            legacy.selection_model.as_deref(),
            Some("provider/old-selection")
        );
        assert!(legacy.selection_ran);
        assert_eq!(
            legacy.kept_pieces[0].attestation,
            PracticeAttestation::missing()
        );
        assert!(legacy.has_missing_attestations());
        assert_eq!(legacy.omitted_pieces[0].reason, OmissionReason::Unknown);
        assert!(legacy.bundle_fingerprint.is_none());
        assert!(legacy.base_memory_path.is_none());
        assert!(!legacy.base_memory_reused);
        assert!(!legacy.role_memory_rebuilt);
        assert!(legacy.compact_attestations.is_empty());
        assert!(legacy.compact_attestation_warnings.is_empty());
        assert!(!legacy.compact_report_missing);
        assert!(legacy.qa_adherence.unwrap().is_missing());
    }
}
