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

use crate::ticket::Ticket;

/// Which gate is being evaluated on a pipeline transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateKind {
    /// `idea -> proposed`: the ticket links an OpenSpec proposal.
    Proposal,
    /// `ready -> implementing`: the Definition of Ready.
    DefinitionOfReady,
    /// `verifying -> done`: the Definition of Done.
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

/// `idea -> proposed`: the ticket cannot advance until a proposal exists.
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

    if unmet.is_empty() {
        GateVerdict::approved()
    } else {
        GateVerdict::refused(unmet)
    }
}

/// The Definition of Done (ticket-management spec): unit and integration
/// tests pass for every ticket; browser E2E additionally for
/// dashboard-facing behavior; and the linked OpenSpec change's Lean intent
/// proof verifies the proposal outcomes against the actual built/test code
/// and recorded suites. Test outcomes and the proof result are gate inputs
/// recorded on the ticket, not test-runner logic.
pub fn check_definition_of_done(ticket: &Ticket) -> GateVerdict {
    let mut unmet = Vec::new();
    let results = ticket.test_results.as_ref();

    match results.and_then(|r| r.unit.as_ref()) {
        None => unmet.push("unit test results are recorded".to_string()),
        Some(suite) if !suite.passed => unmet.push("unit tests pass".to_string()),
        Some(_) => {}
    }
    match results.and_then(|r| r.integration.as_ref()) {
        None => unmet.push("integration test results are recorded".to_string()),
        Some(suite) if !suite.passed => unmet.push("integration tests pass".to_string()),
        Some(_) => {}
    }
    if ticket.dashboard_facing {
        match results.and_then(|r| r.e2e.as_ref()) {
            None => unmet.push(
                "browser E2E test results are recorded (dashboard-facing ticket)".to_string(),
            ),
            Some(suite) if !suite.passed => unmet.push("browser E2E tests pass".to_string()),
            Some(_) => {}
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

    if unmet.is_empty() {
        GateVerdict::approved()
    } else {
        GateVerdict::refused(unmet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Actor, ActorRole};
    use crate::test_support::{
        CHANGE_ID, dor_ready_ticket, failing_intent_proof, passing_intent_proof, passing_results,
        proposed_ticket, verifying_ticket,
    };
    use crate::ticket::{OpenSpecLink, SuiteResult, TestResults};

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
    fn dor_refusal_lists_all_three_unmet_criteria() {
        let ticket = proposed_ticket();
        let verdict = check_definition_of_ready(&ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 3);
        let joined = verdict.unmet_criteria.join("; ");
        assert!(joined.contains("approved by a human"));
        assert!(joined.contains("broken down atomically"));
        assert!(joined.contains("current-state documentation"));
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
        ticket.attach_test_results(TestResults {
            integration: Some(SuiteResult {
                passed: false,
                summary: "2 failed".to_string(),
                output_ref: Some("nats://runs/run-42".to_string()),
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
        dashboard_ticket.attach_test_results(passing_results(true));
        assert!(check_definition_of_done(&dashboard_ticket).approved);

        dashboard_ticket.test_results.as_mut().unwrap().e2e = None;
        let verdict = check_definition_of_done(&dashboard_ticket);
        assert!(!verdict.approved);
        assert_eq!(verdict.unmet_criteria.len(), 1);
        assert!(verdict.unmet_criteria[0].contains("browser E2E"));

        let mut plain_ticket = verifying_ticket();
        plain_ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
        plain_ticket.attach_test_results(passing_results(false));
        assert!(check_definition_of_done(&plain_ticket).approved);
    }

    #[test]
    fn dod_requires_a_verified_intent_proof() {
        let mut ticket = verifying_ticket();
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
}
