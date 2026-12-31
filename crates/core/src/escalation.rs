//! Escalation rules (design D9): the eight human-in-the-loop cases.
//!
//! All eight cases map to `blocked` status with the case and a reason
//! recorded on the ticket. Detection is split by what the domain data can
//! decide on its own: [`proposal_awaiting_approval`], [`failing_tests`], and
//! [`failure_loop`] are pure rule detectors; the remaining cases
//! (architecture reviews, contradictions, PR/deploy risk) are agent verdicts
//! that arrive as an [`Escalation`] and go through [`escalate`].

use serde::{Deserialize, Serialize};

use crate::event::{Actor, DomainEvent, EventKind};
use crate::machine::TransitionError;
use crate::status::Status;
use crate::ticket::{BlockInfo, FailureRecord, Ticket};
use crate::time;

/// Default consecutive-failure threshold for the repeatedly-failing-loop
/// case; the deployment config overrides it.
pub const DEFAULT_FAILURE_THRESHOLD: u32 = 3;

/// How many failure records are kept on a ticket (the counter itself is not
/// capped, only the per-failure history).
const FAILURE_HISTORY_CAP: usize = 20;

/// The nine human-in-the-loop cases (config context plus host tool
/// installation). A ticket hits one of these and moves to blocked until a
/// human resolves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EscalationCase {
    /// 1. Every OpenSpec proposal approval (to meet the Definition of Ready).
    ProposalApproval,
    /// 2. Initial project solution architectures.
    InitialArchitecture,
    /// 3. High-risk infrastructure / software architecture changes.
    HighRiskArchitectureChange,
    /// 4. Stopping agentic loops that repeatedly fail.
    RepeatedlyFailingLoop,
    /// 5. Failing test suite tests.
    FailingTests,
    /// 6. Contradictory requirements between current and past changes.
    ContradictoryRequirements,
    /// 7. High-risk pull requests (human review).
    HighRiskPullRequest,
    /// 8. High-risk deployments (human review).
    HighRiskDeployment,
    /// 9. Host tool installation requires human approval or sudo credentials.
    HostToolInstallation,
}

impl EscalationCase {
    pub const ALL: [EscalationCase; 9] = [
        EscalationCase::ProposalApproval,
        EscalationCase::InitialArchitecture,
        EscalationCase::HighRiskArchitectureChange,
        EscalationCase::RepeatedlyFailingLoop,
        EscalationCase::FailingTests,
        EscalationCase::ContradictoryRequirements,
        EscalationCase::HighRiskPullRequest,
        EscalationCase::HighRiskDeployment,
        EscalationCase::HostToolInstallation,
    ];

    /// Human-facing label, matching the spec's phrasing of the case.
    pub fn label(&self) -> &'static str {
        match self {
            EscalationCase::ProposalApproval => "proposal approval",
            EscalationCase::InitialArchitecture => "initial architecture",
            EscalationCase::HighRiskArchitectureChange => "high-risk architecture change",
            EscalationCase::RepeatedlyFailingLoop => "repeatedly failing loop",
            EscalationCase::FailingTests => "failing tests",
            EscalationCase::ContradictoryRequirements => "contradictory requirements",
            EscalationCase::HighRiskPullRequest => "high-risk pull request",
            EscalationCase::HighRiskDeployment => "high-risk deployment",
            EscalationCase::HostToolInstallation => "host tool installation",
        }
    }
}

/// A pending host tool installation request attached to a blocked ticket:
/// what tool is missing, how the host would install it, and whether human
/// approval or sudo credentials are required. Passwords are never stored here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostToolInstallRequest {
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

/// One identified missing host executable in a blocked ticket's summarized
/// installation request. When the host has a curated package mapping the item
/// carries the typed install plan; otherwise it names the manual guidance the
/// operator needs to install the executable on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostToolInstallItem {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<HostToolInstallRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_guidance: Option<String>,
}

impl HostToolInstallItem {
    pub fn planned(tool: impl Into<String>, plan: HostToolInstallRequest) -> Self {
        Self {
            tool: tool.into(),
            plan: Some(plan),
            manual_guidance: None,
        }
    }

    pub fn manual(tool: impl Into<String>, guidance: impl Into<String>) -> Self {
        Self {
            tool: tool.into(),
            plan: None,
            manual_guidance: Some(guidance.into()),
        }
    }

    /// True when no automatic install plan exists and the operator must install
    /// the executable manually on the host.
    pub fn is_manual(&self) -> bool {
        self.manual_guidance.is_some() || self.plan.is_none()
    }
}

/// An escalation to be applied: the case, the human-readable reason, and any
/// evidence (links, session ids, contradictory change ids) to attach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Escalation {
    pub case: EscalationCase,
    pub reason: String,
    pub evidence: Vec<String>,
    /// Legacy single-tool install request; kept for older stored rows and
    /// single-plan escalations. New callers populate `host_tools` instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_tool: Option<HostToolInstallRequest>,
    /// Summarized list of identified missing host executables and their install
    /// plans or manual guidance.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_tools: Vec<HostToolInstallItem>,
}

impl Escalation {
    pub fn new(case: EscalationCase, reason: impl Into<String>) -> Self {
        Self {
            case,
            reason: reason.into(),
            evidence: Vec::new(),
            host_tool: None,
            host_tools: Vec::new(),
        }
    }

    pub fn with_evidence(mut self, evidence: Vec<String>) -> Self {
        self.evidence = evidence;
        self
    }

    pub fn with_host_tool(mut self, host_tool: HostToolInstallRequest) -> Self {
        self.host_tools = vec![HostToolInstallItem::planned(
            host_tool.tool.clone(),
            host_tool.clone(),
        )];
        self.host_tool = Some(host_tool);
        self
    }

    pub fn with_host_tools(mut self, host_tools: Vec<HostToolInstallItem>) -> Self {
        if host_tools.len() == 1
            && host_tools[0].plan.is_some()
            && host_tools[0].manual_guidance.is_none()
        {
            self.host_tool = host_tools[0].plan.clone();
        }
        self.host_tools = host_tools;
        self
    }
}

/// Move a ticket to blocked for the given escalation, recording the case,
/// reason, and evidence on the ticket and preserving the status to resume
/// into.
pub fn escalate(
    ticket: &mut Ticket,
    escalation: Escalation,
    actor: Actor,
) -> Result<Vec<DomainEvent>, TransitionError> {
    if ticket.status == Status::Done {
        return Err(TransitionError::InvalidState(format!(
            "ticket {} is done and cannot escalate",
            ticket.id
        )));
    }
    if ticket.status == Status::Blocked {
        return Err(TransitionError::InvalidState(
            "ticket is already blocked; resolve the current escalation first".to_string(),
        ));
    }

    let from = ticket.status;
    ticket.blocked = Some(BlockInfo {
        case: escalation.case,
        reason: escalation.reason.clone(),
        evidence: escalation.evidence.clone(),
        host_tool: escalation.host_tool.clone(),
        host_tools: escalation.host_tools.clone(),
        prior_status: from,
        blocked_at: time::now(),
    });

    let mut events = vec![ticket.emit(
        actor.clone(),
        EventKind::Escalated {
            case: escalation.case,
            reason: escalation.reason,
            evidence: escalation.evidence,
            from,
        },
    )];
    ticket.status = Status::Blocked;
    events.push(ticket.emit(
        actor,
        EventKind::StatusChanged {
            from,
            to: Status::Blocked,
        },
    ));
    Ok(events)
}

/// Human resume: return the ticket to its prior status and reset the
/// consecutive-failure counter. The failure history is kept for the audit
/// trail.
pub fn resume(ticket: &mut Ticket, actor: Actor) -> Result<Vec<DomainEvent>, TransitionError> {
    let Some(blocked) = ticket.blocked.take() else {
        return Err(TransitionError::InvalidState(
            "ticket is not blocked".to_string(),
        ));
    };

    ticket.consecutive_failures = 0;
    let mut events = vec![ticket.emit(
        actor.clone(),
        EventKind::EscalationResolved {
            case: blocked.case,
            resumed_to: blocked.prior_status,
        },
    )];
    ticket.status = blocked.prior_status;
    events.push(ticket.emit(
        actor,
        EventKind::StatusChanged {
            from: Status::Blocked,
            to: blocked.prior_status,
        },
    ));
    Ok(events)
}

/// Record one failed step on the ticket: bumps the consecutive-failure
/// counter and appends to the failure history (with the evidence, e.g.
/// links to the failing sessions).
pub fn record_failure(
    ticket: &mut Ticket,
    summary: impl Into<String>,
    evidence: Vec<String>,
    actor: Actor,
) -> Result<DomainEvent, TransitionError> {
    if matches!(ticket.status, Status::Done | Status::Blocked) {
        return Err(TransitionError::InvalidState(format!(
            "cannot record a failure on a ticket in status {}",
            ticket.status
        )));
    }

    ticket.consecutive_failures += 1;
    ticket.failure_history.push(FailureRecord {
        summary: summary.into(),
        evidence,
        at: time::now(),
    });
    if ticket.failure_history.len() > FAILURE_HISTORY_CAP {
        let excess = ticket.failure_history.len() - FAILURE_HISTORY_CAP;
        ticket.failure_history.drain(0..excess);
    }

    Ok(ticket.emit(
        actor,
        EventKind::FailureRecorded {
            summary: ticket
                .failure_history
                .last()
                .expect("just pushed")
                .summary
                .clone(),
            consecutive_failures: ticket.consecutive_failures,
        },
    ))
}

/// Case 1 detector: the proposal is complete but no human has approved it,
/// so the ticket awaits review.
pub fn proposal_awaiting_approval(ticket: &Ticket) -> Option<Escalation> {
    if matches!(ticket.status, Status::Blocked | Status::Done) {
        return None;
    }
    ticket
        .openspec
        .as_ref()
        .and_then(|link| link.proposal.as_ref())?;
    if ticket.approval.is_some() {
        return None;
    }
    let change_id = ticket
        .openspec
        .as_ref()
        .map(|link| link.change_id.clone())
        .unwrap_or_default();
    Some(
        Escalation::new(
            EscalationCase::ProposalApproval,
            format!(
                "proposal on OpenSpec change {change_id} awaits human approval to meet the \
                 Definition of Ready"
            ),
        )
        .with_evidence(vec![format!("openspec change: {change_id}")]),
    )
}

/// Case 5 detector: a required test suite failed while the ticket is in
/// verification. Missing results are not an escalation — the Definition of
/// Done gate refuses with the unmet criteria instead.
pub fn failing_tests(ticket: &Ticket) -> Option<Escalation> {
    if ticket.status != Status::Verifying {
        return None;
    }
    let results = ticket.test_results.as_ref()?;

    let mut failed: Vec<&'static str> = Vec::new();
    let mut output_refs: Vec<String> = Vec::new();
    let mut suites: Vec<(&'static str, &crate::ticket::SuiteResult)> = Vec::new();
    if let Some(unit) = &results.unit {
        suites.push(("unit", unit));
    }
    if let Some(integration) = &results.integration {
        suites.push(("integration", integration));
    }
    if ticket.dashboard_facing
        && let Some(e2e) = &results.e2e
    {
        suites.push(("browser E2E", e2e));
    }
    for (name, suite) in suites {
        let failed_suite = matches!(suite.status, crate::ticket::SuiteStatus::NotRun)
            || (suite.status.is_executed() && !suite.passed);
        if failed_suite {
            failed.push(name);
            if let Some(output_ref) = &suite.output_ref {
                output_refs.push(output_ref.clone());
            }
        }
    }

    if failed.is_empty() {
        None
    } else {
        Some(
            Escalation::new(
                EscalationCase::FailingTests,
                format!("required test suites failed: {}", failed.join(", ")),
            )
            .with_evidence(output_refs),
        )
    }
}

/// Case 4 detector: the ticket has failed its current step more than
/// `threshold` consecutive times.
pub fn failure_loop(ticket: &Ticket, threshold: u32) -> Option<Escalation> {
    if ticket.consecutive_failures <= threshold {
        return None;
    }
    let evidence = ticket
        .failure_history
        .iter()
        .flat_map(|record| record.evidence.iter().cloned())
        .collect();
    Some(
        Escalation::new(
            EscalationCase::RepeatedlyFailingLoop,
            format!(
                "ticket failed {} consecutive steps, exceeding the threshold of {threshold}",
                ticket.consecutive_failures
            ),
        )
        .with_evidence(evidence),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{ActionOutcome, Actor, ActorRole};
    use crate::test_support::{
        failing_suite, passing_results, passing_suite, proposed_ticket, verifying_ticket,
    };
    use crate::ticket::TestResults;

    fn human() -> Actor {
        Actor::human("bob")
    }

    /// Each of the eight cases moves the ticket to blocked with the case and
    /// reason recorded, preserving the status to resume into.
    #[test]
    fn escalation_case_1_proposal_approval_blocks_ticket() {
        let mut ticket = proposed_ticket();
        let escalation = proposal_awaiting_approval(&ticket).expect("detector fires");
        let events = escalate(&mut ticket, escalation, Actor::system()).unwrap();
        assert_blocked(
            &ticket,
            EscalationCase::ProposalApproval,
            Status::Proposed,
            &events,
        );
    }

    #[test]
    fn escalation_case_2_initial_architecture_blocks_ticket() {
        let mut ticket = verifying_ticket();
        let events = escalate(
            &mut ticket,
            Escalation::new(
                EscalationCase::InitialArchitecture,
                "initial solution architecture needs a human decision",
            ),
            Actor::agent(ActorRole::Planner, "planner-session"),
        )
        .unwrap();
        assert_blocked(
            &ticket,
            EscalationCase::InitialArchitecture,
            Status::Verifying,
            &events,
        );
    }

    #[test]
    fn escalation_case_3_high_risk_architecture_change_blocks_ticket() {
        let mut ticket = verifying_ticket();
        let events = escalate(
            &mut ticket,
            Escalation::new(
                EscalationCase::HighRiskArchitectureChange,
                "swap would touch the persistence boundary",
            ),
            Actor::agent(ActorRole::Planner, "planner-session"),
        )
        .unwrap();
        assert_blocked(
            &ticket,
            EscalationCase::HighRiskArchitectureChange,
            Status::Verifying,
            &events,
        );
    }

    #[test]
    fn escalation_case_4_repeatedly_failing_loop_blocks_ticket() {
        let mut ticket = verifying_ticket();
        for attempt in 0..(DEFAULT_FAILURE_THRESHOLD + 1) {
            record_failure(
                &mut ticket,
                format!("implementer attempt {attempt} crashed"),
                vec![format!("session:impl-{attempt}")],
                Actor::agent(ActorRole::Implementer, "impl-session"),
            )
            .unwrap();
            if let Some(escalation) = failure_loop(&ticket, DEFAULT_FAILURE_THRESHOLD) {
                let events = escalate(&mut ticket, escalation, Actor::system()).unwrap();
                assert_blocked(
                    &ticket,
                    EscalationCase::RepeatedlyFailingLoop,
                    Status::Verifying,
                    &events,
                );
                assert_eq!(
                    ticket.blocked.as_ref().unwrap().evidence,
                    vec![
                        "session:impl-0",
                        "session:impl-1",
                        "session:impl-2",
                        "session:impl-3"
                    ]
                );
                return;
            }
        }
        panic!("failure loop never escalated");
    }

    #[test]
    fn escalation_case_5_failing_tests_blocks_ticket() {
        let mut ticket = verifying_ticket();
        ticket.attach_test_results(TestResults {
            unit: Some(passing_suite("12 passed")),
            integration: Some(failing_suite("2 failed", Some("run://42".to_string()))),
            host_e2e: None,
            e2e: None,
            residual_risk: None,
        });
        let escalation = failing_tests(&ticket).expect("detector fires");
        let events = escalate(
            &mut ticket,
            escalation,
            Actor::agent(ActorRole::Verifier, "verifier-session"),
        )
        .unwrap();
        assert_blocked(
            &ticket,
            EscalationCase::FailingTests,
            Status::Verifying,
            &events,
        );
        assert!(
            ticket
                .blocked
                .as_ref()
                .unwrap()
                .reason
                .contains("integration")
        );
        assert_eq!(ticket.blocked.as_ref().unwrap().evidence, vec!["run://42"]);
    }

    #[test]
    fn escalation_case_6_contradictory_requirements_blocks_ticket() {
        let mut ticket = verifying_ticket();
        let events = escalate(
            &mut ticket,
            Escalation::new(
                EscalationCase::ContradictoryRequirements,
                "conflicts with archived change drop-legacy-auth",
            )
            .with_evidence(vec![
                "current: add-login requires cookies".to_string(),
                "past: drop-legacy-auth removed cookies".to_string(),
            ]),
            Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        )
        .unwrap();
        assert_blocked(
            &ticket,
            EscalationCase::ContradictoryRequirements,
            Status::Verifying,
            &events,
        );
    }

    #[test]
    fn escalation_case_7_high_risk_pr_blocks_ticket() {
        let mut ticket = verifying_ticket();
        let events = escalate(
            &mut ticket,
            Escalation::new(
                EscalationCase::HighRiskPullRequest,
                "PR touches auth middleware",
            ),
            Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        )
        .unwrap();
        assert_blocked(
            &ticket,
            EscalationCase::HighRiskPullRequest,
            Status::Verifying,
            &events,
        );
    }

    #[test]
    fn escalation_case_8_high_risk_deployment_blocks_ticket() {
        let mut ticket = verifying_ticket();
        let events = escalate(
            &mut ticket,
            Escalation::new(
                EscalationCase::HighRiskDeployment,
                "prod schema migration pending",
            ),
            Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        )
        .unwrap();
        assert_blocked(
            &ticket,
            EscalationCase::HighRiskDeployment,
            Status::Verifying,
            &events,
        );
    }

    #[test]
    fn escalation_case_9_host_tool_installation_blocks_with_request() {
        let mut ticket = verifying_ticket();
        let request = HostToolInstallRequest {
            tool: "zip".to_string(),
            package_manager: "apt-get".to_string(),
            packages: vec!["zip".to_string()],
            install_command: "sudo apt-get install -y --no-install-recommends zip".to_string(),
            requires_approval: true,
            sudo_required: true,
            reason: None,
        };
        let escalation = Escalation::new(
            EscalationCase::HostToolInstallation,
            "host tool `zip` requires installation approval",
        )
        .with_host_tool(request.clone());
        let events = escalate(&mut ticket, escalation, Actor::system()).unwrap();
        assert_blocked(
            &ticket,
            EscalationCase::HostToolInstallation,
            Status::Verifying,
            &events,
        );
        assert_eq!(ticket.blocked.as_ref().unwrap().host_tool, Some(request));
        let json = serde_json::to_string(&ticket).unwrap();
        let decoded: Ticket = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.blocked, ticket.blocked);
    }

    #[test]
    fn host_tool_list_round_trips_and_legacy_block_decodes() {
        let mut ticket = verifying_ticket();
        let zip_plan = HostToolInstallRequest {
            tool: "zip".to_string(),
            package_manager: "apt-get".to_string(),
            packages: vec!["zip".to_string()],
            install_command: "sudo apt-get install -y --no-install-recommends zip".to_string(),
            requires_approval: true,
            sudo_required: true,
            reason: None,
        };
        let planned = HostToolInstallItem::planned("zip", zip_plan);
        let manual = HostToolInstallItem::manual(
            "wasm-bindgen",
            "unsupported host tool `wasm-bindgen`: install it manually on the host PATH",
        );
        assert!(!planned.is_manual());
        assert!(manual.is_manual());
        let escalation = Escalation::new(
            EscalationCase::HostToolInstallation,
            "missing host tools require permission to install on the host",
        )
        .with_host_tools(vec![planned.clone(), manual.clone()]);
        escalate(&mut ticket, escalation, Actor::system()).unwrap();
        let blocked = ticket.blocked.as_ref().expect("block info");
        assert_eq!(blocked.host_tools, vec![planned, manual]);
        assert!(
            blocked.host_tool.is_none(),
            "a multi-item list does not masquerade as one legacy request"
        );
        let json = serde_json::to_string(&ticket).unwrap();
        let decoded: Ticket = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.blocked, ticket.blocked);

        // Older stored blocks carry only the single legacy request field.
        let single_plan = blocked.host_tools[0].plan.clone().expect("zip plan");
        let mut legacy_value = serde_json::to_value(blocked).unwrap();
        let object = legacy_value.as_object_mut().expect("block object");
        object.remove("host_tools");
        object.insert(
            "host_tool".to_string(),
            serde_json::to_value(single_plan).unwrap(),
        );
        let decoded_block: BlockInfo =
            serde_json::from_value(legacy_value).expect("legacy block decodes");
        assert!(decoded_block.host_tool.is_some());
        assert!(decoded_block.host_tools.is_empty());
    }

    fn assert_blocked(
        ticket: &Ticket,
        case: EscalationCase,
        prior: Status,
        events: &[DomainEvent],
    ) {
        assert_eq!(ticket.status, Status::Blocked);
        let blocked = ticket.blocked.as_ref().expect("block info");
        assert_eq!(blocked.case, case);
        assert!(!blocked.reason.is_empty());
        assert_eq!(blocked.prior_status, prior);
        assert!(
            events
                .iter()
                .any(|event| matches!(event.kind, EventKind::Escalated { .. }))
        );
        assert!(events.iter().any(|event| matches!(
            event.kind,
            EventKind::StatusChanged {
                to: Status::Blocked,
                ..
            }
        )));
        // Every escalation case carries the spec's human-facing label.
        assert!(!case.label().is_empty());
    }

    #[test]
    fn escalate_is_refused_when_already_blocked() {
        let mut ticket = verifying_ticket();
        escalate(
            &mut ticket,
            Escalation::new(EscalationCase::FailingTests, "first"),
            human(),
        )
        .unwrap();
        let error = escalate(
            &mut ticket,
            Escalation::new(EscalationCase::FailingTests, "second"),
            human(),
        )
        .expect_err("already blocked");
        assert!(matches!(error, TransitionError::InvalidState(_)));
    }

    #[test]
    fn escalate_is_refused_when_done() {
        let mut ticket = verifying_ticket();
        ticket.attach_test_results(passing_results(false));
        ticket.attach_intent_proof(crate::test_support::passing_intent_proof(
            crate::test_support::CHANGE_ID,
        ));
        ticket.record_lifecycle(crate::test_support::passing_lifecycle(
            crate::test_support::CHANGE_ID,
        ));
        crate::test_support::walk_to(&mut ticket, Status::PrivacyComplianceEngineer);
        crate::advance(
            &mut ticket,
            Status::Done,
            Actor::system(),
            &crate::gate::RuleBasedGateDecider,
        )
        .unwrap();
        let error = escalate(
            &mut ticket,
            Escalation::new(EscalationCase::HighRiskDeployment, "late"),
            human(),
        )
        .expect_err("done is terminal");
        assert!(matches!(error, TransitionError::InvalidState(_)));
    }

    #[test]
    fn proposal_approval_detector_fires_only_for_unapproved_proposals() {
        let mut ticket = proposed_ticket();
        let escalation = proposal_awaiting_approval(&ticket).expect("awaiting approval");
        assert_eq!(escalation.case, EscalationCase::ProposalApproval);
        assert!(escalation.reason.contains("awaits human approval"));
        assert!(escalation.evidence[0].contains("add-login"));

        ticket.approve_proposal("alice");
        assert!(proposal_awaiting_approval(&ticket).is_none());
    }

    #[test]
    fn failing_tests_detector_fires_only_in_verification() {
        let mut ticket = verifying_ticket();
        assert!(failing_tests(&ticket).is_none()); // no results yet

        ticket.attach_test_results(TestResults {
            unit: Some(failing_suite("1 failed", None)),
            integration: Some(failing_suite("2 failed", Some("run://7".to_string()))),
            host_e2e: None,
            e2e: None,
            residual_risk: None,
        });
        let escalation = failing_tests(&ticket).expect("failing suites");
        assert_eq!(escalation.case, EscalationCase::FailingTests);
        assert!(escalation.reason.contains("unit"));
        assert!(escalation.reason.contains("integration"));
        assert!(escalation.evidence.contains(&"run://7".to_string()));

        // Not in verification: no escalation from the detector.
        let mut implementing = crate::test_support::dor_ready_ticket();
        crate::advance(
            &mut implementing,
            Status::Ready,
            Actor::system(),
            &crate::gate::RuleBasedGateDecider,
        )
        .unwrap();
        crate::advance(
            &mut implementing,
            Status::Implementing,
            Actor::system(),
            &crate::gate::RuleBasedGateDecider,
        )
        .unwrap();
        implementing.attach_test_results(TestResults {
            unit: Some(failing_suite("1 failed", None)),
            integration: None,
            host_e2e: None,
            e2e: None,
            residual_risk: None,
        });
        assert!(failing_tests(&implementing).is_none());
    }

    #[test]
    fn failure_loop_detector_fires_only_past_the_threshold() {
        let mut ticket = verifying_ticket();
        for attempt in 0..DEFAULT_FAILURE_THRESHOLD {
            record_failure(&mut ticket, format!("fail {attempt}"), Vec::new(), human()).unwrap();
            assert!(
                failure_loop(&ticket, DEFAULT_FAILURE_THRESHOLD).is_none(),
                "no escalation at or below the threshold ({})",
                ticket.consecutive_failures
            );
        }
        record_failure(
            &mut ticket,
            "fail once more",
            vec!["session:impl-9".to_string()],
            human(),
        )
        .unwrap();
        let escalation = failure_loop(&ticket, DEFAULT_FAILURE_THRESHOLD).expect("past threshold");
        assert_eq!(escalation.case, EscalationCase::RepeatedlyFailingLoop);
        assert!(escalation.reason.contains("4 consecutive"));
        assert!(escalation.evidence.contains(&"session:impl-9".to_string()));
    }

    #[test]
    fn record_failure_increments_the_counter_and_keeps_history() {
        let mut ticket = verifying_ticket();
        for attempt in 0..3 {
            record_failure(
                &mut ticket,
                format!("failure {attempt}"),
                vec![format!("session:{attempt}")],
                Actor::agent(ActorRole::Implementer, "impl"),
            )
            .unwrap();
        }
        assert_eq!(ticket.consecutive_failures, 3);
        assert_eq!(ticket.failure_history.len(), 3);
        assert_eq!(ticket.failure_history[2].evidence, vec!["session:2"]);
        assert!(ticket.events.iter().any(|event| matches!(
            event.kind,
            EventKind::FailureRecorded {
                consecutive_failures: 3,
                ..
            }
        )));
    }

    #[test]
    fn record_failure_is_refused_on_blocked_or_done_tickets() {
        let mut ticket = verifying_ticket();
        escalate(
            &mut ticket,
            Escalation::new(EscalationCase::FailingTests, "x"),
            human(),
        )
        .unwrap();
        assert!(record_failure(&mut ticket, "y", Vec::new(), human()).is_err());

        let mut done = verifying_ticket();
        done.attach_test_results(passing_results(false));
        done.attach_intent_proof(crate::test_support::passing_intent_proof(
            crate::test_support::CHANGE_ID,
        ));
        done.record_lifecycle(crate::test_support::passing_lifecycle(
            crate::test_support::CHANGE_ID,
        ));
        crate::test_support::walk_to(&mut done, Status::PrivacyComplianceEngineer);
        crate::advance(
            &mut done,
            Status::Done,
            Actor::system(),
            &crate::gate::RuleBasedGateDecider,
        )
        .unwrap();
        assert!(record_failure(&mut done, "y", Vec::new(), human()).is_err());
    }

    #[test]
    fn human_resume_returns_to_prior_status_and_resets_the_failure_counter() {
        let mut ticket = verifying_ticket();
        for attempt in 0..5 {
            record_failure(
                &mut ticket,
                format!("failure {attempt}"),
                Vec::new(),
                human(),
            )
            .unwrap();
        }
        let escalation = failure_loop(&ticket, DEFAULT_FAILURE_THRESHOLD).unwrap();
        let events = escalate(&mut ticket, escalation, Actor::system()).unwrap();
        assert!(matches!(
            events[0].kind,
            EventKind::Escalated {
                case: EscalationCase::RepeatedlyFailingLoop,
                ..
            }
        ));

        let events = resume(&mut ticket, Actor::human("carol")).expect("human resume");
        assert_eq!(ticket.status, Status::Verifying); // prior status
        assert!(ticket.blocked.is_none());
        assert_eq!(ticket.consecutive_failures, 0); // counter reset
        assert_eq!(ticket.failure_history.len(), 5); // history kept for audit
        assert!(matches!(
            events[0].kind,
            EventKind::EscalationResolved {
                case: EscalationCase::RepeatedlyFailingLoop,
                resumed_to: Status::Verifying
            }
        ));
        assert!(matches!(
            events[1].kind,
            EventKind::StatusChanged {
                from: Status::Blocked,
                to: Status::Verifying
            }
        ));
        // The reset is visible in the audit trail as an escalation_resolved event.
        assert!(
            ticket
                .events
                .iter()
                .any(|event| event.kind.name() == "escalation_resolved")
        );
    }

    #[test]
    fn resume_is_refused_when_not_blocked() {
        let mut ticket = verifying_ticket();
        let error = resume(&mut ticket, Actor::human("carol")).expect_err("not blocked");
        assert!(matches!(error, TransitionError::InvalidState(_)));
    }

    #[test]
    fn agent_actions_are_auditable_per_ticket() {
        let mut ticket = verifying_ticket();
        ticket.record_agent_action(
            Actor::agent(ActorRole::Verifier, "v-session"),
            "run test suites",
            ActionOutcome::Failed,
        );
        let activity: Vec<&DomainEvent> = ticket.agent_activity().collect();
        assert_eq!(activity.len(), 1);
        assert_eq!(activity[0].actor.role, ActorRole::Verifier);
        assert_eq!(activity[0].actor.name, "v-session");
        assert!(
            matches!(activity[0].kind, EventKind::AgentAction { ref action, outcome: ActionOutcome::Failed } if action == "run test suites")
        );
    }
}
