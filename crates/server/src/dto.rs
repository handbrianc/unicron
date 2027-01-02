//! Wire DTOs shared by the SSR server and the WASM islands.
//!
//! These mirror the domain types but use plain `String`s for ids and
//! timestamps so the `hydrate` build needs no `uuid`/`chrono`; the server maps
//! from `unicron-core` types into these (feature `ssr`).

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A ticket as shown on the board (one card) and in drill-down summaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TicketSummary {
    pub id: String,
    pub title: String,
    /// Pipeline status, snake_case (`idea`, `proposed`, …, `blocked`).
    pub status: String,
    /// The linked OpenSpec change id, when any.
    pub change_id: Option<String>,
    /// Whether a proposal exists (stored on the ticket or on disk).
    pub has_proposal: bool,
    pub dashboard_facing: bool,
    /// Escalation info while blocked.
    pub blocked: Option<BlockedInfo>,
    /// Whether a linked agent session is currently generating.
    pub active: bool,
    /// How many agent sessions have worked this ticket.
    pub session_count: u32,
    /// Persisted project execution-order rank, when assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_order: Option<u64>,
    pub updated_at: String,
}

/// Escalation details for a blocked card: the human-in-the-loop case, the
/// reason, and the evidence the escalation carried.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BlockedInfo {
    /// The escalation case, snake_case (e.g. `failing_tests`).
    pub case: String,
    /// Human-facing case label ("failing tests").
    pub case_label: String,
    pub reason: String,
    pub evidence: Vec<String>,
    /// Status the ticket returns to when resumed.
    pub prior_status: String,
    pub blocked_at: String,
    /// Legacy single pending host tool installation request for
    /// `host_tool_installation` blocks; serde-defaulted for older payloads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_tool: Option<HostToolInstallInfo>,
    /// Summarized list of identified missing host executables with their
    /// install plans or manual-install guidance; serde-defaulted for older
    /// payloads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_tools: Vec<HostToolInstallItemInfo>,
}

/// A pending host tool installation shown in the blocked drill-down. Passwords
/// are never part of this wire object or persisted state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HostToolInstallInfo {
    pub tool: String,
    pub package_manager: String,
    pub packages: Vec<String>,
    pub install_command: String,
    #[serde(default)]
    pub requires_approval: bool,
    #[serde(default)]
    pub sudo_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One identified missing host executable in the blocked list: either a typed
/// install plan or manual-install guidance. Passwords are never part of this
/// wire object or persisted state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HostToolInstallItemInfo {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<HostToolInstallInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_guidance: Option<String>,
}

/// The latest refused gate evaluation shown in the ticket drill-down: the
/// gate slug, every unmet criterion, the decider identity, and when the gate
/// ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GateRefusalDto {
    #[serde(default)]
    pub gate: String,
    #[serde(default)]
    pub unmet_criteria: Vec<String>,
    #[serde(default)]
    pub decided_by: String,
    #[serde(default)]
    pub at: String,
}

/// An agent session bound to a ticket (session-linkage spec).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SessionInfo {
    pub session_id: String,
    pub ticket_id: String,
    /// The agent role driving the session (`planner`, `implementer`, …).
    pub role: String,
    /// The configured task model (`<provider>/<model>[#variant]`). `None`
    /// for historical sessions recorded before model capture.
    pub model: Option<String>,
    pub opened_at: String,
    /// Currently generating (live indicator).
    pub active: bool,
    /// Persisted closed state (survives a server restart).
    pub closed: bool,
    /// When the persisted session was closed, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    /// Chronological role slugs that drove this session (ticket-scoped
    /// agent history, oldest first, consecutive duplicates collapsed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_history: Vec<String>,
}

/// Split a session's task model string (`<provider>/<model>[#variant]`) into
/// the model reference and its effort level (`variant`, else `default`).
/// Shared by the board's session list and audit rendering.
pub fn parse_session_model(model: &str) -> (String, String) {
    let trimmed = model.trim();
    match trimmed.rsplit_once('#') {
        Some((reference, variant)) if !reference.is_empty() && !variant.is_empty() => {
            (reference.to_string(), variant.to_string())
        }
        _ => (trimmed.to_string(), "default".to_string()),
    }
}

/// A rendered document (proposal or supplemental doc) in the drill-down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Doc {
    pub name: String,
    pub content: String,
}

/// The creator's guided intake in the drill-down (design D1): what the
/// ticket is for plus the one-per-line constraint and acceptance lists the
/// planner is prompted with. Absent (`null`) when the creator supplied
/// nothing — all-empty intake stores as no intake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IntakeInfo {
    /// The free-text goal; `None` when the creator left it blank.
    pub goal: Option<String>,
    pub constraints: Vec<String>,
    pub acceptance: Vec<String>,
}

/// Board columns in left-to-right lifecycle order, covering all nineteen
/// bestpractices job-role statuses (matches `unicron_core::Status::ALL`).
pub const COLUMNS: [&str; 19] = [
    "idea",
    "ux_researcher",
    "product_designer",
    "proposed",
    "ready",
    "implementing",
    "frontend_engineer",
    "data_engineer",
    "ai_ml_engineer",
    "platform_engineer",
    "security_engineer",
    "technical_writer",
    "verifying",
    "devops_release_engineer",
    "site_reliability_engineer",
    "support_engineer",
    "privacy_compliance_engineer",
    "done",
    "blocked",
];

/// The ticket lifecycle routing chain, in board order, excluding `blocked`.
/// Every non-terminal, non-blocked status advances to its successor.
pub const PIPELINE: [&str; 18] = [
    "idea",
    "ux_researcher",
    "product_designer",
    "proposed",
    "ready",
    "implementing",
    "frontend_engineer",
    "data_engineer",
    "ai_ml_engineer",
    "platform_engineer",
    "security_engineer",
    "technical_writer",
    "verifying",
    "devops_release_engineer",
    "site_reliability_engineer",
    "support_engineer",
    "privacy_compliance_engineer",
    "done",
];

#[cfg(all(test, feature = "ssr"))]
mod tests {
    /// The wire column list stays in lockstep with the domain pipeline. The
    /// const cannot build from `Status::ALL` directly — dto compiles for the
    /// hydrate (wasm) build, and unicron-core is ssr-only — so the derive
    /// runs as this test instead: adding a status breaks the build here.
    #[test]
    fn columns_match_the_domain_pipeline_order() {
        use unicron_core::Status;
        let expected: Vec<String> = Status::ALL
            .iter()
            .map(|status| status.to_string())
            .collect();
        assert_eq!(super::COLUMNS.as_slice(), expected.as_slice());

        let mut pipeline = vec![Status::Idea.to_string()];
        let mut current = Status::Idea;
        while let Some(next) = current.next_status() {
            pipeline.push(next.to_string());
            current = next;
        }
        assert_eq!(super::PIPELINE.as_slice(), pipeline.as_slice());
        assert_eq!(Status::Done.next_status(), None);
        assert_eq!(Status::Blocked.next_status(), None);
    }

    #[test]
    fn prd_discovery_payloads_default_optional_fields() {
        let proof: super::PrdDiscoveryProofDto = serde_json::from_value(serde_json::json!({
            "verified": false,
            "discovery_id": "prd-legacy",
            "error": "refused",
            "lean_version": null,
            "output": null
        }))
        .expect("legacy PRD proof payload");
        assert!(proof.theorems.is_empty());
        assert!(proof.sources.is_empty());
        assert_eq!(proof.document_intents, 0);
        assert_eq!(proof.ideas, 0);

        let record: super::PrdDiscoveryRecordDto =
            serde_json::from_value(serde_json::json!({"discovery_id": "prd-legacy"}))
                .expect("legacy PRD record payload");
        assert!(record.sources.is_empty());
        assert!(record.guideline_documents.is_empty());
        assert!(record.document_intents.is_empty());
        assert!(record.ideas.is_empty());
        assert!(record.groups.is_empty());
        assert!(record.proof.is_none());
        assert!(record.created_tickets.is_empty());

        let legacy_with_idea_and_ticket: super::PrdDiscoveryRecordDto =
            serde_json::from_value(serde_json::json!({
                "discovery_id": "prd-legacy-2",
                "ideas": [{
                    "id": "idea-1",
                    "title": "Legacy idea",
                    "intent": "The system SHALL stay compatible.",
                    "covers": ["src-1-i0"],
                    "acceptance": []
                }],
                "created_tickets": [{
                    "id": "tkt-legacy",
                    "title": "Legacy ticket",
                    "idea_id": "idea-1"
                }]
            }))
            .expect("legacy PRD record with idea and ticket");
        assert!(legacy_with_idea_and_ticket.groups.is_empty());
        assert_eq!(legacy_with_idea_and_ticket.ideas[0].group_id, None);
        assert!(
            legacy_with_idea_and_ticket.created_tickets[0]
                .idea_ids
                .is_empty()
        );
        assert_eq!(
            legacy_with_idea_and_ticket.created_tickets[0].group_id,
            None
        );
    }

    #[test]
    fn legacy_suite_and_tool_payloads_default_new_fields() {
        let suite: super::SuiteResultDto = serde_json::from_value(serde_json::json!({
            "passed": true,
            "summary": "old shape",
            "output_ref": null
        }))
        .expect("legacy suite payload");
        assert_eq!(suite.status, "");
        assert!(suite.evidence.is_empty());
        assert!(suite.residual_risk.is_none());

        let results: super::TestResultsDto = serde_json::from_value(serde_json::json!({
            "unit": {"passed": true, "summary": "old unit", "output_ref": null},
            "integration": null,
            "e2e": null
        }))
        .expect("legacy test results payload");
        assert!(results.residual_risk.is_none());
        assert_eq!(results.unit.expect("unit").summary, "old unit");

        let audit: super::BestPracticesAuditInfo = serde_json::from_value(serde_json::json!({
            "role": "implementer",
            "outcome": "completed",
            "task_model": null,
            "task_effort": null,
            "selection_model": null,
            "selection_effort": null,
            "budget_chars": 100,
            "selection_reused": true,
            "selection_skipped_reason": null,
            "failure_stage": null,
            "qa_adherence": null,
            "timestamp": "2026-01-01T00:00:00+00:00"
        }))
        .expect("legacy audit payload");
        assert!(audit.needed.is_none());
        assert!(audit.needfulness_reason.is_none());
        assert!(audit.memory_version.is_none());
        assert!(audit.memory_path.is_none());
        assert!(!audit.memory_reused);
        assert!(!audit.memory_rebuilt);
        assert!(audit.selected_documents.is_empty());
        assert!(audit.step_duration_ms.is_none());
        assert!(audit.queue_wait_ms.is_none());
        assert!(audit.turn_latency.is_none());
        let encoded = serde_json::to_value(&audit).expect("serialize audit");
        assert!(encoded.get("step_duration_ms").is_none(), "{encoded}");
        assert!(encoded.get("queue_wait_ms").is_none(), "{encoded}");
        assert!(encoded.get("turn_latency").is_none(), "{encoded}");
        assert!(encoded.get("budget_chars").is_none(), "{encoded}");
        assert!(encoded.get("selection_reused").is_none(), "{encoded}");

        let part: super::TranscriptPart = serde_json::from_value(serde_json::json!({
            "type": "tool",
            "id": "call_1",
            "name": "read",
            "status": "completed"
        }))
        .expect("legacy tool part payload");
        match part {
            super::TranscriptPart::Tool {
                exit,
                truncated,
                output_ref,
                ..
            } => {
                assert!(exit.is_none());
                assert!(!truncated);
                assert!(output_ref.is_none());
            }
            other => panic!("expected tool part, got {other:?}"),
        }
    }

    #[test]
    fn browser_e2e_display_validity_matches_complete_gate_checks() {
        let mut suite = super::SuiteResultDto {
            passed: true,
            summary: "browser e2e passed".to_string(),
            output_ref: Some("openspec/changes/x/evidence/e2e.log".to_string()),
            status: "executed".to_string(),
            evidence: vec!["openspec/changes/x/evidence/e2e.log".to_string()],
            residual_risk: None,
            browser_engine: Some("chromium".to_string()),
            browser_runner_evidence: Some(
                "openspec/changes/x/evidence/browser-runner.log".to_string(),
            ),
        };
        assert!(suite.is_valid_executed_browser_e2e());
        suite.browser_engine = Some("   ".to_string());
        assert!(!suite.is_valid_executed_browser_e2e());
        suite.browser_engine = Some("chromium".to_string());
        suite.browser_runner_evidence = Some("../escape.log".to_string());
        assert!(!suite.is_valid_executed_browser_e2e());
        suite.browser_runner_evidence =
            Some("openspec/changes/x/evidence/browser-runner.log".to_string());
        suite.output_ref = None;
        assert!(!suite.is_valid_executed_browser_e2e());
        suite.output_ref = Some("openspec/changes/x/evidence/e2e.log".to_string());
        suite.summary = "  ".to_string();
        assert!(!suite.is_valid_executed_browser_e2e());
    }
}

/// One recorded suite's result in the drill-down (the verifier's
/// attestation, record-test-results D1): what ran, its honest execution
/// status, evidence, and whether it passed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SuiteResultDto {
    pub passed: bool,
    pub summary: String,
    pub output_ref: Option<String>,
    /// `executed`, `inapplicable`, `not_run`, `manual`, or `unspecified`.
    #[serde(default)]
    pub status: String,
    /// Repository-relative evidence paths (test files and saved logs).
    #[serde(default)]
    pub evidence: Vec<String>,
    /// What remains unverified when the suite is inapplicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residual_risk: Option<String>,
    /// Browser engine declared for executed browser E2E results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_engine: Option<String>,
    /// Repository-relative browser-runner evidence for executed browser E2E.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_runner_evidence: Option<String>,
}

/// Wire-side mirror of the core gate's repository-relative evidence path rule.
/// Kept local because the hydrate (wasm) build does not link `unicron-core`;
/// keep in lockstep with `unicron_core::is_repo_relative_path`.
fn is_repo_relative_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed != raw {
        return false;
    }
    if trimmed.contains("://") || trimmed.contains('\\') || trimmed.contains('\0') {
        return false;
    }
    if trimmed.starts_with('/') || trimmed.starts_with('~') {
        return false;
    }
    let path = std::path::Path::new(trimmed);
    if !path.is_relative() {
        return false;
    }
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::Normal(part) => {
                components.push(part.to_string_lossy().into_owned());
            }
            std::path::Component::CurDir => {}
            _ => return false,
        }
    }
    !(components.is_empty() || components.first().is_some_and(|part| part == "tmp"))
}

impl SuiteResultDto {
    /// Mirrors the Definition-of-Done gate's complete validity checks for an
    /// executed browser E2E suite; the board only claims the suite passed when
    /// the gate would also accept it.
    pub fn is_valid_executed_browser_e2e(&self) -> bool {
        self.status == "executed"
            && self.passed
            && !self.summary.trim().is_empty()
            && !self.evidence.is_empty()
            && self.evidence.iter().all(|path| is_repo_relative_path(path))
            && self
                .output_ref
                .as_deref()
                .is_some_and(is_repo_relative_path)
            && self
                .browser_engine
                .as_deref()
                .is_some_and(|engine| !engine.trim().is_empty())
            && self
                .browser_runner_evidence
                .as_deref()
                .is_some_and(is_repo_relative_path)
    }
}

/// The recorded test results the Definition-of-done gate consumed — a wire
/// mirror of `unicron_core::ticket::TestResults`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TestResultsDto {
    pub unit: Option<SuiteResultDto>,
    pub integration: Option<SuiteResultDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_e2e: Option<SuiteResultDto>,
    pub e2e: Option<SuiteResultDto>,
    /// What remains unverified after the recorded results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residual_risk: Option<String>,
}

/// One planned verification suite in the drill-down (wire mirror of
/// `unicron_core::ticket::PlannedSuite`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PlannedSuiteDto {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub runnable: bool,
    #[serde(default)]
    pub evidence: String,
    #[serde(default)]
    pub test_paths: Vec<String>,
}

/// The planned verification capability attached to a ticket at Definition of
/// Ready (wire mirror of `unicron_core::ticket::VerificationPlan`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VerificationPlanDto {
    #[serde(default)]
    pub browser_facing: Option<bool>,
    #[serde(default)]
    pub unit: Option<PlannedSuiteDto>,
    #[serde(default)]
    pub integration: Option<PlannedSuiteDto>,
    #[serde(default)]
    pub host_e2e: Option<PlannedSuiteDto>,
    #[serde(default)]
    pub e2e: Option<PlannedSuiteDto>,
    #[serde(default)]
    pub environment: String,
}

/// The recorded post-Done project lifecycle outcome (wire mirror of
/// `unicron_core::ticket::LifecycleReport`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LifecycleDto {
    #[serde(default)]
    pub change_id: String,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub archive_path: Option<String>,
    #[serde(default)]
    pub specs_synced: Vec<String>,
    #[serde(default)]
    pub committed: bool,
    #[serde(default)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub cleaned: Vec<String>,
    #[serde(default)]
    pub guidance_updated: bool,
    #[serde(default)]
    pub codegraph_updated: bool,
    #[serde(default)]
    pub proofs_verified: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
    pub at: String,
}

/// One artifact digest bound into an intent-proof claim (wire mirror of
/// `unicron_core::intent_proof::ProofArtifactBinding`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProofArtifactDto {
    pub path: String,
    /// `proposal`, `built_code`, or `test_code`.
    pub kind: String,
    pub sha256: String,
}

/// One verified claim in the drill-down's intent-proof result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IntentClaimDto {
    pub id: String,
    pub outcome_id: String,
    pub statement: String,
    pub theorem: String,
    pub artifacts: Vec<ProofArtifactDto>,
    pub required_suites: Vec<String>,
}

/// The Lean intent-proof verification result the Definition-of-done gate
/// consumed — a wire mirror of `unicron_core::intent_proof::IntentProofResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct IntentProofDto {
    pub verified: bool,
    pub change_id: String,
    pub claims: Vec<IntentClaimDto>,
    pub proposal_sha256: Option<String>,
    pub error: Option<String>,
    pub lean_version: Option<String>,
    pub output: Option<String>,
    /// Fixed proof kind label (`evidence_binding`), defaulting legacy results
    /// to the same kind.
    #[serde(default = "default_proof_kind")]
    pub proof_kind: String,
}

fn default_proof_kind() -> String {
    "evidence_binding".to_string()
}

/// One kept bestpractices piece's audit record: identity, owning document,
/// character length, and the agent's parsed attestation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KeptPieceInfo {
    pub id: String,
    #[serde(default)]
    pub document_id: String,
    #[serde(default)]
    pub chars: usize,
    #[serde(default)]
    pub attestation: PracticeAttestationInfo,
}

/// The parsed application attestation for one kept piece: `applied`,
/// `not_applicable`, or `missing`, with the evidence or reason when present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PracticeAttestationInfo {
    /// `applied`, `not_applicable`, or `missing` (snake_case, as recorded).
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

/// One requested bestpractices piece omitted from the applied set, with the
/// reason it was omitted (`duplicate_subsumed`, `unknown`; legacy
/// `over_budget` decodes as `unknown`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OmittedPieceInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chars: Option<usize>,
    pub reason: String,
}

/// The verifier's QA adherence result in the drill-down's audit record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct QaAdherenceInfo {
    /// `pass`, `fail`, or `missing`.
    pub status: String,
    /// The pass summary or the fail reason, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One accepted compact best-practices attestation line in the drill-down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CompactAttestationInfo {
    pub piece_id: String,
    /// `applied` or `waived`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One rejected compact best-practices attestation warning in the drill-down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AttestationWarningInfo {
    /// `unknown_id`, `duplicate_id`, `malformed`, or `over_limit`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piece_id: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

/// One probed executable entry in the canonical environment preflight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProbedExecutableDto {
    pub name: String,
    pub available: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub probe_command: String,
    pub exit_code: Option<i32>,
    pub probe_output: Option<String>,
}

/// The canonical environment preflight summary and blockers in the drill-down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EnvironmentPreflightDto {
    pub schema: String,
    pub environment: String,
    #[serde(default)]
    pub tools: Vec<ProbedExecutableDto>,
    #[serde(default)]
    pub missing_required: Vec<String>,
}

/// Human-recorded browser verification decision (drill-down).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BrowserVerificationDto {
    pub status: String,
    pub actor: String,
    pub recorded_at: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiver_reason: Option<String>,
}

/// One recorded role step's structured bestpractices audit: what guidance the
/// step received and how it attested applying it (audit-factory-runs design
/// D4). The wire mirror of `unicron_core::audit::BestPracticesAudit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BestPracticesAuditInfo {
    pub role: String,
    /// `completed`, `skipped`, `failed`, `failing_tests`, or
    /// `contradictory_requirements`.
    pub outcome: String,
    /// Whether the ticket was judged needed for the step's role; `None` for
    /// legacy records and early infrastructure failures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needed: Option<bool>,
    /// The agent's reason when it judged the ticket not needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needfulness_reason: Option<String>,
    pub task_model: Option<String>,
    pub task_effort: Option<String>,
    pub selection_model: Option<String>,
    pub selection_effort: Option<String>,
    /// Deterministic fingerprint over the library and bundle manifest.
    #[serde(default)]
    pub bundle_fingerprint: Option<String>,
    /// Sidecar bundle manifest identity.
    #[serde(default)]
    pub bundle_manifest: Option<String>,
    /// Bestpractices library fingerprint recorded in the reused/rewritten
    /// project memory file.
    #[serde(default)]
    pub memory_version: Option<String>,
    /// Path of the project memory file used for the step.
    #[serde(default)]
    pub memory_path: Option<String>,
    /// True when the step reused an existing valid project memory file.
    #[serde(default)]
    pub memory_reused: bool,
    /// True when the step rebuilt the project memory file.
    #[serde(default)]
    pub memory_rebuilt: bool,
    /// Shared base project memory path.
    #[serde(default)]
    pub base_memory_path: Option<String>,
    #[serde(default)]
    pub base_memory_reused: bool,
    #[serde(default)]
    pub base_memory_rebuilt: bool,
    /// Role overlay project memory path.
    #[serde(default)]
    pub role_memory_path: Option<String>,
    #[serde(default)]
    pub role_memory_reused: bool,
    #[serde(default)]
    pub role_memory_rebuilt: bool,
    /// Accepted compact best-practices attestations.
    #[serde(default)]
    pub compact_attestations: Vec<CompactAttestationInfo>,
    /// Unknown, duplicate, malformed, or over-limit attestation warnings.
    #[serde(default)]
    pub compact_attestation_warnings: Vec<AttestationWarningInfo>,
    /// True when a step with kept pieces produced no compact report.
    #[serde(default)]
    pub compact_report_missing: bool,
    #[serde(default)]
    pub selected_documents: Vec<String>,
    #[serde(default)]
    pub requested_pieces: Vec<String>,
    #[serde(default)]
    pub kept_pieces: Vec<KeptPieceInfo>,
    #[serde(default)]
    pub omitted_pieces: Vec<OmittedPieceInfo>,
    #[serde(default)]
    pub total_chars: usize,
    #[serde(default)]
    pub selection_ran: bool,
    pub selection_skipped_reason: Option<String>,
    pub failure_stage: Option<String>,
    pub qa_adherence: Option<QaAdherenceInfo>,
    /// Wall-clock duration of the role step in milliseconds, when measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_duration_ms: Option<u64>,
    /// How long the work trigger waited for its turn before the step began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_wait_ms: Option<u64>,
    /// Transcript turn-latency distribution for the task turn, when measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_latency: Option<TurnLatencyInfo>,
    pub timestamp: String,
}

/// Wire mirror of `unicron_core::audit::TurnLatencySummary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TurnLatencyInfo {
    #[serde(default)]
    pub assistant_turns: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_gap_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p90_gap_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_gap_ms: Option<u64>,
}

/// Full drill-down data for one ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TicketDetail {
    pub id: String,
    pub title: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub change_id: Option<String>,
    /// The creator's guided intake (design D1); `None` when the creator
    /// supplied nothing.
    pub intake: Option<IntakeInfo>,
    pub dashboard_facing: bool,
    pub blocked: Option<BlockedInfo>,
    /// The latest refused Definition of Ready evaluation while the ticket is
    /// waiting on readiness criteria; `None` once the latest result is
    /// approved or when no readiness evaluation has run.
    #[serde(default)]
    pub definition_of_ready_refusal: Option<GateRefusalDto>,
    /// The ticket's current-state documentation (seeded from the linked
    /// change's design docs), when one exists. Serde-defaulted for older
    /// payloads.
    #[serde(default)]
    pub current_state_doc: Option<String>,
    /// The proposal, when one exists (disk first, then the stored snapshot).
    pub proposal: Option<Doc>,
    /// Supplemental documents.
    pub supplemental_docs: Vec<Doc>,
    /// True when an OpenSpec change is linked but no proposal exists anywhere;
    /// the UI shows the missing-proposal state with the factory-rule link.
    pub proposal_missing: bool,
    /// Whether a human approval of the proposal is recorded (the Definition
    /// of Ready's approval criterion).
    pub approved: bool,
    /// The test results the verifier recorded and the Definition-of-done
    /// gate consumed (record-test-results D1); `None` until a verifier
    /// records them.
    pub test_results: Option<TestResultsDto>,
    /// The Lean intent-proof verification result (validate-intent-with-lean-
    /// proofs): what was claimed, which artifacts/suites were bound, or why
    /// verification failed. `None` until a verifier runs.
    #[serde(default)]
    pub intent_proof: Option<IntentProofDto>,
    /// The planned verification capability attached at Definition of Ready.
    #[serde(default)]
    pub verification_plan: Option<VerificationPlanDto>,
    /// The canonical environment preflight attached at Definition of Ready.
    #[serde(default)]
    pub environment_preflight: Option<EnvironmentPreflightDto>,
    /// The human-recorded browser verification decision, when one exists.
    #[serde(default)]
    pub browser_verification: Option<BrowserVerificationDto>,
    /// The recorded post-Done project lifecycle outcome.
    #[serde(default)]
    pub lifecycle: Option<LifecycleDto>,
    /// Structured bestpractices audit records recorded on the ticket, in
    /// event order. Empty for tickets with no audit events; serde-defaulted
    /// so older fixtures without the field still decode.
    #[serde(default)]
    pub best_practices_audit: Vec<BestPracticesAuditInfo>,
    /// The project the ticket is stamped with (design D4 — the folder its
    /// OpenSpec change lives in), falling back to the active binding for
    /// legacy rows; empty when neither. Informational: its `openspec/` docs
    /// are served by the dashboard at `/api/files/openspec/{path}`.
    pub project: String,
    pub sessions: Vec<SessionInfo>,
    /// OpenCode base URL — where the dashboard's OpenCode proxy forwards.
    /// Informational: deep links are same-origin, at the SPA's
    /// `/server/{key}/session/{id}` route.
    pub opencode_base: String,
}

/// Changed files for one ticket, from its lifecycle baseline to its head
/// commit (Done) or working tree (active).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TicketChangesDto {
    #[serde(default)]
    pub baseline_sha: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub files: Vec<ChangedFileDto>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub error: Option<String>,
}

/// One changed file entry: path, optional rename source, status, line counts,
/// and binary/truncation markers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ChangedFileDto {
    pub path: String,
    #[serde(default)]
    pub old_path: Option<String>,
    pub status: String,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub truncated: bool,
}

/// Bounded unified diff for one changed file, rendered side by side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FileDiffDto {
    pub path: String,
    #[serde(default)]
    pub old_path: Option<String>,
    pub status: String,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub hunks: Vec<DiffHunkDto>,
}

/// One unified-diff hunk with line-numbered old/new lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiffHunkDto {
    pub header: String,
    #[serde(default)]
    pub old_start: u32,
    #[serde(default)]
    pub old_lines: u32,
    #[serde(default)]
    pub new_start: u32,
    #[serde(default)]
    pub new_lines: u32,
    #[serde(default)]
    pub lines: Vec<DiffLineDto>,
}

/// One diff line: `context`, `added`, or `deleted`, with optional old/new line
/// numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiffLineDto {
    pub kind: String,
    #[serde(default)]
    pub old_line: Option<u32>,
    #[serde(default)]
    pub new_line: Option<u32>,
    pub text: String,
}

/// One transcript entry of a linked session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TranscriptMessage {
    pub id: Option<String>,
    /// `user`, `assistant`, or the raw message kind for other entries.
    pub role: String,
    /// Plain-text rendering kept for compatibility and the mirrored fallback.
    pub text: String,
    /// RFC 3339 timestamp when known.
    pub at: Option<String>,
    /// Structured assistant content (text, reasoning, tool, subagent parts).
    /// Empty for user/system/other messages, which render from `text`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<TranscriptPart>,
    /// For assistant messages, the model and effort level the turn ran under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<TranscriptModel>,
    /// For `model-switched` messages, the model and effort switched from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_model: Option<TranscriptModel>,
}

/// Model identity and effort level shown in the transcript.
///
/// `provider` and `id` name the OpenCode model; `variant` is the OpenCode
/// model variant selecting the effort level (`low`, `high`, `default`, …).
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

    /// One-line model and effort description used for fallback text and titles.
    pub fn describe(&self) -> String {
        format!("{} (effort {})", self.model_ref(), self.effort())
    }
}

impl TranscriptPart {
    /// Whether this structured part carries something visible to render.
    pub fn is_renderable(&self) -> bool {
        match self {
            TranscriptPart::Text { text } => !text.trim().is_empty(),
            TranscriptPart::Reasoning { text } => !text.trim().is_empty(),
            TranscriptPart::Tool { .. } | TranscriptPart::Subagent { .. } => true,
        }
    }
}

impl TranscriptMessage {
    /// Whether this message has any renderable content. Blank rows (for
    /// example an unknown/generic message with no text and no parts, or an
    /// empty message kind) must not be shown; model-switch entries stay
    /// renderable through their model metadata even with empty text.
    pub fn is_renderable(&self) -> bool {
        if self.role == "model-switched" && self.model.is_some() {
            return true;
        }
        !self.text.trim().is_empty() || self.parts.iter().any(TranscriptPart::is_renderable)
    }
}

/// Total chronological order for transcript message timestamps: timed
/// messages sort oldest-first, untimed entries keep their relative order at
/// the end (used with a stable sort).
pub fn compare_transcript_timestamps(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.cmp(b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// One structured part of an assistant message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptPart {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        /// `streaming`, `running`, `completed`, `error`, or a shell status.
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// Exit status when the tool or shell recorded one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit: Option<String>,
        /// True when the stored output was truncated (or OpenCode truncated it).
        #[serde(default, skip_serializing_if = "is_false")]
        truncated: bool,
        /// Stable reference to the source invocation in OpenCode.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_ref: Option<String>,
    },
    Subagent {
        id: String,
        name: String,
        /// `streaming`, `running`, `completed`, or `error`.
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// The child session's transcript, embedded inline.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        transcript: Vec<TranscriptMessage>,
    },
}

/// The transcript of a session plus its live state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TranscriptData {
    pub session_id: String,
    pub messages: Vec<TranscriptMessage>,
    pub generating: bool,
    /// True while the shown transcript has live work: the session is
    /// generating, a tool is still running, or a subagent child session is
    /// active. The UI polls passively while this is true.
    #[serde(default)]
    pub live: bool,
    /// Set when the transcript could not be read (OpenCode unreachable).
    pub error: Option<String>,
}

/// Progress of an in-flight or resumable project creation, derived from the
/// pending marker and bootstrap markers on disk plus the creation lock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProjectCreationProgress {
    pub name: String,
    /// Stable step code: preparing | openspec_init | opencode_init | role_agents | codegraph_index | codegraph_setup | oh_my_opencode_slim | finalizing
    pub step: String,
    pub active: bool,
}

/// Instance settings shown in the dashboard (design D1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SettingsDto {
    /// Whether Unicorn automatically approves linked proposals.
    #[serde(default)]
    pub auto_approve_proposals: bool,
    /// The effective host-terminal state: explicit environment override if
    /// present, otherwise the inverse of the persisted UI opt-out.
    #[serde(default)]
    pub terminal_enabled: bool,
    /// Whether the host terminal is opted out in persisted UI settings.
    /// Serde-defaulted off for compatibility with older payloads.
    #[serde(default)]
    pub terminal_opt_out: bool,
    /// Explicit `UNICRON_TERMINAL` environment override captured at startup:
    /// `Some(true)`/`Some(false)` when set explicitly, `None` when unset or
    /// blank. When present it takes precedence over the persisted opt-out.
    #[serde(default)]
    pub terminal_env_override: Option<bool>,
}

/// The whole board payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BoardData {
    /// The active factory-project binding (design D7) — its path; `None`
    /// while unbound, when the board renders the create-project form.
    #[serde(default)]
    pub project: Option<String>,
    pub tickets: Vec<TicketSummary>,
    /// In-flight or resumable project completion progress; `None` when no
    /// creation is pending.
    #[serde(default)]
    pub project_creation: Option<ProjectCreationProgress>,
    /// Projects available under the configured projects root (design D6),
    /// sorted by name; the board's project strip lists them as switch
    /// controls. Empty when no root is configured; serde-defaulted for
    /// compatibility with older payloads.
    #[serde(default)]
    pub projects: Vec<ProjectData>,
    /// Whether the host terminal is effectively enabled: explicit environment
    /// override if present, otherwise the inverse of the persisted UI
    /// opt-out. The board only renders its terminal control when true.
    /// Serde-defaulted so older payloads stay compatible.
    #[serde(default)]
    pub terminal_enabled: bool,
    /// Whether the host terminal is opted out in persisted UI settings.
    #[serde(default)]
    pub terminal_opt_out: bool,
    /// Explicit `UNICRON_TERMINAL` environment override captured at startup.
    #[serde(default)]
    pub terminal_env_override: Option<bool>,
    /// Whether Unicorn automatically approves linked proposals (design D1);
    /// serde-defaulted off for compatibility with older payloads.
    #[serde(default)]
    pub auto_approve_proposals: bool,
}

/// A created factory project (design D5): the name is the top-level folder
/// name on the projects root, the path its absolute location — the create
/// response the UI refetches the board from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProjectData {
    pub name: String,
    pub path: String,
}

/// JetStream stream counters reported by the runtime metrics endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StreamMetrics {
    pub stream_name: String,
    pub messages: u64,
    pub bytes: u64,
    pub first_seq: u64,
    pub last_seq: u64,
}

/// One role consumer's queue counters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConsumerMetrics {
    pub role: String,
    pub delivered: u64,
    pub ack_pending: u64,
    pub pending: u64,
    pub waiting: u64,
}

/// Optional orchestrator queue state attached to the runtime metrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct QueueMetrics {
    pub stream_name: String,
    pub messages: u64,
    pub bytes: u64,
    pub first_seq: u64,
    pub last_seq: u64,
    pub consumers: Vec<ConsumerMetrics>,
}

/// Runtime observability snapshot served by `GET /api/metrics`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RuntimeMetricsDto {
    pub active_project: Option<String>,
    pub generated_at: String,
    pub tickets_total: usize,
    pub tickets_by_status: BTreeMap<String, usize>,
    pub oldest_nonterminal_age_seconds_by_status: BTreeMap<String, u64>,
    pub queue: Option<QueueMetrics>,
}

/// Events fanned out over `GET /api/events` (SSE) and fed by every source
/// (in-process mutations, the OpenCode relay, and later the NATS lane).
///
/// Consumers use them as refetch hints: the board refetches on any
/// ticket/session event, the transcript pane refetches on `transcript_updated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BoardEvent {
    TicketCreated {
        ticket_id: String,
        status: String,
    },
    TicketUpdated {
        ticket_id: String,
        status: String,
    },
    SessionActivity {
        ticket_id: String,
        session_id: String,
        generating: bool,
    },
    TranscriptUpdated {
        ticket_id: String,
        session_id: String,
    },
    /// Consumer fell behind or an ambiguous change happened; refetch all.
    Refresh,
}

/// A structured mutation failure, carried from the server functions to the
/// islands so the UI can render refusal reasons (the JSON API returns the
/// same shape with proper HTTP status codes). The payload is boxed so the
/// error stays small to move around.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MutationError(Box<MutationErrorInner>);

/// The error payload (see [`MutationError`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutationErrorInner {
    /// `ticket_not_found` | `gate_refused` | `illegal_transition` |
    /// `invalid_state` | `invalid_status` | `invalid_case` | `invalid_input`
    /// | `no_project` | `wrong_project` | `invalid_name` | `project_exists` |
    /// `project_not_found` | `no_projects_root` | `project_bootstrap` |
    /// `storage` | `gateway` | `internal`.
    pub code: String,
    pub message: String,
    /// Gate slug for `gate_refused` (`proposal`, `definition_of_ready`,
    /// `definition_of_done`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmet_criteria: Vec<String>,
    /// From/to statuses for `illegal_transition`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
}

impl MutationError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self(Box::new(MutationErrorInner {
            code: code.to_string(),
            message: message.into(),
            gate: None,
            unmet_criteria: Vec::new(),
            from: None,
            to: None,
            allowed: Vec::new(),
        }))
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }

    /// Attach the refusing gate's slug.
    pub fn with_gate(mut self, gate: impl Into<String>) -> Self {
        self.gate = Some(gate.into());
        self
    }

    /// Attach the unmet gate criteria.
    pub fn with_unmet_criteria(mut self, criteria: Vec<String>) -> Self {
        self.unmet_criteria = criteria;
        self
    }

    /// Attach the refused transition (from/to statuses and allowed targets).
    pub fn with_transition(
        mut self,
        from: impl Into<String>,
        to: impl Into<String>,
        allowed: Vec<String>,
    ) -> Self {
        self.from = Some(from.into());
        self.to = Some(to.into());
        self.allowed = allowed;
        self
    }
}

impl std::fmt::Display for MutationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::ops::Deref for MutationError {
    type Target = MutationErrorInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for MutationError {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl std::error::Error for MutationError {}

impl leptos::server_fn::error::FromServerFnError for MutationError {
    type Encoder = leptos::server_fn::codec::JsonEncoding;

    fn from_server_fn_error(value: leptos::server_fn::error::ServerFnErrorErr) -> Self {
        Self::internal(value.to_string())
    }
}

/// One stored PRD source document as shown in the discovery result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrdDiscoverySourceDto {
    pub id: String,
    pub filename: String,
    /// `markdown` | `pdf` | `word` | `powerpoint` | `excel` | `drawio` | `web` | `xml`
    pub format: String,
    pub sha256: String,
    pub stored_path: String,
    pub byte_len: u64,
}

/// One atomic requirement intent extracted from a PRD document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrdDiscoveryIntentDto {
    pub id: String,
    pub source_id: String,
    /// Source locator (`page`, `slide`, `sheet`, line, element path, node).
    pub locator: String,
    pub statement: String,
}

/// One atomic idea candidate drafted from document intents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrdDiscoveryIdeaDto {
    pub id: String,
    pub title: String,
    pub intent: String,
    /// Document intent ids this idea covers (an atomic partition).
    pub covers: Vec<String>,
    pub acceptance: Vec<String>,
    /// 1-based evaluated work-order rank for this candidate.
    #[serde(default)]
    pub work_order: u32,
    /// Evaluated dependency stage (`foundation`, `core`, `experience`,
    /// `delivery`, `verification`, `documentation`).
    #[serde(default)]
    pub work_stage: String,
    /// Deterministic rationale for the evaluated stage/rank.
    #[serde(default)]
    pub work_rationale: String,
    /// Deterministic promotion group this candidate belongs to, when grouped.
    #[serde(default)]
    pub group_id: Option<String>,
}

/// One deterministic promotion group derived from related atomic idea
/// candidates. Grouping never changes the atomic idea partition or proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrdDiscoveryGroupDto {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub idea_ids: Vec<String>,
    #[serde(default)]
    pub covers: Vec<String>,
    #[serde(default)]
    pub intents: Vec<String>,
    #[serde(default)]
    pub acceptance: Vec<String>,
    #[serde(default)]
    pub work_order: u32,
    #[serde(default)]
    pub work_stage: String,
    #[serde(default)]
    pub work_rationale: String,
}

/// One source digest binding declared in the verified proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrdDiscoverySourceBindingDto {
    pub id: String,
    pub filename: String,
    pub format: String,
    pub sha256: String,
}

/// The deterministic Lean (or test-harness structural) proof result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrdDiscoveryProofDto {
    pub verified: bool,
    pub discovery_id: String,
    #[serde(default)]
    pub theorems: Vec<String>,
    #[serde(default)]
    pub sources: Vec<PrdDiscoverySourceBindingDto>,
    #[serde(default)]
    pub document_intents: usize,
    #[serde(default)]
    pub ideas: usize,
    pub error: Option<String>,
    pub lean_version: Option<String>,
    pub output: Option<String>,
}

/// One idea ticket promoted after the proof verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrdDiscoveryTicketDto {
    pub id: String,
    pub title: String,
    /// Legacy anchor idea id (the first idea of the promoted group).
    pub idea_id: String,
    /// All idea candidates carried by this promoted ticket; legacy payloads
    /// default to the single anchor idea.
    #[serde(default)]
    pub idea_ids: Vec<String>,
    /// Deterministic promotion group id when promoted as a group.
    #[serde(default)]
    pub group_id: Option<String>,
}

/// Request body selecting idea candidates to promote after a verified PRD
/// discovery preview. `idea_ids` is trimmed/deduplicated by the server; a
/// missing field selects nothing and is rejected as invalid input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrdDiscoveryPromoteRequest {
    #[serde(default)]
    pub idea_ids: Vec<String>,
}

/// A stored PRD discovery result: sources, extracted intents, atomic idea
/// candidates, proof result, and the promoted idea tickets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PrdDiscoveryRecordDto {
    pub discovery_id: String,
    #[serde(default)]
    pub sources: Vec<PrdDiscoverySourceDto>,
    #[serde(default)]
    pub guideline_documents: Vec<String>,
    #[serde(default)]
    pub document_intents: Vec<PrdDiscoveryIntentDto>,
    #[serde(default)]
    pub ideas: Vec<PrdDiscoveryIdeaDto>,
    #[serde(default)]
    pub groups: Vec<PrdDiscoveryGroupDto>,
    #[serde(default)]
    pub proof: Option<PrdDiscoveryProofDto>,
    #[serde(default)]
    pub created_tickets: Vec<PrdDiscoveryTicketDto>,
}
