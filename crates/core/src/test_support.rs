//! Shared test fixtures (doc-hidden public: the crate's integration tests
//! import these too — see `lib.rs`).

use crate::event::{Actor, ActorRole};
use crate::gate::RuleBasedGateDecider;
use crate::intent_proof::IntentProofResult;
use crate::machine::advance;
use crate::preflight::{EnvironmentPreflight, ProbedExecutable};
use crate::status::Status;
use crate::ticket::{
    LifecycleReport, PlannedSuite, SuiteResult, SuiteStatus, TestResults, Ticket, VerificationPlan,
};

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
    ticket.attach_verification_plan(passing_verification_plan(false));
    ticket.attach_environment_preflight(passing_preflight());
    ticket
}

/// Advance a fixture ticket along the lifecycle to `target`, relying on its
/// gate inputs being satisfied.
pub fn walk_to(ticket: &mut Ticket, target: Status) {
    while ticket.status != target {
        let next = ticket.status.next_status().unwrap_or_else(|| {
            panic!(
                "no lifecycle successor from {} heading to {target}",
                ticket.status
            )
        });
        advance(ticket, next, Actor::system(), &RuleBasedGateDecider).unwrap_or_else(|error| {
            panic!(
                "fixture ticket must satisfy the gate from {} to {next}: {error}",
                ticket.status
            )
        });
    }
}

/// A `dor_ready` ticket advanced along the lifecycle into `verifying`.
pub fn verifying_ticket() -> Ticket {
    let mut ticket = dor_ready_ticket();
    walk_to(&mut ticket, Status::Verifying);
    ticket
}

/// A ticket satisfying every gate input, still in `idea` — so tests can walk
/// the whole lifecycle from the start.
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
    ticket.attach_verification_plan(passing_verification_plan(false));
    ticket.attach_environment_preflight(passing_preflight());
    ticket.attach_test_results(passing_results(false));
    ticket.attach_intent_proof(passing_intent_proof(CHANGE_ID));
    ticket.record_lifecycle(passing_lifecycle(CHANGE_ID));
    ticket
}

/// A planned suite that is confirmed runnable in the execution environment
/// with repository-relative test paths and capability evidence.
pub fn planned_suite(label: &str) -> PlannedSuite {
    PlannedSuite {
        command: format!("cargo test --{label}"),
        runnable: true,
        evidence: format!(
            "{label} command dry-run confirmed in the execution environment (environment-preflight.json)"
        ),
        test_paths: vec![format!("tests/{label}.rs")],
    }
}

/// A canonical preflight covering the `cargo` executable used by fixtures.
pub fn passing_preflight() -> EnvironmentPreflight {
    EnvironmentPreflight {
        schema: "1".to_string(),
        environment: "execution environment probed: rust toolchain runnable".to_string(),
        tools: vec![ProbedExecutable {
            name: "cargo".to_string(),
            available: true,
            path: Some("/usr/bin/cargo".to_string()),
            version: Some("cargo 1.97.0".to_string()),
            probe_command: "cargo --version".to_string(),
            exit_code: Some(0),
            probe_output: Some("cargo 1.97.0".to_string()),
        }],
        missing_required: Vec::new(),
    }
}

/// A Definition-of-Ready verification plan satisfying every planned-suite
/// criterion; browser E2E is included only for dashboard-facing tickets.
pub fn passing_verification_plan(dashboard_facing: bool) -> VerificationPlan {
    VerificationPlan {
        browser_facing: Some(dashboard_facing),
        unit: Some(planned_suite("unit")),
        integration: Some(planned_suite("integration")),
        host_e2e: None,
        e2e: dashboard_facing.then(|| planned_suite("e2e")),
        environment: "execution environment probed: toolchain and suite commands runnable"
            .to_string(),
    }
}

/// A completed post-Done project lifecycle report for gate fixtures.
pub fn passing_lifecycle(change_id: &str) -> LifecycleReport {
    let mut report = LifecycleReport::completed(change_id);
    report.archived = true;
    report.archive_path = Some(format!("openspec/changes/archive/2026-12-23-{change_id}"));
    report.specs_synced = vec!["demo-capability".to_string()];
    report.committed = true;
    report.commit_sha = Some("0123456789abcdef0123456789abcdef01234567".to_string());
    report.branch = Some("main".to_string());
    report.guidance_updated = true;
    report.codegraph_updated = true;
    report.proofs_verified = vec![change_id.to_string()];
    report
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
        proof_kind: crate::intent_proof::EVIDENCE_BINDING_PROOF_KIND.to_string(),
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
        output_ref: Some(format!(
            "openspec/changes/{CHANGE_ID}/evidence/verification.log"
        )),
        status: SuiteStatus::Executed,
        evidence: vec![
            "tests/verification.rs".to_string(),
            format!("openspec/changes/{CHANGE_ID}/evidence/verification.log"),
        ],
        residual_risk: None,
        browser_engine: None,
        browser_runner_evidence: None,
    }
}

/// An executed passing browser E2E result declaring its browser engine and
/// repository-relative browser-runner evidence.
pub fn passing_browser_e2e_suite(summary: &str) -> SuiteResult {
    let mut suite = passing_suite(summary);
    suite.browser_engine = Some("chromium".to_string());
    suite.browser_runner_evidence = Some(format!(
        "openspec/changes/{CHANGE_ID}/evidence/browser-e2e.log"
    ));
    suite
}

pub fn failing_suite(summary: &str, output_ref: Option<String>) -> SuiteResult {
    let evidence = output_ref
        .iter()
        .filter(|reference| crate::ticket::is_repo_relative_path(reference))
        .cloned()
        .collect();
    SuiteResult {
        passed: false,
        summary: summary.to_string(),
        output_ref,
        status: SuiteStatus::Executed,
        evidence,
        residual_risk: None,
        browser_engine: None,
        browser_runner_evidence: None,
    }
}

/// Unit + integration passing; E2E included only for dashboard-facing
/// tickets.
pub fn passing_results(dashboard_facing: bool) -> TestResults {
    TestResults {
        unit: Some(passing_suite("12 passed")),
        integration: Some(passing_suite("5 passed")),
        host_e2e: None,
        e2e: dashboard_facing.then(|| passing_browser_e2e_suite("3 scenarios passed")),
        residual_risk: None,
    }
}
