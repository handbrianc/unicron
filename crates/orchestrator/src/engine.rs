//! Escalation engine (task 6.3): turns role outcomes into the core domain's
//! blocked transitions (design D6/D9; agent-orchestration spec).
//!
//! Three escalation paths, all flowing through `core::escalation::escalate` —
//! the state machine's sanctioned path to `blocked` (`machine::advance`
//! refuses `blocked` targets, so the engine never bypasses the domain):
//!
//! 1. **Repeatedly-failing loop** (case 4): every failed step bumps the
//!    ticket's consecutive-failure counter; exceeding the threshold escalates
//!    with the failure summary and the failing sessions as evidence.
//! 2. **Failing tests** (case 5): the verifier reports failing suites
//!    (verdict), or failing suite results are recorded on the ticket during
//!    verification (detector) — either escalates instead of retrying.
//! 3. **Contradictory requirements** (case 6): the gatekeeper's verdict
//!    reports a conflict between current and past requirements.
//!
//! The threshold defaults to core's [`DEFAULT_FAILURE_THRESHOLD`] and is
//! overridable via the `[orchestration]` `failure_threshold` config field.

use unicron_core::{
    Actor, BestPracticesAudit, DEFAULT_FAILURE_THRESHOLD, DomainEvent, Escalation, EscalationCase,
    HostToolInstallItem, HostToolInstallRequest, Ticket, TransitionError, escalate, failing_tests,
    failure_loop, record_failure,
};

/// What a role's step produced — the input to the escalation engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleOutcome {
    /// The OpenCode session that produced the outcome; `None` when no
    /// session could be opened at all.
    pub session_id: Option<String>,
    pub kind: OutcomeKind,
    /// Whether the failing outcome came from an explicit agent-authored
    /// `unicron-verdict: failed:` verdict line. Runtime/gateway errors,
    /// protocol failures (missing/malformed verdicts), and synthesized
    /// failures leave this `false`, preserving failure provenance so callers
    /// can distinguish an agent's review refusal from an infrastructure or
    /// protocol failure.
    pub agent_reported_failure: bool,
    /// The OpenSpec change the step names as its drafted product: the
    /// planner's verdict line carries it, or the runner resolved it from
    /// the ticket's link or the factory's on-disk diff. The runner attaches
    /// it to the ticket before the advance attempt (honest-step-completion
    /// D3/D4/D5). `None` for every other role and outcome.
    pub change_id: Option<String>,
    /// Structured bestpractices selection/attestation audit for the step
    /// (audit-factory-runs design D4). Existing constructors leave it `None`;
    /// the runner attaches the completed record via [`Self::with_audit`].
    pub audit: Option<BestPracticesAudit>,
}

/// The kind of outcome a role's step had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutcomeKind {
    /// The step ran to completion with no failure reported.
    Completed,
    /// The agent judged the ticket not needed for its role and skipped the
    /// role work without modifying files (design D3).
    Skipped { reason: String },
    /// The step failed: a session/gateway error or an agent-reported failure.
    Failed {
        summary: String,
        evidence: Vec<String>,
    },
    /// The verifier reports failing test suites (case "failing tests").
    FailingTests {
        summary: String,
        /// Links to the failing output runs.
        output_refs: Vec<String>,
    },
    /// The gatekeeper reports contradictory requirements.
    ContradictoryRequirements {
        reason: String,
        evidence: Vec<String>,
    },
    /// One or more required host tools are missing and their installation
    /// requires human approval, sudo credentials, or manual action on the host.
    HostToolMissing { tools: Vec<HostToolInstallItem> },
    /// A previously missing host tool is now available; the role step can be
    /// retried at the same status.
    HostToolReady { tool: String },
}

impl RoleOutcome {
    pub fn completed(session_id: impl Into<String>) -> Self {
        Self {
            session_id: Some(session_id.into()),
            kind: OutcomeKind::Completed,
            agent_reported_failure: false,
            change_id: None,
            audit: None,
        }
    }

    /// A skipped role step: the agent reported the ticket not needed for its
    /// role, stating why, and performed no role work.
    pub fn skipped(session_id: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            session_id: Some(session_id.into()),
            kind: OutcomeKind::Skipped {
                reason: reason.into(),
            },
            agent_reported_failure: false,
            change_id: None,
            audit: None,
        }
    }

    /// A completed planner step that named the OpenSpec change it drafted
    /// (the verdict line's id, or the runner's on-disk resolution).
    pub fn completed_with_change(session_id: impl Into<String>, change_id: String) -> Self {
        Self {
            session_id: Some(session_id.into()),
            kind: OutcomeKind::Completed,
            agent_reported_failure: false,
            change_id: Some(change_id),
            audit: None,
        }
    }

    pub fn failed(
        session_id: Option<String>,
        summary: impl Into<String>,
        evidence: Vec<String>,
    ) -> Self {
        Self {
            session_id,
            kind: OutcomeKind::Failed {
                summary: summary.into(),
                evidence,
            },
            agent_reported_failure: false,
            change_id: None,
            audit: None,
        }
    }

    /// A failed step whose failure came from an explicit agent-authored
    /// `unicron-verdict: failed:` verdict line (not a runtime or protocol
    /// failure synthesized by the runner).
    pub fn agent_failed(
        session_id: Option<String>,
        summary: impl Into<String>,
        evidence: Vec<String>,
    ) -> Self {
        Self::failed(session_id, summary, evidence).with_agent_reported_failure()
    }

    /// Mark a failed outcome as an explicit agent-reported failure. Used only
    /// when the verdict parser actually read an agent's `failed:` line.
    pub fn with_agent_reported_failure(mut self) -> Self {
        self.agent_reported_failure = true;
        self
    }

    pub fn failing_tests(
        session_id: impl Into<String>,
        summary: impl Into<String>,
        output_refs: Vec<String>,
    ) -> Self {
        Self {
            session_id: Some(session_id.into()),
            kind: OutcomeKind::FailingTests {
                summary: summary.into(),
                output_refs,
            },
            agent_reported_failure: false,
            change_id: None,
            audit: None,
        }
    }

    pub fn contradictory_requirements(
        session_id: impl Into<String>,
        reason: impl Into<String>,
        evidence: Vec<String>,
    ) -> Self {
        Self {
            session_id: Some(session_id.into()),
            kind: OutcomeKind::ContradictoryRequirements {
                reason: reason.into(),
                evidence,
            },
            agent_reported_failure: false,
            change_id: None,
            audit: None,
        }
    }

    /// A missing host tool whose installation requires human approval.
    pub fn host_tool_missing(
        session_id: impl Into<String>,
        tool: String,
        request: HostToolInstallRequest,
    ) -> Self {
        Self::host_tools_missing(
            session_id,
            vec![HostToolInstallItem::planned(tool, request)],
        )
    }

    /// One or more identified missing host tools requiring approval, sudo
    /// credentials, or manual installation on the host.
    pub fn host_tools_missing(
        session_id: impl Into<String>,
        tools: Vec<HostToolInstallItem>,
    ) -> Self {
        Self {
            session_id: Some(session_id.into()),
            kind: OutcomeKind::HostToolMissing { tools },
            agent_reported_failure: false,
            change_id: None,
            audit: None,
        }
    }

    /// A previously missing host tool is now available on the host.
    pub fn host_tool_ready(session_id: impl Into<String>, tool: String) -> Self {
        Self {
            session_id: Some(session_id.into()),
            kind: OutcomeKind::HostToolReady { tool },
            agent_reported_failure: false,
            change_id: None,
            audit: None,
        }
    }

    /// Attach the completed bestpractices audit record to this outcome.
    pub fn with_audit(mut self, audit: BestPracticesAudit) -> Self {
        self.audit = Some(audit);
        self
    }

    /// The session link attached to escalations as evidence (spec: "failure
    /// history and session links attached").
    fn session_evidence(&self) -> Vec<String> {
        match &self.session_id {
            Some(session) => vec![format!("session:{session}")],
            None => Vec::new(),
        }
    }
}

/// Applies escalation rules to role outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EscalationEngine {
    /// Consecutive step failures after which the repeatedly-failing-loop
    /// escalation fires.
    pub failure_threshold: u32,
}

impl Default for EscalationEngine {
    fn default() -> Self {
        Self {
            failure_threshold: DEFAULT_FAILURE_THRESHOLD,
        }
    }
}

impl EscalationEngine {
    pub fn new(failure_threshold: u32) -> Self {
        Self { failure_threshold }
    }

    /// Applies the outcome to the ticket, returning the events the engine
    /// appended (failure records and blocked transitions). Blocked
    /// transitions go through [`escalate`]; a refused application (e.g. the
    /// ticket was blocked concurrently) surfaces as the domain's
    /// [`TransitionError`].
    pub fn apply(
        &self,
        ticket: &mut Ticket,
        outcome: &RoleOutcome,
        actor: Actor,
    ) -> Result<Vec<DomainEvent>, TransitionError> {
        match &outcome.kind {
            OutcomeKind::Completed => {
                // Failing suites recorded on the ticket during verification
                // escalate even when the verification step itself ran; the
                // session link goes with it (spec: evidence attached).
                if let Some(mut escalation) = failing_tests(ticket) {
                    let mut evidence = escalation.evidence.clone();
                    evidence.extend(outcome.session_evidence());
                    escalation.evidence = evidence;
                    return escalate(ticket, escalation, actor);
                }
                Ok(Vec::new())
            }
            OutcomeKind::Skipped { .. } => Ok(Vec::new()),
            OutcomeKind::Failed { summary, evidence } => {
                let mut evidence = evidence.clone();
                evidence.extend(outcome.session_evidence());
                let failure = record_failure(ticket, summary, evidence, actor)?;
                if let Some(escalation) = failure_loop(ticket, self.failure_threshold) {
                    let mut events = vec![failure];
                    // The engine (the factory, not the agent) escalates.
                    events.extend(escalate(ticket, escalation, Actor::system())?);
                    return Ok(events);
                }
                Ok(vec![failure])
            }
            OutcomeKind::FailingTests {
                summary,
                output_refs,
            } => {
                let mut evidence = output_refs.clone();
                evidence.extend(outcome.session_evidence());
                let escalation =
                    Escalation::new(EscalationCase::FailingTests, summary).with_evidence(evidence);
                escalate(ticket, escalation, actor)
            }
            OutcomeKind::ContradictoryRequirements { reason, evidence } => {
                let mut evidence = evidence.clone();
                evidence.extend(outcome.session_evidence());
                let escalation = Escalation::new(EscalationCase::ContradictoryRequirements, reason)
                    .with_evidence(evidence);
                escalate(ticket, escalation, actor)
            }
            OutcomeKind::HostToolMissing { tools } => {
                let mut evidence = Vec::new();
                let mut summaries = Vec::new();
                for item in tools {
                    evidence.push(format!("host-tool:{}", item.tool));
                    if let Some(plan) = &item.plan {
                        evidence.push(format!("install-command:{}", plan.install_command));
                        summaries.push(format!(
                            "`{}` (install: {})",
                            item.tool, plan.install_command
                        ));
                    } else {
                        let guidance = item
                            .manual_guidance
                            .as_deref()
                            .unwrap_or("manual installation requires operator action on the host");
                        evidence.push(format!("manual-install:{}: {guidance}", item.tool));
                        summaries.push(format!("`{}` (manual install: {guidance})", item.tool));
                    }
                }
                evidence.extend(outcome.session_evidence());
                let escalation = Escalation::new(
                    EscalationCase::HostToolInstallation,
                    format!(
                        "missing host tools require permission to install on the host: {}",
                        summaries.join("; ")
                    ),
                )
                .with_host_tools(tools.clone())
                .with_evidence(evidence);
                escalate(ticket, escalation, actor)
            }
            OutcomeKind::HostToolReady { .. } => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicron_core::{ActorRole, RuleBasedGateDecider, Status, TestResults, Ticket, advance};

    fn verifying_ticket() -> Ticket {
        let mut ticket = Ticket::for_openspec_change(
            "Ship login",
            "add-login",
            "INVEST: add cookie-based login as one deliverable",
        );
        ticket.approve_proposal("alice");
        ticket.record_atomicity(
            true,
            "one independently deliverable outcome",
            Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
        );
        ticket.write_current_state_doc("current state: auth is ad hoc");
        ticket
            .attach_verification_plan(unicron_core::test_support::passing_verification_plan(false));
        ticket.attach_environment_preflight(unicron_core::test_support::passing_preflight());
        while ticket.status != Status::Verifying {
            let next = ticket.status.next_status().expect("reaches verifying");
            advance(&mut ticket, next, Actor::system(), &RuleBasedGateDecider).unwrap();
        }
        ticket
    }

    fn failing_suite(summary: &str) -> unicron_core::SuiteResult {
        unicron_core::SuiteResult {
            passed: false,
            summary: summary.to_string(),
            output_ref: Some("openspec/changes/add-login/evidence/failure.log".to_string()),
            status: unicron_core::SuiteStatus::Executed,
            evidence: vec!["tests/verification.rs".to_string()],
            residual_risk: None,
            browser_engine: None,
            browser_runner_evidence: None,
        }
    }

    fn passing_suite(summary: &str) -> unicron_core::SuiteResult {
        unicron_core::SuiteResult {
            passed: true,
            summary: summary.to_string(),
            output_ref: Some("openspec/changes/add-login/evidence/verification.log".to_string()),
            status: unicron_core::SuiteStatus::Executed,
            evidence: vec!["tests/verification.rs".to_string()],
            residual_risk: None,
            browser_engine: None,
            browser_runner_evidence: None,
        }
    }

    #[test]
    fn completed_outcomes_escalate_nothing() {
        let mut ticket = verifying_ticket();
        let engine = EscalationEngine::default();
        let events = engine
            .apply(&mut ticket, &RoleOutcome::completed("impl-1"), impler())
            .expect("no escalation");
        assert!(events.is_empty());
        assert_eq!(ticket.status, Status::Verifying);
        assert_eq!(ticket.consecutive_failures, 0);
    }

    #[test]
    fn skipped_outcomes_are_non_failures_and_never_escalate() {
        let mut ticket = verifying_ticket();
        let engine = EscalationEngine::new(1);
        let events = engine
            .apply(
                &mut ticket,
                &RoleOutcome::skipped("impl-1", "no UI surface changed"),
                impler(),
            )
            .expect("skipped is not a failure");
        assert!(events.is_empty());
        assert_eq!(ticket.status, Status::Verifying);
        assert_eq!(ticket.consecutive_failures, 0);
        assert!(ticket.failure_history.is_empty());
        assert!(ticket.blocked.is_none());
    }

    #[test]
    fn host_tool_missing_escalates_for_installation_approval() {
        let mut ticket = verifying_ticket();
        let request = HostToolInstallRequest {
            tool: "zip".to_string(),
            package_manager: "apt".to_string(),
            packages: vec!["zip".to_string()],
            install_command: "sudo apt-get install -y zip".to_string(),
            requires_approval: true,
            sudo_required: true,
            reason: Some("implementer needs zip to package the release".to_string()),
        };
        let engine = EscalationEngine::default();
        let events = engine
            .apply(
                &mut ticket,
                &RoleOutcome::host_tool_missing("impl-1", "zip".to_string(), request.clone()),
                impler(),
            )
            .expect("host tool installation escalation");
        assert_eq!(ticket.status, Status::Blocked);
        let blocked = ticket.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::HostToolInstallation);
        assert!(blocked.reason.contains("`zip`"));
        assert!(blocked.reason.contains(&request.install_command));
        assert_eq!(blocked.host_tool, Some(request.clone()));
        assert_eq!(
            blocked.host_tools,
            vec![HostToolInstallItem::planned(
                "zip".to_string(),
                request.clone()
            )]
        );
        assert_eq!(blocked.prior_status, Status::Verifying);
        assert_eq!(
            blocked.evidence,
            vec![
                "host-tool:zip".to_string(),
                format!("install-command:{}", request.install_command),
                "session:impl-1".to_string(),
            ]
        );
        assert!(events.iter().any(|event| matches!(
            event.kind,
            unicron_core::EventKind::Escalated {
                case: EscalationCase::HostToolInstallation,
                ..
            }
        )));
    }

    #[test]
    fn host_tool_missing_batches_planned_and_manual_items() {
        let mut ticket = verifying_ticket();
        let zip = HostToolInstallRequest {
            tool: "zip".to_string(),
            package_manager: "apt".to_string(),
            packages: vec!["zip".to_string()],
            install_command: "sudo apt-get install -y zip".to_string(),
            requires_approval: true,
            sudo_required: true,
            reason: Some("implementer needs zip to package the release".to_string()),
        };
        let tar = HostToolInstallRequest {
            tool: "tar".to_string(),
            package_manager: "apt".to_string(),
            packages: vec!["tar".to_string()],
            install_command: "sudo apt-get install -y tar".to_string(),
            requires_approval: true,
            sudo_required: true,
            reason: Some("implementer needs tar to package the release".to_string()),
        };
        let items = vec![
            HostToolInstallItem::planned("zip".to_string(), zip.clone()),
            HostToolInstallItem::manual(
                "mytool".to_string(),
                "install mytool manually on the host PATH",
            ),
            HostToolInstallItem::planned("tar".to_string(), tar.clone()),
        ];
        let engine = EscalationEngine::default();
        let events = engine
            .apply(
                &mut ticket,
                &RoleOutcome::host_tools_missing("impl-1", items.clone()),
                impler(),
            )
            .expect("batched host tool installation escalation");
        assert_eq!(ticket.status, Status::Blocked);
        let blocked = ticket.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::HostToolInstallation);
        assert_eq!(
            blocked.host_tool, None,
            "multiple tools never populate legacy host_tool"
        );
        assert_eq!(blocked.host_tools, items);
        assert_eq!(blocked.prior_status, Status::Verifying);
        assert!(
            blocked
                .reason
                .contains("missing host tools require permission to install on the host")
        );
        for expected in [
            "`zip` (install: sudo apt-get install -y zip)",
            "`mytool` (manual install: install mytool manually on the host PATH)",
            "`tar` (install: sudo apt-get install -y tar)",
        ] {
            assert!(blocked.reason.contains(expected), "{}", blocked.reason);
        }
        assert_eq!(
            blocked.evidence,
            vec![
                "host-tool:zip".to_string(),
                format!("install-command:{}", zip.install_command),
                "host-tool:mytool".to_string(),
                "manual-install:mytool: install mytool manually on the host PATH".to_string(),
                "host-tool:tar".to_string(),
                format!("install-command:{}", tar.install_command),
                "session:impl-1".to_string(),
            ]
        );
        assert!(events.iter().any(|event| matches!(
            event.kind,
            unicron_core::EventKind::Escalated {
                case: EscalationCase::HostToolInstallation,
                ..
            }
        )));
    }

    #[test]
    fn single_manual_host_tool_item_does_not_populate_legacy_request() {
        let mut ticket = verifying_ticket();
        let guidance = "install mytool manually on the host PATH";
        let items = vec![HostToolInstallItem::manual("mytool", guidance)];
        let engine = EscalationEngine::default();
        engine
            .apply(
                &mut ticket,
                &RoleOutcome::host_tools_missing("impl-1", items.clone()),
                impler(),
            )
            .expect("manual host tool escalation");
        assert_eq!(ticket.status, Status::Blocked);
        let blocked = ticket.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::HostToolInstallation);
        assert_eq!(blocked.host_tool, None);
        assert_eq!(blocked.host_tools, items);
        assert!(
            blocked
                .reason
                .contains(&format!("`mytool` (manual install: {guidance})")),
            "{}",
            blocked.reason
        );
        assert_eq!(
            blocked.evidence,
            vec![
                "host-tool:mytool".to_string(),
                format!("manual-install:mytool: {guidance}"),
                "session:impl-1".to_string(),
            ]
        );
    }

    #[test]
    fn host_tool_ready_is_a_non_failure_with_no_status_change() {
        let mut ticket = verifying_ticket();
        let engine = EscalationEngine::new(1);
        let events = engine
            .apply(
                &mut ticket,
                &RoleOutcome::host_tool_ready("impl-1", "zip".to_string()),
                impler(),
            )
            .expect("host tool ready is not a failure");
        assert!(events.is_empty());
        assert_eq!(ticket.status, Status::Verifying);
        assert_eq!(ticket.consecutive_failures, 0);
        assert!(ticket.failure_history.is_empty());
        assert!(ticket.blocked.is_none());
    }

    #[test]
    fn failures_below_the_threshold_only_record_the_failure() {
        let mut ticket = verifying_ticket();
        let engine = EscalationEngine::new(3);
        for attempt in 0..3 {
            let events = engine
                .apply(
                    &mut ticket,
                    &RoleOutcome::failed(
                        Some(format!("impl-{attempt}")),
                        format!("attempt {attempt} crashed"),
                        Vec::new(),
                    ),
                    Actor::agent(ActorRole::Implementer, format!("impl-{attempt}")),
                )
                .expect("below threshold");
            assert_eq!(events.len(), 1);
            assert!(matches!(
                events[0].kind,
                unicron_core::EventKind::FailureRecorded { .. }
            ));
            assert_eq!(ticket.consecutive_failures, attempt + 1);
        }
        assert_eq!(ticket.status, Status::Verifying, "not escalated yet");
        assert!(!ticket.is_blocked());
    }

    #[test]
    fn exceeding_the_threshold_escalates_the_repeatedly_failing_loop() {
        let mut ticket = verifying_ticket();
        let engine = EscalationEngine::new(2);
        for attempt in 0..3 {
            engine
                .apply(
                    &mut ticket,
                    &RoleOutcome::failed(
                        Some(format!("impl-{attempt}")),
                        format!("attempt {attempt} crashed"),
                        Vec::new(),
                    ),
                    Actor::agent(ActorRole::Implementer, format!("impl-{attempt}")),
                )
                .expect("escalation path");
        }
        assert_eq!(ticket.status, Status::Blocked);
        let blocked = ticket.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::RepeatedlyFailingLoop);
        assert!(blocked.reason.contains("3 consecutive"));
        assert!(blocked.reason.contains("threshold of 2"));
        // The failing sessions are attached as evidence (spec: session links).
        assert_eq!(
            blocked.evidence,
            vec!["session:impl-0", "session:impl-1", "session:impl-2"]
        );
        assert_eq!(ticket.consecutive_failures, 3);
    }

    #[test]
    fn a_failing_tests_verdict_escalates_with_the_failing_output_linked() {
        let mut ticket = verifying_ticket();
        let engine = EscalationEngine::default();
        let events = engine
            .apply(
                &mut ticket,
                &RoleOutcome::failing_tests(
                    "verifier-1",
                    "integration suite fails on login",
                    vec!["run://42".to_string()],
                ),
                Actor::agent(ActorRole::Verifier, "verifier-1"),
            )
            .expect("escalation");
        assert_eq!(ticket.status, Status::Blocked);
        let blocked = ticket.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::FailingTests);
        assert!(blocked.reason.contains("integration suite fails"));
        assert_eq!(blocked.evidence, vec!["run://42", "session:verifier-1"]);
        assert!(events.iter().any(|event| matches!(
            event.kind,
            unicron_core::EventKind::Escalated {
                case: EscalationCase::FailingTests,
                ..
            }
        )));
    }

    #[test]
    fn failing_results_recorded_on_the_ticket_escalate_via_the_detector() {
        let mut ticket = verifying_ticket();
        ticket.attach_test_results(TestResults {
            unit: Some(passing_suite("12 passed")),
            integration: Some(failing_suite("2 failed")),
            host_e2e: None,
            e2e: None,
            residual_risk: None,
        });
        let engine = EscalationEngine::default();
        engine
            .apply(
                &mut ticket,
                &RoleOutcome::completed("verifier-1"),
                Actor::agent(ActorRole::Verifier, "verifier-1"),
            )
            .expect("detector escalation");
        assert_eq!(ticket.status, Status::Blocked);
        assert_eq!(
            ticket.blocked.as_ref().expect("blocked").case,
            EscalationCase::FailingTests
        );
        // The detector's evidence links the failing output; the engine adds
        // the session link on the verdict paths (spec: failure evidence).
        assert_eq!(
            ticket.blocked.as_ref().expect("blocked").evidence,
            vec![
                "openspec/changes/add-login/evidence/failure.log",
                "session:verifier-1"
            ]
        );
    }

    #[test]
    fn a_contradictory_requirements_verdict_escalates_with_the_conflict() {
        let mut ticket = verifying_ticket();
        let engine = EscalationEngine::default();
        engine
            .apply(
                &mut ticket,
                &RoleOutcome::contradictory_requirements(
                    "gatekeeper-1",
                    "conflicts with archived change drop-legacy-auth",
                    vec![
                        "current: add-login requires cookies".to_string(),
                        "past: drop-legacy-auth removed cookies".to_string(),
                    ],
                ),
                Actor::agent(ActorRole::Gatekeeper, "gatekeeper-1"),
            )
            .expect("escalation");
        assert_eq!(ticket.status, Status::Blocked);
        let blocked = ticket.blocked.as_ref().expect("blocked");
        assert_eq!(blocked.case, EscalationCase::ContradictoryRequirements);
        assert_eq!(blocked.evidence.len(), 3, "conflict + session link");
        assert!(
            blocked
                .evidence
                .contains(&"session:gatekeeper-1".to_string())
        );
    }

    #[test]
    fn a_failed_open_records_the_failure_without_a_session_link() {
        let mut ticket = verifying_ticket();
        let engine = EscalationEngine::default();
        let events = engine
            .apply(
                &mut ticket,
                &RoleOutcome::failed(None, "session gateway down", Vec::new()),
                Actor::agent(ActorRole::Implementer, "no-session"),
            )
            .expect("recorded");
        assert_eq!(events.len(), 1);
        assert_eq!(ticket.failure_history.len(), 1);
        assert!(
            ticket.failure_history[0].evidence.is_empty(),
            "no session to link"
        );
    }

    fn impler() -> Actor {
        Actor::agent(ActorRole::Implementer, "impl-1")
    }
}
