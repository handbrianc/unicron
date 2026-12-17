//! Shared test fixtures (doc-hidden public: the crate's integration tests
//! import these too — see `lib.rs`).

use crate::event::{Actor, ActorRole};
use crate::gate::RuleBasedGateDecider;
use crate::intent_proof::IntentProofResult;
use crate::machine::advance;
use crate::status::Status;
use crate::ticket::{SuiteResult, TestResults, Ticket};

pub const CHANGE_ID: &str = "add-login";
pub const PROPOSAL_TEXT: &str = "INVEST: add cookie-based login as one deliverable";

/// A ticket with a linked proposal, still in `proposed` (no approval, no
/// atomicity verdict, no current-state doc).
pub fn proposed_ticket() -> Ticket {
    Ticket::for_openspec_change("Ship login", CHANGE_ID, PROPOSAL_TEXT)
}

/// A ticket satisfying every Definition of Ready criterion, still in `ready`
/// before being advanced.
pub fn dor_ready_ticket() -> Ticket {
    let mut ticket = proposed_ticket();
    ticket.approve_proposal("alice");
    ticket.record_atomicity(
        true,
        "covers exactly one independently deliverable outcome",
        Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
    );
    ticket.write_current_state_doc("current state: auth is hand-rolled per page");
    ticket
}

/// A `dor_ready` ticket advanced into `verifying`.
pub fn verifying_ticket() -> Ticket {
    let mut ticket = dor_ready_ticket();
    advance(
        &mut ticket,
        Status::Ready,
        Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        &RuleBasedGateDecider,
    )
    .expect("proposed to ready is ungated");
    advance(
        &mut ticket,
        Status::Implementing,
        Actor::agent(ActorRole::Implementer, "implementer-session"),
        &RuleBasedGateDecider,
    )
    .expect("definition of ready is met");
    advance(
        &mut ticket,
        Status::Verifying,
        Actor::agent(ActorRole::Implementer, "implementer-session"),
        &RuleBasedGateDecider,
    )
    .expect("implementing to verifying is ungated");
    ticket
}

/// A ticket satisfying every gate input, still in `idea` — so tests can walk
/// the whole pipeline from the start.
pub fn fully_loaded_ticket() -> Ticket {
    let mut ticket = Ticket::new("Ship login");
    ticket.attach_openspec(CHANGE_ID, PROPOSAL_TEXT, Vec::new());
    ticket.approve_proposal("alice");
    ticket.record_atomicity(
        true,
        "covers exactly one independently deliverable outcome",
        Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
    );
    ticket.write_current_state_doc("current state: auth is hand-rolled per page");
    ticket.attach_test_results(passing_results(false));
    ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
    ticket
}

/// A verified intent-proof result naming the change, suitable for tests
/// that only exercise the gate's truth value and not a real Lean run.
pub fn passing_intent_proof(change_id: &str) -> IntentProofResult {
    IntentProofResult {
        verified: true,
        change_id: change_id.to_string(),
        claims: Vec::new(),
        proposal_sha256: Some("0".repeat(64)),
        error: None,
        lean_version: Some("Lean (test fixture)".to_string()),
        output: None,
    }
}

/// The failed counterpart for gate refusal tests.
pub fn failing_intent_proof(change_id: &str, reason: &str) -> IntentProofResult {
    IntentProofResult::failed(change_id, reason)
}

pub fn passing_suite(summary: &str) -> SuiteResult {
    SuiteResult {
        passed: true,
        summary: summary.to_string(),
        output_ref: None,
    }
}

pub fn failing_suite(summary: &str, output_ref: Option<String>) -> SuiteResult {
    SuiteResult {
        passed: false,
        summary: summary.to_string(),
        output_ref,
    }
}

/// Unit + integration passing; E2E included only for dashboard-facing
/// tickets.
pub fn passing_results(dashboard_facing: bool) -> TestResults {
    TestResults {
        unit: Some(passing_suite("12 passed")),
        integration: Some(passing_suite("5 passed")),
        e2e: dashboard_facing.then(|| passing_suite("3 scenarios passed")),
    }
}
