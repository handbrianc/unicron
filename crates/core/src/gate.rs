//! DoR/DoD gates as pure domain functions plus the `GateDecider` seam
//! (design D7).
//!
//! The gate rules are pure functions over ticket state. The parts that are
//! currently decided by the LLM in use sit behind [`GateDecider`] so the later
//! system-1 swap is a trait implementation, not a refactor. Every gate
//! evaluation (approved/refused + reasons) is recorded on the ticket and
//! becomes part of the audit trail.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::preflight::{
    EvidenceContext, command_executable, command_resolves_to_verified_host_shim,
    command_uses_host_exec,
};
use crate::ticket::{
    BrowserVerification, PlannedSuite, SuiteResult, SuiteStatus, Ticket, is_repo_relative_path,
};

/// Which gate is being evaluated on a pipeline transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateKind {
    /// `idea -> ux_researcher`: the ticket links an OpenSpec proposal.
    Proposal,
    /// `ready -> implementing`: the Definition of Ready.
    DefinitionOfReady,
    /// `privacy_compliance_engineer -> done`: the Definition of Done.
    DefinitionOfDone,
}

impl GateKind {
    pub fn name(&self) -> &'static str {
        match self {
            GateKind::Proposal => "proposal",
            GateKind::DefinitionOfReady => "definition_of_ready",
            GateKind::DefinitionOfDone => "definition_of_done",
        }
    }

    /// Human-facing label used in refusals and on the board.
    pub fn label(&self) -> &'static str {
        match self {
            GateKind::Proposal => "proposal gate",
            GateKind::DefinitionOfReady => "Definition of Ready",
            GateKind::DefinitionOfDone => "Definition of Done",
        }
    }
}

impl std::fmt::Display for GateKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// The verdict of a gate evaluation: approved, or refused with the unmet
/// criteria listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateVerdict {
    pub approved: bool,
    pub unmet_criteria: Vec<String>,
}

impl GateVerdict {
    pub fn approved() -> Self {
        Self {
            approved: true,
            unmet_criteria: Vec::new(),
        }
    }

    pub fn refused(unmet_criteria: Vec<String>) -> Self {
        Self {
            approved: false,
            unmet_criteria,
        }
    }
}

/// A recorded gate evaluation (approved/refused + reasons + who decided).
/// Recorded on the ticket in both the approved and refused case; this is the
/// gate part of the audit trail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateResult {
    pub gate: GateKind,
    pub approved: bool,
    /// Unmet criteria when refused; empty when approved.
    pub unmet_criteria: Vec<String>,
    /// Identity of the decider, e.g. `"rule-engine"` today or a model id for
    /// the later system-1 deciders.
    pub decided_by: String,
    pub at: DateTime<Utc>,
}

/// The LLM-decision point for gates (design D7). The default
/// [`RuleBasedGateDecider`] applies the pure rules; a later change swaps in
/// system-1 decision models by implementing this trait.
pub trait GateDecider: Send + Sync {
    /// Identity recorded on every gate result this decider produces.
    fn name(&self) -> &str;

    fn evaluate(&self, gate: GateKind, ticket: &Ticket) -> GateVerdict;
}

/// The default decider: gates are pure functions over ticket state.
pub struct RuleBasedGateDecider;

impl GateDecider for RuleBasedGateDecider {
    fn name(&self) -> &str {
        "rule-engine"
    }

    fn evaluate(&self, gate: GateKind, ticket: &Ticket) -> GateVerdict {
        match gate {
            GateKind::Proposal => check_proposal_present(ticket),
            GateKind::DefinitionOfReady => check_definition_of_ready(ticket),
            GateKind::DefinitionOfDone => check_definition_of_done(ticket),
        }
    }
}

/// `idea -> ux_researcher`: the ticket cannot advance until a proposal exists.
pub fn check_proposal_present(ticket: &Ticket) -> GateVerdict {
    let mut unmet = Vec::new();
    match &ticket.openspec {
        None => unmet.push("the ticket links an OpenSpec change".to_string()),
        Some(link) => {
            if link.proposal.is_none() {
                unmet.push("the proposal content is written in INVEST format".to_string());
            }
        }
    }
    if unmet.is_empty() {
        GateVerdict::approved()
    } else {
        GateVerdict::refused(unmet)
    }
}

/// The Definition of Ready (ticket-management spec): proposal approved by a
/// human, implementation broken down atomically, current-state documentation
/// written.
pub fn check_definition_of_ready(ticket: &Ticket) -> GateVerdict {
    let mut unmet = Vec::new();

    if ticket
        .openspec
        .as_ref()
        .and_then(|link| link.proposal.as_ref())
        .is_none()
    {
        unmet.push("an OpenSpec proposal is linked".to_string());
    }
    if ticket.approval.is_none() {
        unmet.push("the proposal is approved by a human".to_string());
    }
    match &ticket.atomicity {
        None => unmet.push(
            "the implementation is broken down atomically (exactly one independently \
             deliverable outcome per ticket)"
                .to_string(),
        ),
        Some(verdict) if !verdict.atomic => unmet.push(
            "the implementation is broken down atomically (exactly one independently \
             deliverable outcome per ticket) — review found the proposal bundles \
             multiple outcomes; split it into atomic tickets"
                .to_string(),
        ),
        Some(_) => {}
    }
    if ticket
        .current_state_doc
        .as_ref()
        .is_none_or(|doc| doc.trim().is_empty())
    {
        unmet.push("current-state documentation is written".to_string());
    }
    push_verification_plan_unmet(ticket, &mut unmet);

    if unmet.is_empty() {
        GateVerdict::approved()
    } else {
        GateVerdict::refused(unmet)
    }
}

/// The Definition of Ready verification-capability criterion: the change's
/// verification plan must name runnable commands (unit + integration, plus
/// browser E2E for dashboard-facing tickets), repository-relative planned
/// test paths, confirmation evidence for runnability, and the environment.
fn push_verification_plan_unmet(ticket: &Ticket, unmet: &mut Vec<String>) {
    let Some(plan) = ticket.verification_plan.as_ref() else {
        unmet.push(
            "the verification plan (verification-plan.json) names runnable unit and integration \
             commands with capability evidence and repository-relative test paths"
                .to_string(),
        );
        if ticket.dashboard_facing {
            unmet.push("the verification plan names a runnable browser E2E command".to_string());
        }
        let mut criterion =
            "the canonical environment preflight (environment-preflight.json) is recorded"
                .to_string();
        if let Some(detail) = ticket
            .environment_preflight_error
            .as_deref()
            .map(str::trim)
            .filter(|detail| !detail.is_empty())
        {
            criterion.push_str(&format!(" (parse/validation error: {detail})"));
        }
        unmet.push(criterion);
        return;
    };
    let browser_facing = match plan.browser_facing {
        Some(value) => value,
        None => {
            unmet.push(
                "the verification plan declares whether the ticket is browser-facing \
                 (missing `browser_facing` boolean)"
                    .to_string(),
            );
            ticket.dashboard_facing
        }
    };
    if plan.environment.trim().is_empty() {
        unmet.push(
            "the verification plan records the execution environment (environment is empty)"
                .to_string(),
        );
    }
    validate_planned_suite("unit", plan.unit.as_ref(), true, unmet);
    validate_planned_suite("integration", plan.integration.as_ref(), true, unmet);
    validate_planned_suite("host E2E", plan.host_e2e.as_ref(), false, unmet);
    let waiver = ticket
        .browser_verification
        .as_ref()
        .is_some_and(BrowserVerification::is_valid);
    if browser_facing && waiver {
        // A recorded human waiver permits a manual browser-smoke plan instead
        // of claiming browser E2E ran; the plan must record that manual smoke
        // plan and evidence, and any listed paths still stay in-repo.
        match plan.e2e.as_ref() {
            None => unmet.push(
                "the browser-facing verification plan records the manual browser smoke plan \
                 and evidence approved by the recorded human waiver (no browser E2E suite \
                 entry)"
                    .to_string(),
            ),
            Some(e2e) => {
                validate_planned_suite("browser E2E", Some(e2e), false, unmet);
                if e2e.evidence.trim().is_empty() {
                    unmet.push(
                        "the browser E2E verification plan records the manual smoke plan and \
                         evidence approved by the recorded human waiver (evidence is empty)"
                            .to_string(),
                    );
                }
            }
        }
    } else {
        validate_planned_suite("browser E2E", plan.e2e.as_ref(), browser_facing, unmet);
        if browser_facing
            && let Some(e2e) = plan.e2e.as_ref()
            && !e2e.runnable
            && e2e.evidence.trim().is_empty()
        {
            unmet.push(
                "the browser E2E verification plan records how manual smoke or browser E2E \
                 runnability was confirmed (evidence is empty)"
                    .to_string(),
            );
        }
    }
    cite_preflight_evidence("unit", plan.unit.as_ref(), true, unmet);
    cite_preflight_evidence("integration", plan.integration.as_ref(), true, unmet);
    if browser_facing && !waiver {
        cite_preflight_evidence("browser E2E", plan.e2e.as_ref(), true, unmet);
    }
    push_environment_preflight_unmet(ticket, plan, browser_facing, &waiver, unmet);
}

fn cite_preflight_evidence(
    label: &str,
    suite: Option<&PlannedSuite>,
    required: bool,
    unmet: &mut Vec<String>,
) {
    if !required {
        return;
    }
    let Some(suite) = suite else { return };
    if !suite.evidence.to_lowercase().contains("preflight") {
        unmet.push(format!(
            "the {label} verification capability evidence cites the canonical environment preflight (environment-preflight.json)"
        ));
    }
}

fn push_environment_preflight_unmet(
    ticket: &Ticket,
    plan: &crate::ticket::VerificationPlan,
    browser_facing: bool,
    waiver: &bool,
    unmet: &mut Vec<String>,
) {
    let Some(preflight) = ticket.environment_preflight.as_ref() else {
        let mut criterion =
            "the canonical environment preflight (environment-preflight.json) is recorded and \
             covers every planned suite executable"
                .to_string();
        if let Some(detail) = ticket
            .environment_preflight_error
            .as_deref()
            .map(str::trim)
            .filter(|detail| !detail.is_empty())
        {
            criterion.push_str(&format!(" (parse/validation error: {detail})"));
        }
        unmet.push(criterion);
        return;
    };
    if let Err(reason) = preflight.validate() {
        unmet.push(format!(
            "the canonical environment preflight (environment-preflight.json) is valid ({reason})"
        ));
        return;
    }
    let mut check_suite = |label: &str, suite: Option<&PlannedSuite>, required: bool| {
        let Some(suite) = suite else { return };
        if !required && (!suite.runnable || suite.command.trim().is_empty()) {
            // Optional suites explicitly marked not applicable are not
            // executed, so no preflight executable coverage is required.
            return;
        }
        let Some(executable) = command_executable(&suite.command) else {
            unmet.push(format!(
                "the verification plan records a {label} command with an executable (command is empty or malformed)"
            ));
            return;
        };
        // Require evidence from the command's actual execution environment:
        // host-bridge commands (`unicron host-exec ...`, including shell/env
        // wrappers) must be supported by host-bridge probe entries, verified
        // Dockerfile host shims (bare names or `/usr/local/bin/<shim>`) accept
        // host or container evidence, and other container commands require
        // container evidence.
        let context = if command_uses_host_exec(&suite.command) {
            EvidenceContext::HostBridge
        } else if command_resolves_to_verified_host_shim(&suite.command) {
            EvidenceContext::Any
        } else {
            EvidenceContext::Container
        };
        match preflight.tool_for_context(&executable, context) {
            None => unmet.push(format!(
                "the canonical environment preflight covers the {label} suite executable `{executable}`"
            )),
            Some(tool) => {
                if preflight.is_missing_for_context(&executable, context) && suite.runnable {
                    let detail = if tool.probe_command.trim().is_empty() {
                        "recorded unavailable".to_string()
                    } else {
                        format!(
                            "recorded unavailable by probe `{}` (exit {:?})",
                            tool.probe_command, tool.exit_code
                        )
                    };
                    unmet.push(format!(
                        "the {label} verification command is confirmed runnable in the execution environment (preflight: `{executable}` {detail})"
                    ));
                }
                if preflight.is_missing_for_context(&executable, context) && !suite.runnable {
                    let detail = suite.evidence.trim();
                    if detail.is_empty() {
                        unmet.push(format!(
                            "the {label} verification plan records the recorded preflight blocker for `{executable}` in its capability evidence"
                        ));
                    }
                }
            }
        }
    };
    check_suite("unit", plan.unit.as_ref(), true);
    check_suite("integration", plan.integration.as_ref(), true);
    check_suite("host E2E", plan.host_e2e.as_ref(), false);
    check_suite("browser E2E", plan.e2e.as_ref(), browser_facing && !waiver);
}

fn validate_planned_suite(
    label: &str,
    suite: Option<&PlannedSuite>,
    required: bool,
    unmet: &mut Vec<String>,
) {
    let Some(suite) = suite else {
        if required {
            unmet.push(format!(
                "the verification plan records the {label} verification command \
                 (no {label} suite entry)"
            ));
        }
        return;
    };
    let invalid_paths: Vec<&str> = suite
        .test_paths
        .iter()
        .map(String::as_str)
        .filter(|path| !is_repo_relative_path(path))
        .collect();
    if !invalid_paths.is_empty() {
        unmet.push(format!(
            "the {label} verification plan names repository-relative test paths — invalid path(s): {}",
            invalid_paths.join(", ")
        ));
    }
    if !required {
        // Optional suites (browser E2E on non-dashboard tickets) may be
        // omitted or explicitly marked not applicable; only any listed test
        // paths still need to stay inside the repository.
        return;
    }
    if suite.command.trim().is_empty() {
        unmet.push(format!(
            "the verification plan records the {label} verification command (command is empty)"
        ));
    }
    if suite.test_paths.is_empty() {
        unmet.push(format!(
            "the verification plan names repository-relative test paths for {label} \
             (no test paths recorded)"
        ));
    }
    if !suite.runnable {
        let detail = suite.evidence.trim();
        let suffix = if detail.is_empty() {
            " (no capability evidence recorded)".to_string()
        } else {
            format!(" (recorded: {detail})")
        };
        unmet.push(format!(
            "the {label} verification command is confirmed runnable in the execution environment{suffix}"
        ));
    } else if suite.evidence.trim().is_empty() {
        unmet.push(format!(
            "the {label} verification capability records how runnability was confirmed \
             (evidence is empty)"
        ));
    }
}

/// The Definition of Done (ticket-management spec): unit and integration
/// tests pass for every ticket; browser E2E additionally for
/// dashboard-facing behavior; and the linked OpenSpec change's Lean intent
/// proof verifies the proposal outcomes against the actual built/test code
/// and recorded suites. Test outcomes and the proof result are gate inputs
/// recorded on the ticket, not test-runner logic.
pub fn check_definition_of_done(ticket: &Ticket) -> GateVerdict {
    let mut unmet = definition_of_done_unmet_without_lifecycle(ticket);
    match &ticket.lifecycle {
        None => unmet.push(
            "the project lifecycle is completed (OpenSpec change archived, guidance refreshed, \
             stray artifacts cleaned, repository committed)"
                .to_string(),
        ),
        Some(report) if !report.completed => {
            let reason = report
                .error
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .unwrap_or("the lifecycle did not report a reason");
            unmet.push(format!("the project lifecycle completes ({reason})"));
        }
        Some(_) => {}
    }

    if unmet.is_empty() {
        GateVerdict::approved()
    } else {
        GateVerdict::refused(unmet)
    }
}

/// The Definition of Done inputs that are evaluated before the runner runs
/// the project lifecycle finalizer: honest recorded suites, residual risk,
/// and the verified Lean intent proof. The runner uses this to decide whether
/// a verifier completion is ready for lifecycle finalization; the real gate
/// adds the lifecycle criterion on top.
pub fn check_definition_of_done_without_lifecycle(ticket: &Ticket) -> GateVerdict {
    let unmet = definition_of_done_unmet_without_lifecycle(ticket);
    if unmet.is_empty() {
        GateVerdict::approved()
    } else {
        GateVerdict::refused(unmet)
    }
}

fn definition_of_done_unmet_without_lifecycle(ticket: &Ticket) -> Vec<String> {
    let mut unmet = Vec::new();
    let results = ticket.test_results.as_ref();
    let mut inapplicable_required = false;

    push_suite_unmet(
        "unit",
        results.and_then(|r| r.unit.as_ref()),
        false,
        results.and_then(|r| r.residual_risk.as_deref()),
        &mut unmet,
        &mut inapplicable_required,
    );
    push_suite_unmet(
        "integration",
        results.and_then(|r| r.integration.as_ref()),
        false,
        results.and_then(|r| r.residual_risk.as_deref()),
        &mut unmet,
        &mut inapplicable_required,
    );
    let browser_facing = ticket.is_browser_facing();
    let browser_verification = ticket.browser_verification.as_ref();
    let valid_human_verification = browser_verification.is_some_and(BrowserVerification::is_valid);
    if browser_facing {
        if valid_human_verification {
            // Human manual-smoke sign-off or waiver satisfies browser
            // verification; still reject an explicitly failing, evidenced-
            // missing, or inapplicable browser E2E record.
            if let Some(suite) = results.and_then(|r| r.e2e.as_ref())
                && (suite.status == SuiteStatus::Inapplicable
                    || suite.status == SuiteStatus::Executed)
            {
                let suite_unmet = suite.required_suite_unmet(
                    "browser E2E",
                    results.and_then(|r| r.residual_risk.as_deref()),
                );
                if suite.status == SuiteStatus::Inapplicable || !suite_unmet.is_empty() {
                    unmet.extend(suite_unmet);
                }
            }
        } else {
            let e2e_suite = results.and_then(|r| r.e2e.as_ref());
            let e2e_satisfies = e2e_suite.is_some_and(|suite| {
                suite.status == SuiteStatus::Executed
                    && suite
                        .required_suite_unmet(
                            "browser E2E",
                            results.and_then(|r| r.residual_risk.as_deref()),
                        )
                        .is_empty()
            });
            if !e2e_satisfies {
                push_suite_unmet(
                    "browser E2E",
                    e2e_suite,
                    true,
                    results.and_then(|r| r.residual_risk.as_deref()),
                    &mut unmet,
                    &mut inapplicable_required,
                );
                if browser_verification.is_some() {
                    unmet.push(
                        "browser verification records a valid human manual-smoke sign-off (with repository-relative evidence path) or waiver (with reason)"
                            .to_string(),
                    );
                } else {
                    unmet.push(
                        "browser verification is satisfied by executed browser E2E or a recorded human manual-smoke sign-off/waiver"
                            .to_string(),
                    );
                }
            }
        }
    }
    if let Some(results) = results {
        if let Some(risk) = results.residual_risk.as_deref()
            && risk.trim().is_empty()
        {
            unmet.push("recorded residual risk must not be empty".to_string());
        }
        // Any evidence references that are present must stay repository-relative.
        for (label, suite) in [
            ("unit", results.unit.as_ref()),
            ("integration", results.integration.as_ref()),
            ("host E2E", results.host_e2e.as_ref()),
            ("browser E2E", results.e2e.as_ref()),
        ] {
            let Some(suite) = suite else { continue };
            if suite
                .evidence
                .iter()
                .any(|path| !is_repo_relative_path(path))
            {
                unmet.push(format!(
                    "{label} test evidence paths stay inside the repository (no absolute, URL-like, escaping, or tmp paths)"
                ));
            }
            if let Some(output) = suite.output_ref.as_deref()
                && !is_repo_relative_path(output)
            {
                unmet.push(format!(
                    "{label} test output_ref stays inside the repository (no absolute, URL-like, escaping, or tmp paths)"
                ));
            }
        }
    }

    match &ticket.intent_proof {
        None => unmet.push("the evidence-binding Lean intent proof is verified".to_string()),
        Some(proof) if !proof.verified => {
            let reason = proof
                .error
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .unwrap_or("verification did not report a reason");
            unmet.push(format!(
                "the evidence-binding Lean intent proof verifies ({reason})"
            ));
        }
        Some(_) => {}
    }

    unmet
}

fn push_suite_unmet(
    label: &str,
    suite: Option<&SuiteResult>,
    dashboard_e2e: bool,
    top_level_residual_risk: Option<&str>,
    unmet: &mut Vec<String>,
    inapplicable_required: &mut bool,
) {
    let Some(suite) = suite else {
        unmet.push(format!("{label} test results are recorded"));
        return;
    };
    unmet.extend(suite.required_suite_unmet(label, top_level_residual_risk));
    if suite.status.is_inapplicable() && !dashboard_e2e && !suite.summary.trim().is_empty() {
        *inapplicable_required = true;
    }
    if suite.status.is_executed() && !suite.passed {
        // Failing execution is already named above; evidence validation still
        // applies to honest failing output references when present.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Actor, ActorRole};
    use crate::preflight::{EnvironmentPreflight, ProbedExecutable};
    use crate::test_support::{
        CHANGE_ID, dor_ready_ticket, failing_intent_proof, passing_intent_proof, passing_lifecycle,
        passing_preflight, passing_results, passing_suite, passing_verification_plan,
        planned_suite, proposed_ticket, verifying_ticket,
    };
    use crate::ticket::SuiteStatus;
    use crate::ticket::{
        BrowserVerification, BrowserVerificationStatus, OpenSpecLink, SuiteResult, TestResults,
        VerificationPlan,
    };

    fn manual_smoke(evidence_path: Option<&str>) -> BrowserVerification {
        BrowserVerification {
            status: BrowserVerificationStatus::ManualSmokePassed,
            actor: "alice".to_string(),
            recorded_at: chrono::Utc::now(),
            summary: "checked login flow in local Chromium".to_string(),
            evidence_path: evidence_path.map(str::to_string),
            waiver_reason: None,
        }
    }

    fn waiver(reason: &str) -> BrowserVerification {
        BrowserVerification {
            status: BrowserVerificationStatus::Waived,
            actor: "alice".to_string(),
            recorded_at: chrono::Utc::now(),
            summary: "waived browser smoke for this release".to_string(),
            evidence_path: None,
            waiver_reason: Some(reason.to_string()),
        }
    }

    fn preflight_with_playwright_unavailable() -> EnvironmentPreflight {
        let mut preflight = passing_preflight();
        preflight.tools.push(ProbedExecutable {
            name: "playwright".to_string(),
            available: false,
            path: None,
            version: None,
            probe_command: "playwright --version".to_string(),
            exit_code: Some(127),
            probe_output: Some("command not found".to_string()),
        });
        preflight.missing_required = vec!["playwright".to_string()];
        preflight
    }

    #[test]
    fn proposal_gate_refused_without_a_linked_change() {
        let ticket = Ticket::new("raw idea");
        let verdict = check_proposal_present(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 1);
        assert!(verdict.unmet_criteria[0].contains("links an OpenSpec change"));
    }

    #[test]
    fn proposal_gate_refused_when_the_change_has_no_proposal_content() {
        let mut ticket = Ticket::new("raw idea");
        ticket.openspec = Some(OpenSpecLink {
            change_id: "add-login".to_string(),
            proposal: None,
            supplemental_docs: Vec::new(),
        });
        let verdict = check_proposal_present(&ticket);
        assert!(!verdict.approved);
        assert!(verdict.unmet_criteria[0].contains("INVEST"));
    }

    #[test]
    fn proposal_gate_passes_with_a_linked_proposal() {
        let ticket = proposed_ticket();
        assert!(check_proposal_present(&ticket).approved);
    }

    #[test]
    fn dor_refusal_lists_all_unmet_criteria() {
        let ticket = proposed_ticket();
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 5);
        let joined = verdict.unmet_criteria.join("; ");
        assert!(joined.contains("approved by a human"));
        assert!(joined.contains("broken down atomically"));
        assert!(joined.contains("current-state documentation"));
        assert!(joined.contains("verification plan"));
        assert!(joined.contains("environment preflight"));
    }

    #[test]
    fn dor_requires_a_runnable_verification_plan() {
        let mut ticket = dor_ready_ticket();
        ticket.verification_plan = None;
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 2);
        let joined = verdict.unmet_criteria.join("; ");
        assert!(joined.contains("verification plan"));
        assert!(joined.contains("environment preflight"));
    }

    #[test]
    fn dor_refuses_an_unrunnable_planned_suite_with_its_reason() {
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.runnable = false;
        unit.evidence = "cargo unavailable in the execution environment".to_string();
        plan.unit = Some(unit);
        ticket.attach_verification_plan(plan);
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 2);
        let joined = verdict.unmet_criteria.join("; ");
        assert!(joined.contains("unit verification command"));
        assert!(joined.contains("cargo unavailable"));
        assert!(joined.contains("cites the canonical environment preflight"));
    }

    #[test]
    fn dor_dashboard_facing_ticket_requires_planned_browser_e2e() {
        let mut ticket = dor_ready_ticket();
        ticket.dashboard_facing = true;
        let mut plan = passing_verification_plan(true);
        plan.e2e = None;
        ticket.attach_verification_plan(plan);
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved);
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("browser E2E"))
        );
        ticket.attach_verification_plan(passing_verification_plan(true));
        assert!(check_definition_of_ready(&ticket).approved);
    }

    #[test]
    fn dor_accepts_explicitly_not_applicable_optional_browser_e2e() {
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut e2e = planned_suite("e2e");
        e2e.command = "n/a".to_string();
        e2e.runnable = false;
        e2e.evidence =
            "Not applicable: the ticket is a desktop game, not a dashboard-facing application"
                .to_string();
        e2e.test_paths.clear();
        plan.e2e = Some(e2e);
        ticket.attach_verification_plan(plan);
        let verdict = check_definition_of_ready(&ticket);
        assert!(verdict.approved, "{verdict:?}");
    }

    #[test]
    fn dor_rejects_ephemeral_or_escaping_planned_test_paths() {
        for bad in [
            "/tmp/e2e.py",
            "../outside.rs",
            "tmp/e2e.py",
            "https://example.invalid/x",
        ] {
            let mut ticket = dor_ready_ticket();
            let mut plan: VerificationPlan = passing_verification_plan(false);
            let mut e2e = planned_suite("e2e");
            e2e.test_paths = vec![bad.to_string()];
            plan.e2e = Some(e2e);
            ticket.attach_verification_plan(plan);
            let verdict = check_definition_of_ready(&ticket);
            assert!(!verdict.approved, "`{bad}` must be refused");
            assert!(
                verdict.unmet_criteria.iter().any(|criterion| {
                    criterion.contains("repository-relative test paths") && criterion.contains(bad)
                }),
                "{verdict:?}"
            );
        }
    }

    #[test]
    fn dor_refusal_names_missing_required_plan_fields() {
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command.clear();
        unit.test_paths.clear();
        unit.evidence.clear();
        plan.unit = Some(unit);
        ticket.attach_verification_plan(plan);
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved, "{verdict:?}");
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("unit verification command") && joined.contains("command is empty"),
            "{joined}"
        );
        assert!(
            joined.contains("repository-relative test paths for unit")
                && joined.contains("no test paths recorded"),
            "{joined}"
        );
        assert!(
            joined.contains("unit verification capability records how runnability was confirmed")
                && joined.contains("evidence is empty"),
            "{joined}"
        );
    }

    #[test]
    fn dor_refusal_lists_only_the_missing_criterion() {
        let mut ticket = dor_ready_ticket();
        ticket.current_state_doc = None;
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved);
        assert_eq!(
            verdict.unmet_criteria,
            vec!["current-state documentation is written".to_string()]
        );
    }

    #[test]
    fn dor_refused_when_review_finds_a_non_atomic_proposal() {
        let mut ticket = dor_ready_ticket();
        ticket.record_atomicity(
            false,
            "bundles login + password reset",
            Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        );
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 1);
        assert!(verdict.unmet_criteria[0].contains("bundles multiple outcomes"));
    }

    #[test]
    fn dor_passes_when_every_criterion_is_met() {
        let ticket = dor_ready_ticket();
        assert!(check_definition_of_ready(&ticket).approved);
    }

    #[test]
    fn dod_refusal_lists_missing_test_results() {
        let mut ticket = verifying_ticket();
        ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 2);
        let joined = verdict.unmet_criteria.join("; ");
        assert!(joined.contains("unit test results"));
        assert!(joined.contains("integration test results"));
    }

    #[test]
    fn dod_refusal_lists_failing_suites() {
        let mut ticket = verifying_ticket();
        let results = passing_results(false);
        ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        ticket.attach_test_results(TestResults {
            integration: Some(SuiteResult {
                passed: false,
                summary: "2 failed".to_string(),
                output_ref: Some("openspec/changes/add-login/evidence/integration.log".to_string()),
                status: SuiteStatus::Executed,
                evidence: vec!["tests/integration.rs".to_string()],
                residual_risk: None,
                browser_engine: None,
                browser_runner_evidence: None,
            }),
            ..results
        });
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        assert_eq!(
            verdict.unmet_criteria,
            vec!["integration tests pass".to_string()]
        );
    }

    #[test]
    fn dod_requires_browser_e2e_only_for_dashboard_facing_tickets() {
        let mut dashboard_ticket = verifying_ticket();
        dashboard_ticket.dashboard_facing = true;
        dashboard_ticket.attach_verification_plan(passing_verification_plan(true));
        dashboard_ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        dashboard_ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        dashboard_ticket.attach_test_results(passing_results(true));
        assert!(check_definition_of_done(&dashboard_ticket).approved);

        dashboard_ticket.test_results.as_mut().unwrap().e2e = None;
        let verdict = check_definition_of_done(&dashboard_ticket);
        assert!(!verdict.approved);
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("browser E2E"))
        );
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("browser verification"))
        );

        let mut plain_ticket = verifying_ticket();
        plain_ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        plain_ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        plain_ticket.attach_test_results(passing_results(false));
        assert!(check_definition_of_done(&plain_ticket).approved);
    }

    #[test]
    fn dod_requires_a_verified_intent_proof() {
        let mut ticket = verifying_ticket();
        ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        ticket.attach_test_results(passing_results(false));
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        assert_eq!(
            verdict.unmet_criteria,
            vec!["the evidence-binding Lean intent proof is verified".to_string()]
        );

        ticket.attach_intent_proof(failing_intent_proof(CHANGE_ID, "forbidden axiom sorryAx"));
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 1);
        assert!(verdict.unmet_criteria[0].contains("Lean intent proof verifies"));
        assert!(verdict.unmet_criteria[0].contains("forbidden axiom sorryAx"));

        ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        assert!(check_definition_of_done(&ticket).approved);
    }

    #[test]
    fn dod_refuses_legacy_unspecified_status_results() {
        let mut ticket = verifying_ticket();
        ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        let mut results = passing_results(false);
        results.unit.as_mut().unwrap().status = SuiteStatus::Unspecified;
        ticket.attach_test_results(results);
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion
                    .contains("unit test results declare their execution status")),
            "{verdict:?}"
        );
    }

    #[test]
    fn dod_refuses_not_run_and_manual_suites() {
        for status in [SuiteStatus::NotRun, SuiteStatus::Manual] {
            let mut ticket = verifying_ticket();
            ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
            ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
            let mut results = passing_results(false);
            results.unit.as_mut().unwrap().status = status;
            ticket.attach_test_results(results);
            let verdict = check_definition_of_done(&ticket);
            assert!(!verdict.approved, "{status:?} must refuse");
            assert!(
                verdict
                    .unmet_criteria
                    .iter()
                    .any(|criterion| criterion.contains("unit tests run")),
                "{verdict:?}"
            );
        }
    }

    #[test]
    fn dod_executed_pass_requires_repository_evidence_and_output_ref() {
        let mut ticket = verifying_ticket();
        ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        let mut results = passing_results(false);
        let unit = results.unit.as_mut().unwrap();
        unit.evidence = vec!["/tmp/unit.log".to_string()];
        unit.output_ref = Some("tmp/unit.log".to_string());
        ticket.attach_test_results(results);
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("repository-relative evidence paths"),
            "{joined}"
        );
        assert!(
            joined.contains("repository-relative output_ref"),
            "{joined}"
        );
    }

    #[test]
    fn dod_inapplicable_requires_justification_and_residual_risk() {
        let mut ticket = verifying_ticket();
        ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        let mut results = passing_results(false);
        let unit = results.unit.as_mut().unwrap();
        unit.status = SuiteStatus::Inapplicable;
        unit.summary = "docs-only change; no executable unit surface".to_string();
        unit.output_ref = None;
        unit.evidence.clear();
        results.residual_risk = None;
        ticket.attach_test_results(results.clone());
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("residual risk")),
            "{verdict:?}"
        );

        results.residual_risk = Some("Only documentation changed; no runtime proof".to_string());
        ticket.attach_test_results(results);
        assert!(check_definition_of_done(&ticket).approved);
    }

    #[test]
    fn dod_dashboard_facing_e2e_cannot_be_inapplicable() {
        let mut ticket = verifying_ticket();
        ticket.dashboard_facing = true;
        ticket.attach_verification_plan(passing_verification_plan(true));
        ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        let mut results = passing_results(true);
        let e2e = results.e2e.as_mut().unwrap();
        e2e.status = SuiteStatus::Inapplicable;
        e2e.summary = "browser tool unavailable".to_string();
        results.residual_risk = Some("GUI acceptance unverified".to_string());
        ticket.attach_test_results(results);
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("browser E2E tests run")),
            "{verdict:?}"
        );
    }

    #[test]
    fn dod_requires_completed_project_lifecycle() {
        let mut ticket = verifying_ticket();
        ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        ticket.attach_test_results(passing_results(false));
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 1);
        assert!(verdict.unmet_criteria[0].contains("project lifecycle"));

        ticket.record_lifecycle(crate::ticket::LifecycleReport::failed(
            CHANGE_ID,
            "openspec archive exited 1",
        ));
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        assert!(verdict.unmet_criteria[0].contains("openspec archive exited 1"));
        // The pre-lifecycle helper is satisfied by the other gate inputs.
        assert!(check_definition_of_done_without_lifecycle(&ticket).approved);
    }

    #[test]
    fn dor_requires_a_valid_recorded_preflight() {
        let mut missing = dor_ready_ticket();
        missing.environment_preflight = None;
        let verdict = check_definition_of_ready(&missing);
        assert!(!verdict.approved);
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("environment preflight") && joined.contains("recorded"),
            "{joined}"
        );

        let mut malformed = dor_ready_ticket();
        malformed.attach_environment_preflight(EnvironmentPreflight::default());
        let verdict = check_definition_of_ready(&malformed);
        assert!(!verdict.approved);
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("environment preflight")
                && joined.contains("valid")
                && joined.contains("schema"),
            "{joined}"
        );

        let mut empty_tools = passing_preflight();
        empty_tools.tools.clear();
        let mut incomplete = dor_ready_ticket();
        incomplete.attach_environment_preflight(empty_tools);
        let verdict = check_definition_of_ready(&incomplete);
        assert!(!verdict.approved);
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("no probed executables")),
            "{verdict:?}"
        );
    }

    #[test]
    fn dor_rejects_a_planned_executable_missing_from_preflight() {
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "pytest tests/unit.py".to_string();
        plan.unit = Some(unit);
        ticket.attach_verification_plan(plan);
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved, "{verdict:?}");
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("covers the unit suite executable `pytest`"),
            "{joined}"
        );
    }

    #[test]
    fn dor_refuses_a_blocker_that_disagrees_with_preflight() {
        let mut ticket = dor_ready_ticket();
        ticket.dashboard_facing = true;
        let mut plan = passing_verification_plan(true);
        let mut e2e = planned_suite("e2e");
        e2e.command = "playwright test".to_string();
        e2e.runnable = false;
        e2e.evidence =
            "browser smoke not run: playwright recorded unavailable by environment-preflight.json"
                .to_string();
        plan.e2e = Some(e2e);
        ticket.attach_verification_plan(plan);
        ticket.attach_environment_preflight(preflight_with_playwright_unavailable());
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved, "{verdict:?}");
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("browser E2E")
                && joined.contains("confirmed runnable")
                && joined.contains("playwright"),
            "{joined}"
        );

        // Claiming the suite is runnable when preflight recorded its executable
        // unavailable is refused with the recorded preflight blocker.
        let mut claimed_runnable = ticket.clone();
        let mut plan = passing_verification_plan(true);
        let mut e2e = planned_suite("e2e");
        e2e.command = "playwright test".to_string();
        e2e.runnable = true;
        e2e.evidence = "dry-run confirmed (environment-preflight.json)".to_string();
        plan.e2e = Some(e2e);
        claimed_runnable.attach_verification_plan(plan);
        let verdict = check_definition_of_ready(&claimed_runnable);
        assert!(!verdict.approved, "{verdict:?}");
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("browser E2E")
                && joined.contains("recorded unavailable")
                && joined.contains("playwright"),
            "{joined}"
        );
    }

    #[test]
    fn dor_requires_browser_facing_declaration_and_honors_human_waiver() {
        let mut missing = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        plan.browser_facing = None;
        missing.attach_verification_plan(plan);
        let verdict = check_definition_of_ready(&missing);
        assert!(!verdict.approved);
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("whether the ticket is browser-facing")),
            "{verdict:?}"
        );

        let mut browser = dor_ready_ticket();
        browser.dashboard_facing = true;
        let mut plan = passing_verification_plan(true);
        let mut manual_e2e = planned_suite("e2e");
        manual_e2e.command = "manual browser smoke".to_string();
        manual_e2e.runnable = false;
        manual_e2e.evidence =
            "human waiver recorded; manual smoke checklist documented".to_string();
        manual_e2e.test_paths.clear();
        plan.e2e = Some(manual_e2e);
        browser.attach_verification_plan(plan.clone());
        let verdict = check_definition_of_ready(&browser);
        assert!(!verdict.approved, "no waiver yet: {verdict:?}");
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("browser E2E")),
            "{verdict:?}"
        );

        // A waiver with an empty reason is invalid and does not accept manual
        // smoke.
        let _ = browser.record_browser_verification("alice", waiver("   "));
        let verdict = check_definition_of_ready(&browser);
        assert!(!verdict.approved, "invalid waiver: {verdict:?}");

        let _ = browser.record_browser_verification("alice", waiver("browser runtime unavailable"));
        let verdict = check_definition_of_ready(&browser);
        assert!(verdict.approved, "valid waiver: {verdict:?}");

        // With a valid waiver the plan still records the manual smoke plan and
        // evidence instead of omitting the browser entry or leaving it blank.
        let mut missing_manual_plan = browser.clone();
        let mut plan_without_e2e = plan.clone();
        plan_without_e2e.e2e = None;
        missing_manual_plan.attach_verification_plan(plan_without_e2e);
        let verdict = check_definition_of_ready(&missing_manual_plan);
        assert!(!verdict.approved, "{verdict:?}");
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("manual browser smoke plan")),
            "{verdict:?}"
        );

        let mut empty_manual_evidence = browser.clone();
        let mut plan_without_evidence = plan.clone();
        if let Some(e2e) = plan_without_evidence.e2e.as_mut() {
            e2e.evidence.clear();
        }
        empty_manual_evidence.attach_verification_plan(plan_without_evidence);
        let verdict = check_definition_of_ready(&empty_manual_evidence);
        assert!(!verdict.approved, "{verdict:?}");
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("manual smoke plan and evidence")),
            "{verdict:?}"
        );
    }

    #[test]
    fn dor_keeps_host_e2e_distinct_from_browser_e2e() {
        let mut ticket = dor_ready_ticket();
        ticket.dashboard_facing = true;
        let mut plan = passing_verification_plan(true);
        plan.host_e2e = Some(planned_suite("host-e2e"));
        plan.e2e = None;
        ticket.attach_verification_plan(plan.clone());
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved, "{verdict:?}");
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("browser E2E")),
            "{verdict:?}"
        );

        plan.e2e = Some(planned_suite("e2e"));
        ticket.attach_verification_plan(plan);
        let verdict = check_definition_of_ready(&ticket);
        assert!(verdict.approved, "{verdict:?}");
    }

    #[test]
    fn dod_rejects_host_harness_results_labelled_browser_e2e() {
        let mut ticket = verifying_ticket();
        ticket.dashboard_facing = true;
        ticket.attach_verification_plan(passing_verification_plan(true));
        ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        let mut results = passing_results(true);
        let e2e = results.e2e.as_mut().unwrap();
        e2e.browser_engine = None;
        e2e.browser_runner_evidence = None;
        e2e.summary = "Node fake-DOM scenarios passed".to_string();
        ticket.attach_test_results(results);
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved, "{verdict:?}");
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("browser engine")
                && joined.contains("browser-runner evidence")
                && joined.contains("browser verification"),
            "{joined}"
        );

        // A distinct host E2E result does not satisfy browser verification.
        let mut host_only = verifying_ticket();
        host_only.dashboard_facing = true;
        host_only.attach_verification_plan(passing_verification_plan(true));
        host_only.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        host_only.record_lifecycle(passing_lifecycle(CHANGE_ID));
        let mut results = passing_results(false);
        results.host_e2e = Some(passing_suite("Node harness passed"));
        host_only.attach_test_results(results);
        let verdict = check_definition_of_done(&host_only);
        assert!(!verdict.approved, "{verdict:?}");
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("browser verification")),
            "{verdict:?}"
        );
    }

    #[test]
    fn dod_human_browser_signoff_or_waiver_satisfies_browser_verification() {
        let mut signed = verifying_ticket();
        signed.dashboard_facing = true;
        signed.attach_verification_plan(passing_verification_plan(true));
        signed.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        signed.record_lifecycle(passing_lifecycle(CHANGE_ID));
        signed.attach_test_results(passing_results(false));
        let verdict = check_definition_of_done(&signed);
        assert!(!verdict.approved);
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("browser verification") && joined.contains("satisfied"),
            "{joined}"
        );

        let _ = signed.record_browser_verification(
            "alice",
            manual_smoke(Some("openspec/changes/add-login/evidence/manual-smoke.md")),
        );
        assert!(check_definition_of_done(&signed).approved);

        // A host harness relabelled as browser E2E is still rejected even when
        // a valid human browser sign-off is present.
        let mut signed_fake_browser = signed.clone();
        let mut fake_results = passing_results(true);
        fake_results.e2e = Some(passing_suite("host DOM harness passed"));
        signed_fake_browser.attach_test_results(fake_results);
        let verdict = check_definition_of_done(&signed_fake_browser);
        assert!(!verdict.approved, "{verdict:?}");
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("browser engine")),
            "{verdict:?}"
        );

        // A sign-off with an escaping path is not valid human verification.
        let mut bad_path = verifying_ticket();
        bad_path.dashboard_facing = true;
        bad_path.attach_verification_plan(passing_verification_plan(true));
        bad_path.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        bad_path.record_lifecycle(passing_lifecycle(CHANGE_ID));
        bad_path.attach_test_results(passing_results(false));
        let _ = bad_path.record_browser_verification("alice", manual_smoke(Some("/tmp/smoke.md")));
        let verdict = check_definition_of_done(&bad_path);
        assert!(!verdict.approved, "{verdict:?}");
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("valid human manual-smoke sign-off")),
            "{verdict:?}"
        );

        let mut waived = verifying_ticket();
        waived.dashboard_facing = true;
        waived.attach_verification_plan(passing_verification_plan(true));
        waived.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        waived.record_lifecycle(passing_lifecycle(CHANGE_ID));
        waived.attach_test_results(passing_results(false));
        let _ = waived.record_browser_verification(
            "alice",
            waiver("browser runtime unavailable in the execution environment"),
        );
        assert!(check_definition_of_done(&waived).approved);

        // Agent-authored test text is never the human decision.
        let mut agent_text = verifying_ticket();
        agent_text.dashboard_facing = true;
        agent_text.attach_verification_plan(passing_verification_plan(true));
        agent_text.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        agent_text.record_lifecycle(passing_lifecycle(CHANGE_ID));
        let mut results = passing_results(false);
        results.residual_risk =
            Some("manual browser smoke outstanding — agent claims sign-off".to_string());
        agent_text.attach_test_results(results);
        let verdict = check_definition_of_done(&agent_text);
        assert!(!verdict.approved, "{verdict:?}");
        assert!(
            verdict
                .unmet_criteria
                .iter()
                .any(|criterion| criterion.contains("browser verification")),
            "{verdict:?}"
        );
        assert!(agent_text.browser_verification.is_none());
    }

    #[test]
    fn legacy_verification_inputs_decode_with_new_fields_defaulted() {
        let plan_raw = r#"{
            "unit": {"command":"cargo test","runnable":true,"evidence":"dry-run confirmed","test_paths":["tests/unit.rs"]},
            "integration": {"command":"cargo test --integration","runnable":true,"evidence":"dry-run confirmed","test_paths":["tests/integration.rs"]},
            "environment": "legacy execution environment"
        }"#;
        let plan: VerificationPlan = serde_json::from_str(plan_raw).unwrap();
        assert_eq!(plan.browser_facing, None);
        assert!(plan.host_e2e.is_none());
        assert!(plan.e2e.is_none());

        let results_raw = r#"{
            "unit": {"passed":true,"summary":"12 passed","output_ref":"evidence/unit.log","status":"executed","evidence":["tests/unit.rs"]},
            "integration": {"passed":true,"summary":"5 passed","output_ref":"evidence/integration.log","status":"executed","evidence":["tests/integration.rs"]}
        }"#;
        let results: TestResults = serde_json::from_str(results_raw).unwrap();
        assert!(results.host_e2e.is_none());
        assert!(results.e2e.is_none());
        let unit = results.unit.unwrap();
        assert!(unit.browser_engine.is_none());
        assert!(unit.browser_runner_evidence.is_none());

        let mut legacy_ticket = serde_json::to_value(Ticket::new("legacy")).unwrap();
        let object = legacy_ticket.as_object_mut().unwrap();
        object.remove("environment_preflight");
        object.remove("browser_verification");
        let decoded: Ticket = serde_json::from_value(legacy_ticket).unwrap();
        assert!(decoded.environment_preflight.is_none());
        assert!(decoded.environment_preflight_error.is_none());
        assert!(decoded.browser_verification.is_none());
    }

    #[test]
    fn dor_covers_host_exec_wrapped_suite_commands() {
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "unicron host-exec sh -c 'cargo test --unit'".to_string();
        plan.unit = Some(unit);
        let mut integration = planned_suite("integration");
        integration.command =
            "unicron host-exec bash -lc 'cargo test --test integration'".to_string();
        plan.integration = Some(integration);
        ticket.attach_verification_plan(plan);
        ticket.attach_environment_preflight(host_bridge_cargo_preflight());
        let verdict = check_definition_of_ready(&ticket);
        assert!(verdict.approved, "{verdict:?}");
    }

    fn host_bridge_cargo_preflight() -> EnvironmentPreflight {
        EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container lacks cargo; host bridge supplies cargo",
              "probes": [
                {"name":"cargo","available":false,"path":null,"version":"cargo: command not found","command":"cargo --version","exit_code":127}
              ],
              "host_bridge_probes": [
                {"name":"cargo","available":true,"path":"host bridge (unicron host-exec)","version_or_output":"cargo 1.97.1","probe_command":"unicron host-exec cargo --version","exit_code":0}
              ],
              "missing_required_executables": ["cargo"]
            }"#,
        )
        .expect("host bridge preflight parses")
    }

    #[test]
    fn dor_prefers_available_host_bridge_entry_for_duplicate_tool_name() {
        let preflight = host_bridge_cargo_preflight();
        assert!(preflight.tool("cargo").is_some_and(|tool| tool.available));
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "unicron host-exec cargo test --unit".to_string();
        plan.unit = Some(unit);
        let mut integration = planned_suite("integration");
        integration.command = "unicron host-exec cargo test --test integration".to_string();
        plan.integration = Some(integration);
        ticket.attach_verification_plan(plan);
        ticket.attach_environment_preflight(preflight);
        let verdict = check_definition_of_ready(&ticket);
        assert!(verdict.approved, "{verdict:?}");
    }

    #[test]
    fn dor_refuses_bare_cargo_when_container_lacks_it_and_host_bridge_has_it() {
        let mut ticket = dor_ready_ticket();
        ticket.attach_environment_preflight(host_bridge_cargo_preflight());
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved, "{verdict:?}");
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("unit verification command")
                && joined.contains("cargo")
                && joined.contains("recorded unavailable by probe `cargo --version`"),
            "{joined}"
        );
    }

    #[test]
    fn dor_refuses_bare_cargo_when_only_host_bridge_evidence_exists() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container has no cargo probe; host bridge supplies cargo",
              "host_bridge_probes": [
                {"name":"cargo","available":true,"path":"host bridge (unicron host-exec)","version_or_output":"cargo 1.97.1","probe_command":"unicron host-exec cargo --version","exit_code":0}
              ],
              "missing_required_executables": []
            }"#,
        )
        .expect("host-only preflight parses");
        let mut ticket = dor_ready_ticket();
        ticket.attach_environment_preflight(preflight);
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved, "{verdict:?}");
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("covers the unit suite executable `cargo`"),
            "{joined}"
        );
    }

    #[test]
    fn dor_accepts_host_exec_cargo_with_host_bridge_evidence() {
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "unicron host-exec cargo test --unit".to_string();
        plan.unit = Some(unit);
        let mut integration = planned_suite("integration");
        integration.command = "unicron host-exec cargo test --test integration".to_string();
        plan.integration = Some(integration);
        ticket.attach_verification_plan(plan);
        ticket.attach_environment_preflight(host_bridge_cargo_preflight());
        let verdict = check_definition_of_ready(&ticket);
        assert!(verdict.approved, "{verdict:?}");
    }

    #[test]
    fn dor_shim_commands_accept_host_bridge_evidence() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "runtime image shims host tools through host-exec",
              "tools": [
                {"name":"mvn","available":true,"path":"host bridge (unicron host-exec)","version":"Apache Maven 3.9","probe_command":"unicron host-exec mvn --version","exit_code":0},
                {"name":"zip","available":true,"path":"host bridge (unicron host-exec)","version":"Zip 3.0","probe_command":"unicron host-exec zip --version","exit_code":0}
              ],
              "missing_required": []
            }"#,
        )
        .expect("shim preflight parses");
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "mvn -q test".to_string();
        plan.unit = Some(unit);
        let mut integration = planned_suite("integration");
        integration.command = "zip -r target/integration.zip tests".to_string();
        plan.integration = Some(integration);
        ticket.attach_verification_plan(plan);
        ticket.attach_environment_preflight(preflight);
        let verdict = check_definition_of_ready(&ticket);
        assert!(verdict.approved, "{verdict:?}");
    }

    fn host_only_mvn_preflight() -> EnvironmentPreflight {
        EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "runtime image shims host tools through host-exec",
              "tools": [
                {"name":"mvn","available":true,"path":"host bridge (unicron host-exec)","version":"Apache Maven 3.9","probe_command":"unicron host-exec mvn --version","exit_code":0}
              ],
              "missing_required": []
            }"#,
        )
        .expect("host-only mvn preflight parses")
    }

    fn container_mvn_preflight() -> EnvironmentPreflight {
        EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container has maven",
              "tools": [
                {"name":"mvn","available":true,"path":"/usr/bin/mvn","version":"Apache Maven 3.9","probe_command":"mvn --version","exit_code":0}
              ],
              "missing_required": []
            }"#,
        )
        .expect("container mvn preflight parses")
    }

    fn ticket_with_mvn_commands(unit_command: &str, integration_command: &str) -> Ticket {
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = unit_command.to_string();
        plan.unit = Some(unit);
        let mut integration = planned_suite("integration");
        integration.command = integration_command.to_string();
        plan.integration = Some(integration);
        ticket.attach_verification_plan(plan);
        ticket
    }

    #[test]
    fn dor_shim_exception_allows_only_actual_shim_paths_with_host_bridge_evidence() {
        for (unit_command, integration_command) in [
            ("mvn -q test", "mvn -q verify"),
            ("/usr/local/bin/mvn -q test", "/usr/local/bin/mvn -q verify"),
        ] {
            let mut ticket = ticket_with_mvn_commands(unit_command, integration_command);
            ticket.attach_environment_preflight(host_only_mvn_preflight());
            let verdict = check_definition_of_ready(&ticket);
            assert!(
                verdict.approved,
                "host shim evidence must accept `{unit_command}`: {verdict:?}"
            );
        }

        let mut explicit_other_path =
            ticket_with_mvn_commands("/usr/bin/mvn -q test", "/usr/bin/mvn -q verify");
        explicit_other_path.attach_environment_preflight(host_only_mvn_preflight());
        let verdict = check_definition_of_ready(&explicit_other_path);
        assert!(!verdict.approved, "{verdict:?}");
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("covers the unit suite executable `mvn`"),
            "/usr/bin/mvn must require container evidence: {joined}"
        );

        for (unit_command, integration_command) in [
            ("mvn -q test", "mvn -q verify"),
            ("/usr/local/bin/mvn -q test", "/usr/local/bin/mvn -q verify"),
            ("/usr/bin/mvn -q test", "/usr/bin/mvn -q verify"),
        ] {
            let mut ticket = ticket_with_mvn_commands(unit_command, integration_command);
            ticket.attach_environment_preflight(container_mvn_preflight());
            let verdict = check_definition_of_ready(&ticket);
            assert!(
                verdict.approved,
                "container mvn evidence must accept `{unit_command}`: {verdict:?}"
            );
        }
    }

    #[test]
    fn dor_surfaces_recorded_preflight_parse_error_in_criterion() {
        let mut ticket = dor_ready_ticket();
        ticket.clear_environment_preflight(Some(
            "environment preflight `openspec/changes/add-login/environment-preflight.json` is \
             invalid: environment preflight JSON is malformed: expected value at line 1 column 1"
                .to_string(),
        ));
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved, "{verdict:?}");
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains(
                "the canonical environment preflight (environment-preflight.json) is recorded \
                 and covers every planned suite executable"
            ),
            "{joined}"
        );
        assert!(joined.contains("(parse/validation error:"), "{joined}");
        assert!(joined.contains("malformed"), "{joined}");
    }

    #[test]
    fn dor_covers_host_exec_commands_with_qualified_live_preflight_entries() {
        let preflight = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container lacks cargo; host bridge supplies cargo",
              "probes": [
                {"name":"cargo (container direct)","available":false,"path":null,"version":"cargo: command not found","command":"cargo --version","exit_code":127},
                {"name":"cargo (host bridge)","available":true,"path":"unicron host-exec cargo","version":"cargo 1.97.1","command":"unicron host-exec cargo --version","exit_code":0}
              ],
              "missing_required_executables": []
            }"#,
        )
        .expect("qualified live preflight parses");
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "unicron host-exec cargo test --unit".to_string();
        plan.unit = Some(unit);
        let mut integration = planned_suite("integration");
        integration.command = "unicron host-exec cargo test --test integration".to_string();
        plan.integration = Some(integration);
        ticket.attach_verification_plan(plan);
        ticket.attach_environment_preflight(preflight);
        let verdict = check_definition_of_ready(&ticket);
        assert!(verdict.approved, "{verdict:?}");
    }

    #[test]
    fn dor_host_exec_cargo_requires_host_probe_evidence_not_container_availability() {
        let container_available_host_failed = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container has cargo; host bridge cargo probe failed",
              "tools": [
                {"name":"cargo","available":true,"path":"/usr/bin/cargo","version":"cargo 1.97.1","probe_command":"cargo --version","exit_code":0},
                {"name":"cargo","available":false,"path":null,"version":"host bridge cargo failed","probe_command":"unicron host-exec cargo --version","exit_code":127}
              ],
              "missing_required": []
            }"#,
        )
        .expect("mixed preflight parses");
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "unicron host-exec cargo test --unit".to_string();
        plan.unit = Some(unit);
        let mut integration = planned_suite("integration");
        integration.command = "unicron host-exec cargo test --test integration".to_string();
        plan.integration = Some(integration);
        ticket.attach_verification_plan(plan);
        ticket.attach_environment_preflight(container_available_host_failed);
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved, "{verdict:?}");
        let joined = verdict.unmet_criteria.join("; ");
        assert!(
            joined.contains("unit verification command")
                && joined.contains("unicron host-exec cargo --version")
                && joined.contains("recorded unavailable"),
            "{joined}"
        );

        let host_available_container_unavailable = EnvironmentPreflight::parse(
            r#"{
              "schema": "unicron.environment-preflight.v1",
              "environment": "container lacks cargo; host bridge supplies cargo",
              "tools": [
                {"name":"cargo","available":false,"path":null,"version":"cargo: command not found","probe_command":"cargo --version","exit_code":127},
                {"name":"cargo","available":true,"path":"host bridge (unicron host-exec)","version":"cargo 1.97.1","probe_command":"unicron host-exec cargo --version","exit_code":0}
              ],
              "missing_required": []
            }"#,
        )
        .expect("host-only preflight parses");
        let mut ticket = dor_ready_ticket();
        let mut plan = passing_verification_plan(false);
        let mut unit = planned_suite("unit");
        unit.command = "unicron host-exec cargo test --unit".to_string();
        plan.unit = Some(unit);
        let mut integration = planned_suite("integration");
        integration.command = "unicron host-exec cargo test --test integration".to_string();
        plan.integration = Some(integration);
        ticket.attach_verification_plan(plan);
        ticket.attach_environment_preflight(host_available_container_unavailable);
        let verdict = check_definition_of_ready(&ticket);
        assert!(verdict.approved, "{verdict:?}");
    }
}
