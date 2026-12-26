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

use crate::ticket::{PlannedSuite, SuiteResult, Ticket, is_repo_relative_path};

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
        return;
    };
    if plan.environment.trim().is_empty() {
        unmet.push(
            "the verification plan records the execution environment (environment is empty)"
                .to_string(),
        );
    }
    validate_planned_suite("unit", plan.unit.as_ref(), true, unmet);
    validate_planned_suite("integration", plan.integration.as_ref(), true, unmet);
    validate_planned_suite(
        "browser E2E",
        plan.e2e.as_ref(),
        ticket.dashboard_facing,
        unmet,
    );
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
    if ticket.dashboard_facing {
        push_suite_unmet(
            "browser E2E",
            results.and_then(|r| r.e2e.as_ref()),
            true,
            results.and_then(|r| r.residual_risk.as_deref()),
            &mut unmet,
            &mut inapplicable_required,
        );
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
        None => unmet.push("the Lean intent proof is verified".to_string()),
        Some(proof) if !proof.verified => {
            let reason = proof
                .error
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .unwrap_or("verification did not report a reason");
            unmet.push(format!("the Lean intent proof verifies ({reason})"));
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
    use crate::test_support::{
        CHANGE_ID, dor_ready_ticket, failing_intent_proof, passing_intent_proof, passing_lifecycle,
        passing_results, passing_verification_plan, planned_suite, proposed_ticket,
        verifying_ticket,
    };
    use crate::ticket::SuiteStatus;
    use crate::ticket::{OpenSpecLink, SuiteResult, TestResults, VerificationPlan};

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
        assert_eq!(verdict.unmet_criteria.len(), 4);
        let joined = verdict.unmet_criteria.join("; ");
        assert!(joined.contains("approved by a human"));
        assert!(joined.contains("broken down atomically"));
        assert!(joined.contains("current-state documentation"));
        assert!(joined.contains("verification plan"));
    }

    #[test]
    fn dor_requires_a_runnable_verification_plan() {
        let mut ticket = dor_ready_ticket();
        ticket.verification_plan = None;
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 1);
        assert!(verdict.unmet_criteria[0].contains("verification plan"));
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
        assert_eq!(verdict.unmet_criteria.len(), 1);
        assert!(verdict.unmet_criteria[0].contains("unit verification command"));
        assert!(verdict.unmet_criteria[0].contains("cargo unavailable"));
    }

    #[test]
    fn dor_dashboard_facing_ticket_requires_planned_browser_e2e() {
        let mut ticket = dor_ready_ticket();
        ticket.dashboard_facing = true;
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
        dashboard_ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        dashboard_ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
        dashboard_ticket.attach_test_results(passing_results(true));
        assert!(check_definition_of_done(&dashboard_ticket).approved);

        dashboard_ticket.test_results.as_mut().unwrap().e2e = None;
        let verdict = check_definition_of_done(&dashboard_ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 1);
        assert!(verdict.unmet_criteria[0].contains("browser E2E"));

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
            vec!["the Lean intent proof is verified".to_string()]
        );

        ticket.attach_intent_proof(failing_intent_proof(CHANGE_ID, "forbidden axiom sorryAx"));
        let verdict = check_definition_of_done(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 1);
        assert!(verdict.unmet_criteria[0].contains("the Lean intent proof verifies"));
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
}
