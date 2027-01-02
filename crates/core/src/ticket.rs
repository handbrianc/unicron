//! The ticket aggregate (design D8): pipeline state, gate inputs, blocked
//! state, failure counters, and the per-ticket audit trail of domain events.

use chrono::{DateTime, Utc};

use crate::time::now;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::audit::BestPracticesAudit;
use crate::escalation::EscalationCase;
use crate::event::{ActionOutcome, Actor, DomainEvent, EventKind};
use crate::gate::{GateKind, GateResult};
use crate::intent_proof::IntentProofResult;
use crate::ports::StorageError;
use crate::status::Status;

/// Whether a path is safe to cite as repository-relative evidence or a
/// planned test location: non-empty, relative, without backslashes, URL-like
/// schemes, parent traversal, home-relative prefixes, or a top-level `tmp/`
/// directory (ephemeral paths such as `/tmp` never satisfy evidence rules).
pub fn is_repo_relative_path(raw: &str) -> bool {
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

/// Ticket identifiers are UUIDv7 (sortable, serde- and sqlx-friendly).
pub type TicketId = Uuid;

/// Link to the ticket's OpenSpec change: the proposal in INVEST format plus
/// supplemental documentation (ticket-management spec).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenSpecLink {
    pub change_id: String,
    /// The INVEST-format proposal text.
    pub proposal: Option<String>,
    pub supplemental_docs: Vec<String>,
}

/// The creator's guided intake (design D1): what the ticket is for plus
/// one-per-line constraint and acceptance lists, carried with the ticket so
/// the planner is prompted with the creator's details and context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intake {
    /// The free-text goal; `None` when the creator left it blank.
    pub goal: Option<String>,
    pub constraints: Vec<String>,
    pub acceptance: Vec<String>,
    /// A bounded prompt-sized excerpt from the originating PRD/source
    /// document, populated during verified discovery promotion. Optional and
    /// serde-defaulted so existing intake payloads decode unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_excerpt: Option<String>,
}

impl Intake {
    /// Build an intake from the create form's parts, normalizing: entries
    /// are trimmed and empties dropped (one entry per line, mirroring how
    /// the planner consumes the lists), and input with no goal and no
    /// entries yields `None` — all-empty intake stores as no intake, not as
    /// an empty object.
    pub fn from_parts(
        goal: Option<String>,
        constraints: Vec<String>,
        acceptance: Vec<String>,
    ) -> Option<Self> {
        let goal = goal
            .map(|goal| goal.trim().to_string())
            .filter(|goal| !goal.is_empty());
        let constraints = Self::normalize_lines(constraints);
        let acceptance = Self::normalize_lines(acceptance);
        if goal.is_none() && constraints.is_empty() && acceptance.is_empty() {
            return None;
        }
        Some(Self {
            goal,
            constraints,
            acceptance,
            source_excerpt: None,
        })
    }

    /// Attach a bounded source excerpt (trimmed; empty becomes `None`). Used
    /// by PRD promotion so the planner receives the exact requirement context
    /// without re-reading the whole manifest or source document.
    pub fn with_source_excerpt(mut self, excerpt: Option<String>) -> Self {
        self.source_excerpt = excerpt
            .map(|excerpt| excerpt.trim().to_string())
            .filter(|excerpt| !excerpt.is_empty());
        self
    }

    fn normalize_lines(lines: Vec<String>) -> Vec<String> {
        lines
            .into_iter()
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty())
            .collect()
    }
}

/// The approval identity recorded by automatic proposal approval (design D2).
pub const AUTO_APPROVAL_IDENTITY: &str = "unicron auto-approval";

/// A human approval of the ticket's proposal (DoR criterion 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HumanApproval {
    pub approved_by: String,
    pub approved_at: DateTime<Utc>,
}

/// A recorded review verdict that the proposal is broken down atomically:
/// exactly one independently deliverable outcome per ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtomicityVerdict {
    pub atomic: bool,
    pub rationale: String,
    pub decided_by: Actor,
    pub decided_at: DateTime<Utc>,
}

/// The explicit execution status of a recorded suite. Legacy payloads without
/// a status read as `Unspecified`, which never satisfies the DoD gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SuiteStatus {
    /// The suite actually ran; `passed` carries its outcome.
    Executed,
    /// The suite genuinely does not apply; requires a justification and a
    /// recorded residual-risk statement.
    Inapplicable,
    /// The suite was applicable but could not be run (honest failure state).
    NotRun,
    /// Verification was manual and cannot satisfy automated DoD.
    Manual,
    /// Legacy or omitted status; never satisfies a required suite.
    #[default]
    Unspecified,
}

impl SuiteStatus {
    pub fn is_executed(self) -> bool {
        matches!(self, SuiteStatus::Executed)
    }

    pub fn is_inapplicable(self) -> bool {
        matches!(self, SuiteStatus::Inapplicable)
    }
}

/// The outcome of one test suite, recorded as a DoD gate input. The explicit
/// status, repository-relative evidence, output reference, and optional
/// residual risk make the recorded result honest: an executed pass needs real
/// evidence, while not-run/manual/unspecified states cannot complete a ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuiteResult {
    pub passed: bool,
    pub summary: String,
    /// Link to the run output, repository-relative (e.g. a saved evidence log
    /// under the change directory).
    pub output_ref: Option<String>,
    #[serde(default)]
    pub status: SuiteStatus,
    /// Repository-relative evidence paths: the repeatable test files and/or
    /// saved logs that back the recorded result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residual_risk: Option<String>,
    /// Browser engine declared for an executed browser E2E result (for
    /// example `chromium` or `firefox`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_engine: Option<String>,
    /// Repository-relative browser-runner evidence for an executed browser E2E
    /// result (runner config log or trace artifact).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_runner_evidence: Option<String>,
}

impl SuiteResult {
    /// True only for a suite that actually ran and passed.
    pub fn is_executed_pass(&self) -> bool {
        self.status.is_executed() && self.passed
    }

    /// Whether the recorded suite satisfies the complete required-suite rule
    /// used by both the Definition of Done gate and intent-proof evidence.
    pub fn satisfies_required(
        &self,
        suite_kind: &str,
        top_level_residual_risk: Option<&str>,
    ) -> bool {
        match self.status {
            SuiteStatus::Executed => {
                self.passed
                    && !self.summary.trim().is_empty()
                    && !self.evidence.is_empty()
                    && self.evidence.iter().all(|path| is_repo_relative_path(path))
                    && self
                        .output_ref
                        .as_deref()
                        .is_some_and(is_repo_relative_path)
                    && (!matches!(suite_kind, "e2e" | "browser E2E")
                        || (self
                            .browser_engine
                            .as_deref()
                            .is_some_and(|engine| !engine.trim().is_empty())
                            && self
                                .browser_runner_evidence
                                .as_deref()
                                .is_some_and(is_repo_relative_path)))
            }
            SuiteStatus::Inapplicable => {
                !matches!(suite_kind, "e2e" | "browser E2E")
                    && !self.summary.trim().is_empty()
                    && top_level_residual_risk.is_some_and(|risk| !risk.trim().is_empty())
                    && self.evidence.iter().all(|path| is_repo_relative_path(path))
                    && self.output_ref.as_deref().is_none_or(is_repo_relative_path)
            }
            SuiteStatus::NotRun | SuiteStatus::Manual | SuiteStatus::Unspecified => false,
        }
    }

    /// Detailed validation for the gate, sharing the exact pass predicate used
    /// by intent-proof evidence generation.
    pub fn required_suite_unmet(
        &self,
        suite_kind: &str,
        top_level_residual_risk: Option<&str>,
    ) -> Vec<String> {
        if self.satisfies_required(suite_kind, top_level_residual_risk) {
            return Vec::new();
        }
        let mut unmet = Vec::new();
        match self.status {
            SuiteStatus::Executed => {
                if !self.passed {
                    unmet.push(format!("{suite_kind} tests pass"));
                } else {
                    if self.summary.trim().is_empty() {
                        unmet.push(format!(
                            "{suite_kind} test results record what ran in the summary"
                        ));
                    }
                    if self.evidence.is_empty()
                        || self
                            .evidence
                            .iter()
                            .any(|path| !is_repo_relative_path(path))
                    {
                        unmet.push(format!(
                            "{suite_kind} test results record repository-relative evidence paths (test files and saved logs)"
                        ));
                    }
                    if self
                        .output_ref
                        .as_deref()
                        .is_none_or(|output| !is_repo_relative_path(output))
                    {
                        unmet.push(format!(
                            "{suite_kind} test results record a repository-relative output_ref"
                        ));
                    }
                    if matches!(suite_kind, "e2e" | "browser E2E") {
                        if self
                            .browser_engine
                            .as_deref()
                            .is_none_or(|engine| engine.trim().is_empty())
                        {
                            unmet.push(
                                "browser E2E test results declare their browser engine".to_string(),
                            );
                        }
                        if self
                            .browser_runner_evidence
                            .as_deref()
                            .is_none_or(|path| !is_repo_relative_path(path))
                        {
                            unmet.push(
                                "browser E2E test results record repository-relative browser-runner evidence"
                                    .to_string(),
                            );
                        }
                    }
                }
            }
            SuiteStatus::Inapplicable => {
                if matches!(suite_kind, "e2e" | "browser E2E") {
                    unmet.push(
                        "browser E2E tests run for browser-facing tickets (an inapplicable browser \
                         E2E suite cannot satisfy the definition of done)"
                            .to_string(),
                    );
                } else {
                    if self.summary.trim().is_empty() {
                        unmet.push(format!(
                            "{suite_kind} test results justify why the suite is inapplicable"
                        ));
                    }
                    if top_level_residual_risk.is_none_or(|risk| risk.trim().is_empty()) {
                        unmet.push(
                            "test results record residual risk for suites marked inapplicable"
                                .to_string(),
                        );
                    }
                    if self
                        .evidence
                        .iter()
                        .any(|path| !is_repo_relative_path(path))
                    {
                        unmet.push(format!(
                            "{suite_kind} test evidence paths stay inside the repository"
                        ));
                    }
                    if self
                        .output_ref
                        .as_deref()
                        .is_some_and(|output| !is_repo_relative_path(output))
                    {
                        unmet.push(format!(
                            "{suite_kind} test output_ref stays inside the repository"
                        ));
                    }
                }
            }
            SuiteStatus::NotRun => unmet.push(format!(
                "{suite_kind} tests run (a not_run suite cannot satisfy the definition of done)"
            )),
            SuiteStatus::Manual => unmet.push(format!(
                "{suite_kind} tests run with automated evidence (a manual suite cannot satisfy the definition of done)"
            )),
            SuiteStatus::Unspecified => unmet.push(format!(
                "{suite_kind} test results declare their execution status (executed, inapplicable, not_run, or manual)"
            )),
        }
        unmet
    }
}

/// Recorded test results for the ticket (DoD gate inputs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResults {
    pub unit: Option<SuiteResult>,
    pub integration: Option<SuiteResult>,
    /// Browser E2E suite result (required only when the ticket is
    /// browser-facing).
    pub e2e: Option<SuiteResult>,
    /// Host-side E2E harness result (Node/fake-DOM and other host harnesses),
    /// distinct from browser E2E.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_e2e: Option<SuiteResult>,
    /// What remains unverified after the recorded results (required when any
    /// required suite is recorded as inapplicable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residual_risk: Option<String>,
}

/// A planned verification capability for one suite, recorded at the
/// Definition of Ready gate. `runnable` and `evidence` are the confirmation
/// that the command was checked against the actual execution environment;
/// `test_paths` name where repeatable tests live in the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedSuite {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub runnable: bool,
    #[serde(
        default,
        alias = "capabilityEvidence",
        alias = "capability_evidence",
        alias = "capability-evidence",
        deserialize_with = "deserialize_string_or_list"
    )]
    pub evidence: String,
    #[serde(
        default,
        alias = "testPaths",
        alias = "test-paths",
        deserialize_with = "deserialize_paths"
    )]
    pub test_paths: Vec<String>,
}

/// A verification-plan field that agents may write as either a plain string
/// or a list of strings (for example `capabilityEvidence` entries): join list
/// items into the canonical string summary.
#[derive(Deserialize)]
#[serde(untagged)]
enum StringOrList {
    String(String),
    List(Vec<String>),
}

fn deserialize_string_or_list<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<StringOrList>::deserialize(deserializer)?;
    Ok(match value {
        None => String::new(),
        Some(StringOrList::String(text)) => text,
        Some(StringOrList::List(items)) => items
            .into_iter()
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("; "),
    })
}

/// Planned test paths accept one path string or a list of strings.
fn deserialize_paths<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<StringOrList>::deserialize(deserializer)?;
    Ok(match value {
        None => Vec::new(),
        Some(StringOrList::String(path)) if path.trim().is_empty() => Vec::new(),
        Some(StringOrList::String(path)) => vec![path],
        Some(StringOrList::List(items)) => items
            .into_iter()
            .filter(|path| !path.trim().is_empty())
            .collect(),
    })
}

/// The plan's environment summary: canonical plans write a string; a richer
/// agent-written object is rendered as a compact non-empty summary.
fn deserialize_environment<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(text) => text,
        other => environment_summary(&other),
    })
}

fn environment_summary(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Null => String::new(),
        other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
    }
}

/// The verification plan gate input (Definition of Ready): exact commands,
/// planned repository test paths, runnability evidence, and the execution
/// environment summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VerificationPlan {
    /// Explicit declaration of whether the change has browser-delivered
    /// behavior requiring browser E2E or human browser verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_facing: Option<bool>,
    pub unit: Option<PlannedSuite>,
    pub integration: Option<PlannedSuite>,
    /// Optional distinct host-side E2E harness plan (Node/fake-DOM etc.),
    /// never a substitute for browser E2E.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_e2e: Option<PlannedSuite>,
    #[serde(
        default,
        alias = "browser_e2e",
        alias = "browserE2e",
        alias = "browser-e2e"
    )]
    pub e2e: Option<PlannedSuite>,
    #[serde(default, deserialize_with = "deserialize_environment")]
    pub environment: String,
}

/// A human-recorded browser-verification decision for a browser-facing ticket:
/// manual smoke sign-off or an explicit waiver. Agents may never write this
/// field; only the server's human ticket action records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserVerificationStatus {
    ManualSmokePassed,
    Waived,
}

impl BrowserVerificationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            BrowserVerificationStatus::ManualSmokePassed => "manual_smoke_passed",
            BrowserVerificationStatus::Waived => "waived",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserVerification {
    pub status: BrowserVerificationStatus,
    pub actor: String,
    pub recorded_at: DateTime<Utc>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiver_reason: Option<String>,
}

impl BrowserVerification {
    /// Structural validity used by the Definition of Done and API.
    pub fn is_valid(&self) -> bool {
        if self.actor.trim().is_empty() || self.summary.trim().is_empty() {
            return false;
        }
        match self.status {
            BrowserVerificationStatus::ManualSmokePassed => {
                self.evidence_path
                    .as_deref()
                    .is_some_and(is_repo_relative_path)
                    && self
                        .waiver_reason
                        .as_deref()
                        .is_none_or(|reason| reason.trim().is_empty())
            }
            BrowserVerificationStatus::Waived => {
                self.waiver_reason
                    .as_deref()
                    .is_some_and(|reason| !reason.trim().is_empty())
                    && self
                        .evidence_path
                        .as_deref()
                        .is_none_or(|path| path.trim().is_empty())
            }
        }
    }
}

/// The recorded post-Done project lifecycle outcome (DoD gate input): archive
/// and spec sync, project guidance refresh, stray artifact cleanup, and git
/// commit state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleReport {
    pub change_id: String,
    pub completed: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_path: Option<String>,
    #[serde(default)]
    pub specs_synced: Vec<String>,
    #[serde(default)]
    pub committed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    /// Repository baseline commit sha for this ticket's changes: the parent of
    /// the earliest `unicron: checkpoint/complete <change-id>` commit, or HEAD
    /// before the final lifecycle commit when no matching commit exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default)]
    pub cleaned: Vec<String>,
    #[serde(default)]
    pub guidance_updated: bool,
    #[serde(default)]
    pub codegraph_updated: bool,
    /// Change ids whose Lean intent proofs verified during this lifecycle run.
    #[serde(default)]
    pub proofs_verified: Vec<String>,
    /// Advisory proof failures for unrelated active or archived changes; they
    /// are recorded without failing the ticket's lifecycle.
    #[serde(default)]
    pub proof_failures: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub at: DateTime<Utc>,
}

impl LifecycleReport {
    /// A completed lifecycle report shell with the change id and timestamp.
    pub fn completed(change_id: impl Into<String>) -> Self {
        Self {
            change_id: change_id.into(),
            completed: true,
            archived: false,
            archive_path: None,
            specs_synced: Vec::new(),
            committed: false,
            commit_sha: None,
            base_commit_sha: None,
            branch: None,
            cleaned: Vec::new(),
            guidance_updated: false,
            codegraph_updated: false,
            proofs_verified: Vec::new(),
            proof_failures: Vec::new(),
            error: None,
            at: now(),
        }
    }

    /// A failed lifecycle report carrying the failure reason.
    pub fn failed(change_id: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            change_id: change_id.into(),
            completed: false,
            archived: false,
            archive_path: None,
            specs_synced: Vec::new(),
            committed: false,
            commit_sha: None,
            base_commit_sha: None,
            branch: None,
            cleaned: Vec::new(),
            guidance_updated: false,
            codegraph_updated: false,
            proofs_verified: Vec::new(),
            proof_failures: Vec::new(),
            error: Some(error.into()),
            at: now(),
        }
    }
}

/// Why and how a ticket is blocked: the escalation case, the reason, the
/// evidence (links, session ids), and the status to resume into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockInfo {
    pub case: EscalationCase,
    pub reason: String,
    pub evidence: Vec<String>,
    pub prior_status: Status,
    pub blocked_at: DateTime<Utc>,
    /// Typed host tool installation request when `case` is
    /// `HostToolInstallation`; serde-defaulted for older stored blocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_tool: Option<crate::escalation::HostToolInstallRequest>,
    /// Summarized list of identified missing host executables and their install
    /// plans or manual guidance; serde-defaulted for older stored blocks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_tools: Vec<crate::escalation::HostToolInstallItem>,
}

/// One recorded step failure: what failed and links to the failing sessions
/// (attached to the ticket by the repeatedly-failing-loop escalation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureRecord {
    pub summary: String,
    pub evidence: Vec<String>,
    pub at: DateTime<Utc>,
}

/// The ticket aggregate. Every mutation that matters emits a
/// [`DomainEvent`] into `events`, so the persisted events are the audit trail
/// (design D8 `ticket_events`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub id: TicketId,
    pub title: String,
    pub status: Status,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub openspec: Option<OpenSpecLink>,
    pub approval: Option<HumanApproval>,
    pub atomicity: Option<AtomicityVerdict>,
    pub current_state_doc: Option<String>,
    /// The absolute path of the factory project the ticket was created under
    /// (design D4): every per-ticket filesystem and session address follows
    /// the stamp, so a ticket keeps working against its own folder after the
    /// instance switches projects. `None` = legacy/unstamped — rows written
    /// before the stamp fall back to the boot-time binding. Constructors
    /// leave it unset; the server stamps it from the then-active binding at
    /// creation.
    #[serde(default)]
    pub project: Option<String>,
    /// Persisted work-order sequence within the project (lower runs first).
    /// PRD-promoted tickets receive sequential ranks in evaluated work order;
    /// legacy rows without a rank sort before ranked rows by creation time.
    #[serde(default)]
    pub work_order: Option<u64>,
    /// The creator's guided intake (design D1); `None` when the creator
    /// supplied nothing (all-empty intake stores as no intake).
    pub intake: Option<Intake>,
    /// Whether the ticket changes dashboard-facing behavior (requires browser
    /// E2E for the Definition of Done).
    pub dashboard_facing: bool,
    pub test_results: Option<TestResults>,
    /// The deterministic Lean intent-proof verification result for the
    /// linked OpenSpec change (Definition of Done gate input). Legacy
    /// payloads without the key read as no proof.
    #[serde(default)]
    pub intent_proof: Option<IntentProofResult>,
    /// The planned verification capability derived from the linked change's
    /// `verification-plan.json` (Definition of Ready gate input). Legacy
    /// payloads without the key read as no plan.
    #[serde(default)]
    pub verification_plan: Option<VerificationPlan>,
    /// The canonical environment preflight attached from the linked change's
    /// `environment-preflight.json` (Definition of Ready gate input).
    #[serde(default)]
    pub environment_preflight: Option<crate::preflight::EnvironmentPreflight>,
    /// Parse/validation error recorded when the linked change's
    /// `environment-preflight.json` is present but invalid; omitted from
    /// serialization when absent so legacy payloads stay unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_preflight_error: Option<String>,
    /// Human-recorded browser verification decision (Definition of Done gate
    /// input for browser-facing tickets).
    #[serde(default)]
    pub browser_verification: Option<BrowserVerification>,
    /// The post-Done project lifecycle outcome (Definition of Done gate
    /// input). Legacy payloads without the key read as no report.
    #[serde(default)]
    pub lifecycle: Option<LifecycleReport>,
    pub blocked: Option<BlockInfo>,
    /// Consecutive step failures; reset by a human resume.
    pub consecutive_failures: u32,
    pub failure_history: Vec<FailureRecord>,
    pub gate_results: Vec<GateResult>,
    pub events: Vec<DomainEvent>,
    next_sequence: u64,
    /// The aggregate's optimistic-concurrency version (design D2): the
    /// writer's view of the row. 0 until the first save; the repository
    /// bumps it to the stored version on every successful save and refuses
    /// the save with a conflict when another writer saved since.
    pub version: u64,
}

impl Ticket {
    /// Deterministic project execution-order key: lower-runs-first work order
    /// (legacy rows with no rank sort first, by creation time and id).
    pub fn execution_order_key(&self) -> (u64, i64, TicketId) {
        (
            self.work_order.unwrap_or(0),
            self.created_at.timestamp_nanos_opt().unwrap_or(0),
            self.id,
        )
    }

    /// Create a ticket from a raw idea: it enters the idea column and cannot
    /// advance until a proposal exists.
    pub fn new(title: impl Into<String>) -> Self {
        let created = now();
        let mut ticket = Self {
            id: Uuid::now_v7(),
            title: title.into(),
            status: Status::Idea,
            created_at: created,
            updated_at: created,
            openspec: None,
            approval: None,
            atomicity: None,
            current_state_doc: None,
            project: None,
            work_order: None,
            intake: None,
            dashboard_facing: false,
            test_results: None,
            intent_proof: None,
            verification_plan: None,
            environment_preflight: None,
            environment_preflight_error: None,
            browser_verification: None,
            lifecycle: None,
            blocked: None,
            consecutive_failures: 0,
            failure_history: Vec::new(),
            gate_results: Vec::new(),
            events: Vec::new(),
            next_sequence: 0,
            version: 0,
        };
        ticket.emit(
            Actor::system(),
            EventKind::TicketCreated {
                title: ticket.title.clone(),
            },
        );
        ticket
    }

    /// Create a ticket for an existing OpenSpec change: the proposal links
    /// automatically and the ticket starts in `proposed`.
    pub fn for_openspec_change(
        title: impl Into<String>,
        change_id: impl Into<String>,
        proposal: impl Into<String>,
    ) -> Self {
        let mut ticket = Self::new(title);
        ticket.openspec = Some(OpenSpecLink {
            change_id: change_id.into(),
            proposal: Some(proposal.into()),
            supplemental_docs: Vec::new(),
        });
        let from = ticket.status;
        ticket.status = Status::Proposed;
        ticket.emit(
            Actor::system(),
            EventKind::StatusChanged {
                from,
                to: ticket.status,
            },
        );
        ticket
    }

    /// Link an OpenSpec change to an idea ticket (creating the proposal).
    pub fn attach_openspec(
        &mut self,
        change_id: impl Into<String>,
        proposal: impl Into<String>,
        supplemental_docs: Vec<String>,
    ) {
        self.openspec = Some(OpenSpecLink {
            change_id: change_id.into(),
            proposal: Some(proposal.into()),
            supplemental_docs,
        });
        self.updated_at = now();
    }

    /// Record a human approval of the proposal (DoR criterion 1).
    pub fn approve_proposal(&mut self, approved_by: impl Into<String>) {
        let approved_by = approved_by.into();
        self.approval = Some(HumanApproval {
            approved_by: approved_by.clone(),
            approved_at: now(),
        });
        self.emit(
            Actor::human(approved_by.clone()),
            EventKind::ProposalApproved { approved_by },
        );
    }

    /// Record an automatic approval of the proposal when the instance setting
    /// is enabled (design D2): the approval identity names automatic approval
    /// and the audit event carries the system actor, never a human one.
    pub fn approve_proposal_automatically(&mut self) {
        let approved_by = AUTO_APPROVAL_IDENTITY.to_string();
        self.approval = Some(HumanApproval {
            approved_by: approved_by.clone(),
            approved_at: now(),
        });
        self.emit(Actor::system(), EventKind::ProposalApproved { approved_by });
    }

    /// Record the atomicity review verdict (DoR criterion 2).
    pub fn record_atomicity(
        &mut self,
        atomic: bool,
        rationale: impl Into<String>,
        decided_by: Actor,
    ) {
        self.atomicity = Some(AtomicityVerdict {
            atomic,
            rationale: rationale.into(),
            decided_by: decided_by.clone(),
            decided_at: now(),
        });
        self.updated_at = now();
    }

    /// Write the current-state documentation (DoR criterion 3).
    pub fn write_current_state_doc(&mut self, content: impl Into<String>) {
        self.current_state_doc = Some(content.into());
        self.updated_at = now();
    }

    /// Attach test results (DoD gate inputs).
    pub fn attach_test_results(&mut self, results: TestResults) {
        self.test_results = Some(results);
        self.updated_at = now();
    }

    /// Attach a Lean intent-proof verification result (DoD gate input).
    pub fn attach_intent_proof(&mut self, result: IntentProofResult) {
        self.intent_proof = Some(result);
        self.updated_at = now();
    }

    /// Attach the planned verification capability (DoR gate input).
    pub fn attach_verification_plan(&mut self, plan: VerificationPlan) {
        self.verification_plan = Some(plan);
        self.updated_at = now();
    }

    /// Attach the canonical environment preflight (DoR gate input).
    pub fn attach_environment_preflight(
        &mut self,
        preflight: crate::preflight::EnvironmentPreflight,
    ) {
        self.environment_preflight = Some(preflight);
        self.environment_preflight_error = None;
        self.updated_at = now();
    }

    /// Clear the attached environment preflight and record why the linked
    /// artifact could not be parsed/validated, preserving `updated_at` when
    /// neither the preflight nor the error changed.
    pub fn clear_environment_preflight(&mut self, error: Option<String>) {
        let changed =
            self.environment_preflight.is_some() || self.environment_preflight_error != error;
        self.environment_preflight = None;
        self.environment_preflight_error = error;
        if changed {
            self.updated_at = now();
        }
    }

    /// Record a human browser-verification decision and emit an audit event.
    pub fn record_browser_verification(
        &mut self,
        actor_name: impl Into<String>,
        verification: BrowserVerification,
    ) -> DomainEvent {
        let actor_name = actor_name.into();
        let action = format!("browser verification {}", verification.status.as_str());
        let event =
            self.record_agent_action(Actor::human(actor_name), action, ActionOutcome::Succeeded);
        self.browser_verification = Some(verification);
        self.updated_at = now();
        event
    }

    /// Whether this ticket is browser-facing according to its attached plan.
    pub fn is_browser_facing(&self) -> bool {
        self.verification_plan
            .as_ref()
            .and_then(|plan| plan.browser_facing)
            .unwrap_or(self.dashboard_facing)
    }

    /// Record the post-Done project lifecycle outcome (DoD gate input).
    pub fn record_lifecycle(&mut self, report: LifecycleReport) {
        self.lifecycle = Some(report);
        self.updated_at = now();
    }

    /// Record an automated (or human) action for the audit trail: which role
    /// acted, when, and with what outcome.
    pub fn record_agent_action(
        &mut self,
        actor: Actor,
        action: impl Into<String>,
        outcome: ActionOutcome,
    ) -> DomainEvent {
        self.emit(
            actor,
            EventKind::AgentAction {
                action: action.into(),
                outcome,
            },
        )
    }

    /// Record the structured bestpractices audit record for a role step
    /// (audit-factory-runs design D4): emitted on the existing ticket audit
    /// event trail without a SQL schema migration.
    pub fn record_best_practices_audit(
        &mut self,
        actor: Actor,
        audit: BestPracticesAudit,
    ) -> DomainEvent {
        self.emit(actor, EventKind::BestPracticesAudit { audit })
    }

    /// Emit and record a domain event, assigning the next per-ticket
    /// sequence number.
    pub fn emit(&mut self, actor: Actor, kind: EventKind) -> DomainEvent {
        self.next_sequence += 1;
        let event = DomainEvent {
            sequence: self.next_sequence,
            ticket_id: self.id,
            at: now(),
            actor,
            kind,
        };
        self.events.push(event.clone());
        self.updated_at = event.at;
        event
    }

    /// Append events that were produced against a stale snapshot — the
    /// runner's conflict re-apply (design D2): they are renumbered at this
    /// aggregate's next sequence so the audit trail stays gap-free, and
    /// recorded verbatim otherwise. No aggregate field is touched: the
    /// caller decides which decisions still apply to the moved state.
    pub fn append_replayed(&mut self, events: Vec<DomainEvent>) {
        for mut event in events {
            self.next_sequence += 1;
            event.sequence = self.next_sequence;
            event.ticket_id = self.id;
            self.events.push(event);
        }
    }

    /// Rebuild a ticket from persisted parts (crate-internal: the sqlx
    /// repository reassembles the aggregate after loading it). `events`
    /// must be in per-ticket sequence order; `next_sequence` resumes after
    /// the last one so future emits keep the audit trail gap-free.
    #[cfg(feature = "postgres")]
    #[allow(clippy::too_many_arguments)] // mirrors the aggregate's fields
    pub(crate) fn reassemble(
        id: TicketId,
        title: String,
        status: Status,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        openspec: Option<OpenSpecLink>,
        approval: Option<HumanApproval>,
        atomicity: Option<AtomicityVerdict>,
        current_state_doc: Option<String>,
        project: Option<String>,
        work_order: Option<u64>,
        intake: Option<Intake>,
        dashboard_facing: bool,
        test_results: Option<TestResults>,
        intent_proof: Option<IntentProofResult>,
        verification_plan: Option<VerificationPlan>,
        environment_preflight: Option<crate::preflight::EnvironmentPreflight>,
        environment_preflight_error: Option<String>,
        browser_verification: Option<BrowserVerification>,
        lifecycle: Option<LifecycleReport>,
        blocked: Option<BlockInfo>,
        consecutive_failures: u32,
        version: u64,
        failure_history: Vec<FailureRecord>,
        gate_results: Vec<GateResult>,
        events: Vec<DomainEvent>,
    ) -> Self {
        debug_assert!(
            events
                .iter()
                .enumerate()
                .all(|(index, event)| event.sequence == index as u64 + 1),
            "reassembled events must be gap-free and 1-based (design D4)"
        );
        let next_sequence = events.last().map(|event| event.sequence).unwrap_or(0);
        Self {
            id,
            title,
            status,
            created_at,
            updated_at,
            openspec,
            approval,
            atomicity,
            current_state_doc,
            project,
            work_order,
            intake,
            dashboard_facing,
            test_results,
            intent_proof,
            verification_plan,
            environment_preflight,
            environment_preflight_error,
            browser_verification,
            lifecycle,
            blocked,
            consecutive_failures,
            version,
            failure_history,
            gate_results,
            events,
            next_sequence,
        }
    }

    pub fn is_blocked(&self) -> bool {
        self.status == Status::Blocked
    }

    /// The audit-trail invariant the persistence ports enforce on save: the
    /// events are the gap-free, 1-based audit trail, in order (design D4).
    /// A list that breaks it would corrupt the trail silently — the append
    /// filter only keeps sequences above what the store already holds — so
    /// callers are refused instead.
    pub(crate) fn check_audit_trail(&self) -> Result<(), StorageError> {
        check_event_sequences(&self.events)
    }

    /// The agent invocations in order: role, timestamp, and outcome
    /// (agent-orchestration spec: "Agent work is auditable per ticket").
    pub fn agent_activity(&self) -> impl Iterator<Item = &DomainEvent> {
        self.events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::AgentAction { .. }))
    }

    /// The most recent recorded result for a gate, if any.
    pub fn latest_gate_result(&self, gate: GateKind) -> Option<&GateResult> {
        self.gate_results.iter().rev().find(|r| r.gate == gate)
    }
}

/// The audit-trail invariant (design D4): sequences are 1-based, gap-free,
/// and in order. Used by the persistence ports on save.
pub(crate) fn check_event_sequences(events: &[DomainEvent]) -> Result<(), StorageError> {
    for (index, event) in events.iter().enumerate() {
        let expected = index as u64 + 1;
        if event.sequence != expected {
            return Err(StorageError::Backend(format!(
                "event {} carries sequence {}, expected {expected}: the audit trail must be gap-free and 1-based",
                index + 1,
                event.sequence
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suite(status: SuiteStatus) -> SuiteResult {
        SuiteResult {
            passed: true,
            summary: "suite ran".to_string(),
            output_ref: Some("openspec/changes/demo/evidence/unit.log".to_string()),
            status,
            evidence: vec!["crates/core/tests/unit.rs".to_string()],
            residual_risk: None,
            browser_engine: None,
            browser_runner_evidence: None,
        }
    }

    #[test]
    fn suite_required_validation_requires_complete_evidence_and_context() {
        let executed = suite(SuiteStatus::Executed);
        assert!(executed.satisfies_required("unit", None));

        let mut missing_summary = executed.clone();
        missing_summary.summary.clear();
        assert!(!missing_summary.satisfies_required("unit", None));

        let mut missing_evidence = executed.clone();
        missing_evidence.evidence.clear();
        assert!(!missing_evidence.satisfies_required("unit", None));

        let mut missing_output = executed;
        missing_output.output_ref = None;
        assert!(!missing_output.satisfies_required("unit", None));

        let inapplicable = suite(SuiteStatus::Inapplicable);
        assert!(!inapplicable.satisfies_required("unit", None));
        assert!(inapplicable.satisfies_required("unit", Some("runtime surface remains untested")));
        assert!(!inapplicable.satisfies_required("e2e", Some("runtime surface remains untested")));

        let mut bad_inapplicable_evidence = inapplicable.clone();
        bad_inapplicable_evidence.evidence = vec!["/tmp/unit.log".to_string()];
        assert!(
            !bad_inapplicable_evidence
                .satisfies_required("unit", Some("runtime surface remains untested"))
        );

        let mut bad_inapplicable_output = inapplicable;
        bad_inapplicable_output.output_ref = Some("/tmp/unit.log".to_string());
        assert!(
            !bad_inapplicable_output
                .satisfies_required("integration", Some("runtime surface remains untested"))
        );
    }

    #[test]
    fn new_tickets_start_without_intake() {
        assert!(Ticket::new("raw idea").intake.is_none());
    }

    /// The project stamp survives serialization, and payloads written before
    /// the stamp (design D4, no `project` key) deserialize as legacy
    /// unstamped rows (`project = None`).
    #[test]
    fn ticket_project_round_trips_and_defaults_for_legacy_payloads() {
        let mut stamped = Ticket::new("stamped");
        stamped.project = Some("/projects/cookie-shop".to_string());
        let round_tripped: Ticket =
            serde_json::from_str(&serde_json::to_string(&stamped).unwrap()).unwrap();
        assert_eq!(round_tripped, stamped, "the stamp survives the round trip");

        let mut legacy = serde_json::to_value(Ticket::new("legacy")).unwrap();
        legacy
            .as_object_mut()
            .expect("a ticket serializes as an object")
            .remove("project");
        let unstamped: Ticket = serde_json::from_value(legacy).unwrap();
        assert_eq!(unstamped.project, None, "no key reads as unstamped");
    }

    #[test]
    fn best_practices_audit_events_round_trip_on_the_ticket() {
        let mut ticket = Ticket::new("audit trail");
        let audit = BestPracticesAudit::new(crate::event::ActorRole::Verifier);
        let event = ticket.record_best_practices_audit(
            Actor::agent(crate::event::ActorRole::Verifier, "v1"),
            audit.clone(),
        );
        assert_eq!(event.kind.name(), "best_practices_audit");
        assert!(matches!(event.kind, EventKind::BestPracticesAudit { .. }));
        let json = serde_json::to_string(&ticket).unwrap();
        let back: Ticket = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.events.last().expect("audit event").kind,
            EventKind::BestPracticesAudit { audit }
        );
    }

    #[test]
    fn automatic_approval_records_the_system_identity_without_a_human_actor() {
        use crate::event::ActorRole;
        let mut ticket = Ticket::new("auto approved");
        ticket.approve_proposal_automatically();
        let approval = ticket.approval.expect("approval recorded");
        assert_eq!(approval.approved_by, AUTO_APPROVAL_IDENTITY);
        let event = ticket.events.last().expect("proposal approval event");
        assert_eq!(event.actor, Actor::system());
        assert_eq!(event.actor.role, ActorRole::System);
        assert_eq!(
            event.kind,
            EventKind::ProposalApproved {
                approved_by: AUTO_APPROVAL_IDENTITY.to_string(),
            }
        );

        // Human approval keeps its human actor.
        let mut human_ticket = Ticket::new("human approved");
        human_ticket.approve_proposal("alice");
        let event = human_ticket.events.last().expect("human approval event");
        assert_eq!(event.actor, Actor::human("alice"));
    }

    #[test]
    fn from_parts_drops_an_all_empty_intake() {
        assert!(Intake::from_parts(None, Vec::new(), Vec::new()).is_none());
        assert!(
            Intake::from_parts(Some("   ".to_string()), vec!["  ".to_string()], Vec::new(),)
                .is_none(),
            "whitespace-only input is all-empty too"
        );
    }

    #[test]
    fn from_parts_trims_entries_and_drops_empties() {
        let intake = Intake::from_parts(
            Some("  ship the cookie login  ".to_string()),
            vec!["keep the old URL working".to_string(), "   ".to_string()],
            vec!["".to_string(), "login survives a restart".to_string()],
        )
        .expect("populated input builds an intake");
        assert_eq!(
            intake,
            Intake {
                goal: Some("ship the cookie login".to_string()),
                constraints: vec!["keep the old URL working".to_string()],
                acceptance: vec!["login survives a restart".to_string()],
                source_excerpt: None,
            }
        );
    }

    #[test]
    fn source_excerpt_round_trips_and_legacy_intake_decodes_without_it() {
        let intake = Intake::from_parts(
            Some("ship the cookie login".to_string()),
            Vec::new(),
            Vec::new(),
        )
        .expect("intake")
        .with_source_excerpt(Some("  PRD excerpt paragraph  ".to_string()));
        assert_eq!(
            intake.source_excerpt.as_deref(),
            Some("PRD excerpt paragraph")
        );
        let encoded = serde_json::to_value(&intake).unwrap();
        let decoded: Intake = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, intake);
        let legacy = serde_json::json!({
            "goal": "legacy intake",
            "constraints": [],
            "acceptance": []
        });
        let legacy: Intake = serde_json::from_value(legacy).unwrap();
        assert_eq!(legacy.source_excerpt, None);
    }

    /// `reassemble` is the persistence path (the sqlx repository rebuilds
    /// the aggregate from the row's parts); intake and the project stamp
    /// must survive it.
    #[cfg(feature = "postgres")]
    #[test]
    fn intake_survives_a_reassemble_round_trip() {
        let mut ticket = Ticket::new("guided idea");
        ticket.intake = Intake::from_parts(
            Some("ship the cookie login".to_string()),
            vec!["keep the old URL working".to_string()],
            Vec::new(),
        );
        ticket.project = Some("/projects/cookie-shop".to_string());
        ticket.environment_preflight_error =
            Some("environment preflight JSON is malformed: expected value".to_string());
        let rebuilt = Ticket::reassemble(
            ticket.id,
            ticket.title.clone(),
            ticket.status,
            ticket.created_at,
            ticket.updated_at,
            ticket.openspec.clone(),
            ticket.approval.clone(),
            ticket.atomicity.clone(),
            ticket.current_state_doc.clone(),
            ticket.project.clone(),
            ticket.work_order,
            ticket.intake.clone(),
            ticket.dashboard_facing,
            ticket.test_results.clone(),
            ticket.intent_proof.clone(),
            ticket.verification_plan.clone(),
            ticket.environment_preflight.clone(),
            ticket.environment_preflight_error.clone(),
            ticket.browser_verification.clone(),
            ticket.lifecycle.clone(),
            ticket.blocked.clone(),
            ticket.consecutive_failures,
            ticket.version,
            ticket.failure_history.clone(),
            ticket.gate_results.clone(),
            ticket.events.clone(),
        );
        assert_eq!(
            rebuilt.environment_preflight_error.as_deref(),
            Some("environment preflight JSON is malformed: expected value"),
            "recorded preflight parse/validation error survives reassembly"
        );
        assert_eq!(
            rebuilt, ticket,
            "every aggregate field, intake included, survives the rebuild"
        );
    }

    #[test]
    fn browser_verification_records_a_human_audit_event_and_validates_inputs() {
        let mut ticket = Ticket::new("browser-facing");
        let verification = BrowserVerification {
            status: BrowserVerificationStatus::ManualSmokePassed,
            actor: "alice".to_string(),
            recorded_at: crate::time::now(),
            summary: "checked login flow".to_string(),
            evidence_path: Some("openspec/changes/add-login/evidence/manual-smoke.md".to_string()),
            waiver_reason: None,
        };
        assert!(verification.is_valid());
        let event = ticket.record_browser_verification("alice", verification.clone());
        assert_eq!(event.actor, Actor::human("alice"));
        assert_eq!(ticket.browser_verification, Some(verification.clone()));
        assert_eq!(event.kind.name(), "agent_action");

        let mut invalid = ticket.clone();
        let mut bad = BrowserVerification {
            status: BrowserVerificationStatus::Waived,
            actor: "alice".to_string(),
            recorded_at: crate::time::now(),
            summary: "waived".to_string(),
            evidence_path: None,
            waiver_reason: Some("  ".to_string()),
        };
        assert!(!bad.is_valid());
        bad.waiver_reason = Some("browser runtime unavailable".to_string());
        assert!(bad.is_valid());
        bad.evidence_path = Some("evidence/smoke.md".to_string());
        assert!(!bad.is_valid());
        let _ = invalid.record_browser_verification("bob", verification);
        assert_eq!(invalid.browser_verification.unwrap().actor, "alice");
    }

    #[test]
    fn environment_preflight_error_omits_none_and_round_trips_some() {
        let ticket = Ticket::new("preflight error");
        let encoded = serde_json::to_value(&ticket).unwrap();
        assert!(
            encoded.get("environment_preflight_error").is_none(),
            "None error must be omitted from serialized tickets"
        );
        let decoded: Ticket = serde_json::from_value(encoded).unwrap();
        assert!(decoded.environment_preflight_error.is_none());

        let mut with_error = ticket.clone();
        with_error.clear_environment_preflight(Some("malformed preflight".to_string()));
        let encoded = serde_json::to_value(&with_error).unwrap();
        assert_eq!(
            encoded["environment_preflight_error"],
            "malformed preflight"
        );
        let decoded: Ticket = serde_json::from_value(encoded).unwrap();
        assert_eq!(
            decoded.environment_preflight_error.as_deref(),
            Some("malformed preflight")
        );
        assert!(decoded.environment_preflight.is_none());

        let mut attached = decoded;
        attached.attach_environment_preflight(crate::test_support::passing_preflight());
        assert!(attached.environment_preflight.is_some());
        assert!(attached.environment_preflight_error.is_none());
    }

    #[test]
    fn clear_environment_preflight_updates_timestamp_only_when_changed() {
        let mut ticket = Ticket::new("preflight timestamps");
        let stamp: DateTime<Utc> = DateTime::parse_from_rfc3339("2020-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        ticket.updated_at = stamp;
        ticket.clear_environment_preflight(None);
        assert_eq!(ticket.updated_at, stamp);
        assert!(ticket.environment_preflight_error.is_none());

        ticket.clear_environment_preflight(Some("bad preflight".to_string()));
        assert_ne!(ticket.updated_at, stamp);
        assert_eq!(
            ticket.environment_preflight_error.as_deref(),
            Some("bad preflight")
        );

        let changed_at = ticket.updated_at;
        ticket.clear_environment_preflight(Some("bad preflight".to_string()));
        assert_eq!(
            ticket.updated_at, changed_at,
            "same error and no attached preflight leaves timestamp untouched"
        );
    }
}
