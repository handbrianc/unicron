//! The pipeline state machine (design D7): a pure function over ticket state.
//!
//! [`advance`] is the only way to move a ticket along the pipeline. It
//! evaluates the gate for the transition (if any) through a
//! [`GateDecider`], records the gate result on the ticket, and either
//! advances (emitting a `status_changed` event) or refuses (emitting a
//! `gate_failed` event and returning the unmet criteria).
//!
//! Blocked is not a pipeline target: escalations use
//! [`crate::escalation::escalate`] and [`crate::escalation::resume`].

use crate::event::{Actor, DomainEvent, EventKind};
use crate::gate::{GateDecider, GateKind, GateResult};
use crate::status::Status;
use crate::ticket::Ticket;
use crate::time;

/// Why a transition was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransitionError {
    #[error("illegal ticket transition from {from} to {to}; allowed targets: {allowed:?}")]
    IllegalTransition {
        from: Status,
        to: Status,
        allowed: Vec<Status>,
    },
    #[error("{gate} refused: {unmet_criteria:?}")]
    GateRefused {
        gate: GateKind,
        unmet_criteria: Vec<String>,
    },
    #[error("{0}")]
    InvalidState(String),
}

/// The gate evaluated on the direct lifecycle transition `from -> to`, if any.
pub fn gate_for(from: Status, to: Status) -> Option<GateKind> {
    match (from, to) {
        (Status::Idea, Status::UxResearcher) => Some(GateKind::Proposal),
        (Status::Ready, Status::Implementing) => Some(GateKind::DefinitionOfReady),
        (Status::PrivacyComplianceEngineer, Status::Done) => Some(GateKind::DefinitionOfDone),
        _ => None,
    }
}

/// Attempt to move `ticket` from its current status to `to` along the
/// pipeline.
///
/// On success the new events are returned (and already appended to the
/// ticket's audit trail). On gate refusal the gate result — including the
/// unmet criteria — is still recorded on the ticket, so persist the ticket to
/// keep the refusal listed on it. Blocked transitions do not go through here:
/// use [`crate::escalation::escalate`] / [`crate::escalation::resume`].
pub fn advance(
    ticket: &mut Ticket,
    to: Status,
    actor: Actor,
    decider: &dyn GateDecider,
) -> Result<Vec<DomainEvent>, TransitionError> {
    let from = ticket.status;

    if to == Status::Blocked {
        return Err(TransitionError::IllegalTransition {
            from,
            to,
            allowed: Vec::new(),
        });
    }
    if !from.can_advance_to(to) {
        let allowed = if from == Status::Blocked {
            ticket
                .blocked
                .as_ref()
                .map(|blocked| vec![blocked.prior_status])
                .unwrap_or_default()
        } else {
            from.next_status().into_iter().collect()
        };
        return Err(TransitionError::IllegalTransition { from, to, allowed });
    }

    let mut events = Vec::new();

    if let Some(gate) = gate_for(from, to) {
        let verdict = decider.evaluate(gate, ticket);
        ticket.gate_results.push(GateResult {
            gate,
            approved: verdict.approved,
            unmet_criteria: verdict.unmet_criteria.clone(),
            decided_by: decider.name().to_string(),
            at: time::now(),
        });
        if verdict.approved {
            events.push(ticket.emit(actor.clone(), EventKind::GateApproved { gate }));
        } else {
            events.push(ticket.emit(
                actor,
                EventKind::GateFailed {
                    gate,
                    unmet_criteria: verdict.unmet_criteria.clone(),
                },
            ));
            return Err(TransitionError::GateRefused {
                gate,
                unmet_criteria: verdict.unmet_criteria,
            });
        }
    }

    ticket.status = to;
    events.push(ticket.emit(actor, EventKind::StatusChanged { from, to }));
    Ok(events)
}

/// Return a ticket from `verifying` to `implementing` for rework after an
/// agent-reported verifier failure. This is a deliberate backward transition
/// owned by the verification-failure routing path, not a generic pipeline
/// advance: it is allowed only from `verifying`, has no gate, and emits the
/// same status-change event shape so the board and trigger publication see
/// the new role status.
pub fn return_verification_for_rework(
    ticket: &mut Ticket,
    actor: Actor,
) -> Result<Vec<DomainEvent>, TransitionError> {
    let from = ticket.status;
    let to = Status::Implementing;
    if from != Status::Verifying {
        return Err(TransitionError::IllegalTransition {
            from,
            to,
            allowed: from.next_status().into_iter().collect(),
        });
    }
    ticket.status = to;
    Ok(vec![
        ticket.emit(actor, EventKind::StatusChanged { from, to }),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::escalation::Escalation;
    use crate::event::ActorRole;
    use crate::gate::RuleBasedGateDecider;
    use crate::test_support::{
        PROPOSAL_TEXT, dor_ready_ticket, fully_loaded_ticket, proposed_ticket,
    };
    use crate::ticket::Ticket;

    #[test]
    fn idea_advances_to_ux_researcher_with_a_linked_proposal() {
        let mut ticket = Ticket::new("raw idea");
        ticket.attach_openspec("add-login", PROPOSAL_TEXT, vec!["notes.md".to_string()]);
        let events = advance(
            &mut ticket,
            Status::UxResearcher,
            Actor::agent(ActorRole::Planner, "planner-session"),
            &RuleBasedGateDecider,
        )
        .expect("proposal gate passes");
        assert_eq!(ticket.status, Status::UxResearcher);
        assert!(matches!(
            events[0].kind,
            EventKind::GateApproved {
                gate: GateKind::Proposal
            }
        ));
        assert!(matches!(
            events[1].kind,
            EventKind::StatusChanged {
                from: Status::Idea,
                to: Status::UxResearcher
            }
        ));
    }

    #[test]
    fn idea_to_ux_researcher_refused_without_a_proposal_and_lists_the_criterion() {
        let mut ticket = Ticket::new("raw idea");
        let error = advance(
            &mut ticket,
            Status::UxResearcher,
            Actor::human("alice"),
            &RuleBasedGateDecider,
        )
        .expect_err("no proposal linked yet");
        match error {
            TransitionError::GateRefused {
                gate,
                unmet_criteria,
            } => {
                assert_eq!(gate, GateKind::Proposal);
                assert!(unmet_criteria[0].contains("links an OpenSpec change"));
            }
            other => panic!("expected gate refusal, got {other:?}"),
        }
        // The refusal is recorded on the ticket (and must be persisted by the caller).
        let recorded = ticket
            .latest_gate_result(GateKind::Proposal)
            .expect("recorded");
        assert!(!recorded.approved);
        assert_eq!(recorded.decided_by, "rule-engine");
        assert!(matches!(
            ticket.events.last().expect("event").kind,
            EventKind::GateFailed { .. }
        ));
        assert_eq!(ticket.status, Status::Idea);
    }

    #[test]
    fn proposed_advances_to_ready_without_a_gate() {
        let mut ticket = proposed_ticket();
        let events = advance(
            &mut ticket,
            Status::Ready,
            Actor::human("alice"),
            &RuleBasedGateDecider,
        )
        .expect("ungated");
        assert_eq!(ticket.status, Status::Ready);
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0].kind, EventKind::StatusChanged { .. }));
    }

    #[test]
    fn ready_advances_to_implementing_when_the_definition_of_ready_is_met() {
        let mut ticket = dor_ready_ticket();
        advance(
            &mut ticket,
            Status::Ready,
            Actor::human("alice"),
            &RuleBasedGateDecider,
        )
        .expect("ungated");
        let events = advance(
            &mut ticket,
            Status::Implementing,
            Actor::agent(ActorRole::Gatekeeper, "gatekeeper-session"),
            &RuleBasedGateDecider,
        )
        .expect("definition of ready is met");
        assert_eq!(ticket.status, Status::Implementing);
        assert!(matches!(
            events[0].kind,
            EventKind::GateApproved {
                gate: GateKind::DefinitionOfReady
            }
        ));
    }

    #[test]
    fn implementing_advances_to_frontend_engineer_without_a_gate() {
        let mut ticket = dor_ready_ticket();
        advance(
            &mut ticket,
            Status::Ready,
            Actor::human("alice"),
            &RuleBasedGateDecider,
        )
        .unwrap();
        advance(
            &mut ticket,
            Status::Implementing,
            Actor::agent(ActorRole::Implementer, "i"),
            &RuleBasedGateDecider,
        )
        .unwrap();
        advance(
            &mut ticket,
            Status::FrontendEngineer,
            Actor::agent(ActorRole::Implementer, "i"),
            &RuleBasedGateDecider,
        )
        .expect("ungated");
        assert_eq!(ticket.status, Status::FrontendEngineer);
    }

    /// Advance a fixture ticket along the lifecycle to `target`.
    fn walk(ticket: &mut Ticket, target: Status) {
        while ticket.status != target {
            let next = ticket.status.next_status().expect("reaches target");
            advance(ticket, next, Actor::system(), &RuleBasedGateDecider)
                .expect("fixture ticket satisfies every gate");
        }
    }

    #[test]
    fn privacy_compliance_engineer_advances_to_done_when_the_definition_of_done_is_met() {
        let mut ticket = fully_loaded_ticket();
        walk(&mut ticket, Status::PrivacyComplianceEngineer);
        let events = advance(
            &mut ticket,
            Status::Done,
            Actor::agent(ActorRole::PrivacyComplianceEngineer, "privacy-session"),
            &RuleBasedGateDecider,
        )
        .expect("definition of done is met");
        assert_eq!(ticket.status, Status::Done);
        assert!(matches!(
            events[0].kind,
            EventKind::GateApproved {
                gate: GateKind::DefinitionOfDone
            }
        ));
    }

    #[test]
    fn dor_refusal_lists_unmet_criteria_on_the_ticket() {
        let mut ticket = proposed_ticket();
        advance(
            &mut ticket,
            Status::Ready,
            Actor::human("alice"),
            &RuleBasedGateDecider,
        )
        .unwrap();
        let error = advance(
            &mut ticket,
            Status::Implementing,
            Actor::agent(ActorRole::Gatekeeper, "g"),
            &RuleBasedGateDecider,
        )
        .expect_err("definition of ready is unmet");
        match error {
            TransitionError::GateRefused {
                gate,
                unmet_criteria,
            } => {
                assert_eq!(gate, GateKind::DefinitionOfReady);
                assert_eq!(unmet_criteria.len(), 5);
            }
            other => panic!("expected gate refusal, got {other:?}"),
        }
        let recorded = ticket
            .latest_gate_result(GateKind::DefinitionOfReady)
            .expect("recorded on the ticket");
        assert!(!recorded.approved);
        assert_eq!(recorded.unmet_criteria.len(), 5);
        assert!(ticket.events.iter().any(|event| matches!(
            event.kind,
            EventKind::GateFailed {
                gate: GateKind::DefinitionOfReady,
                ..
            }
        )));
    }

    #[test]
    fn dod_refusal_keeps_the_ticket_in_privacy_compliance_engineer_and_records_the_criteria() {
        let mut ticket = fully_loaded_ticket();
        walk(&mut ticket, Status::PrivacyComplianceEngineer);
        ticket.test_results = None;
        let error = advance(
            &mut ticket,
            Status::Done,
            Actor::agent(ActorRole::PrivacyComplianceEngineer, "p"),
            &RuleBasedGateDecider,
        )
        .expect_err("no test results recorded");
        assert!(matches!(
            error,
            TransitionError::GateRefused {
                gate: GateKind::DefinitionOfDone,
                ..
            }
        ));
        assert_eq!(ticket.status, Status::PrivacyComplianceEngineer);
        assert_eq!(
            ticket
                .latest_gate_result(GateKind::DefinitionOfDone)
                .expect("recorded")
                .unmet_criteria
                .len(),
            2
        );
    }

    #[test]
    fn every_non_pipeline_transition_is_refused_with_allowed_targets_listed() {
        let legal_pairs: Vec<(Status, Status)> = Status::ALL
            .iter()
            .filter_map(|from| from.next_status().map(|to| (*from, to)))
            .collect();

        let lifecycle_reachable: Vec<Status> = {
            let mut statuses = vec![Status::Idea];
            let mut current = Status::Idea;
            while let Some(next) = current.next_status() {
                statuses.push(next);
                current = next;
            }
            statuses
        };

        for from in Status::ALL {
            for to in Status::ALL {
                let mut ticket = fully_loaded_ticket();
                if from == Status::Blocked {
                    let escalation = Escalation::new(
                        crate::EscalationCase::FailingTests,
                        "test fixture: blocked",
                    );
                    crate::escalate(&mut ticket, escalation, Actor::human("bob"))
                        .expect("fixture escalates");
                } else if lifecycle_reachable.contains(&from) {
                    // Walk the lifecycle up to `from`.
                    while ticket.status != from {
                        let Some(next) = ticket.status.next_status() else {
                            panic!(
                                "fixture walk stuck at {:?} heading for {from:?}",
                                ticket.status
                            );
                        };
                        advance(&mut ticket, next, Actor::system(), &RuleBasedGateDecider)
                            .expect("fixture ticket satisfies every gate");
                    }
                } else {
                    ticket.status = from;
                }

                let result = advance(&mut ticket, to, Actor::system(), &RuleBasedGateDecider);
                if legal_pairs.contains(&(from, to)) {
                    result.unwrap_or_else(|error| {
                        panic!("legal transition {from}->{to} refused: {error}")
                    });
                } else {
                    match result {
                        Err(TransitionError::IllegalTransition {
                            from: f,
                            to: t,
                            allowed,
                        }) => {
                            assert_eq!(f, from);
                            assert_eq!(t, to);
                            let expected_allowed: Vec<Status> =
                                from.next_status().into_iter().collect();
                            if from != Status::Blocked && to != Status::Blocked {
                                assert_eq!(allowed, expected_allowed, "from {from}");
                            }
                        }
                        other => panic!("expected illegal transition {from}->{to}, got {other:?}"),
                    }
                }
            }
        }
    }

    #[test]
    fn verifying_returns_to_implementing_for_rework() {
        let mut ticket = fully_loaded_ticket();
        walk(&mut ticket, Status::Verifying);
        let events = return_verification_for_rework(
            &mut ticket,
            Actor::agent(ActorRole::Verifier, "verifier-session"),
        )
        .expect("verifier-reported rework returns to implementing");
        assert_eq!(ticket.status, Status::Implementing);
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0].kind,
            EventKind::StatusChanged {
                from: Status::Verifying,
                to: Status::Implementing,
            }
        ));
    }

    #[test]
    fn return_for_rework_is_refused_outside_verifying() {
        let mut ticket = fully_loaded_ticket();
        walk(&mut ticket, Status::Implementing);
        let error = return_verification_for_rework(
            &mut ticket,
            Actor::agent(ActorRole::Verifier, "verifier-session"),
        )
        .expect_err("only verifying can return for rework");
        match error {
            TransitionError::IllegalTransition {
                from, to, allowed, ..
            } => {
                assert_eq!(from, Status::Implementing);
                assert_eq!(to, Status::Implementing);
                assert_eq!(allowed, vec![Status::FrontendEngineer]);
            }
            other => panic!("expected illegal transition, got {other:?}"),
        }
        assert_eq!(ticket.status, Status::Implementing);
    }

    #[test]
    fn advance_from_blocked_points_at_the_resume_path() {
        let mut ticket = fully_loaded_ticket();
        walk(&mut ticket, Status::Ready);
        crate::escalate(
            &mut ticket,
            Escalation::new(
                crate::EscalationCase::ContradictoryRequirements,
                "conflicts with shipped change",
            ),
            Actor::human("bob"),
        )
        .unwrap();
        let error = advance(
            &mut ticket,
            Status::Implementing,
            Actor::human("bob"),
            &RuleBasedGateDecider,
        )
        .expect_err("blocked tickets resume, they do not advance");
        match error {
            TransitionError::IllegalTransition { allowed, .. } => {
                assert_eq!(allowed, vec![Status::Ready]);
            }
            other => panic!("expected illegal transition, got {other:?}"),
        }
    }

    #[test]
    fn advance_into_blocked_is_refused_because_escalations_own_that_path() {
        let mut ticket = fully_loaded_ticket();
        let error = advance(
            &mut ticket,
            Status::Blocked,
            Actor::system(),
            &RuleBasedGateDecider,
        )
        .expect_err("use escalate()");
        assert!(matches!(error, TransitionError::IllegalTransition { .. }));
    }

    #[test]
    fn terminal_done_refuses_further_transitions() {
        let mut ticket = fully_loaded_ticket();
        while ticket.status != Status::Done {
            let next = ticket.status.next_status().expect("reaches done");
            advance(&mut ticket, next, Actor::system(), &RuleBasedGateDecider).unwrap();
        }
        let error = advance(
            &mut ticket,
            Status::Ready,
            Actor::human("alice"),
            &RuleBasedGateDecider,
        )
        .expect_err("done is terminal");
        assert!(matches!(
            error,
            TransitionError::IllegalTransition {
                from: Status::Done,
                ..
            }
        ));
    }

    #[test]
    fn events_record_the_actor_that_drove_the_transition() {
        let mut ticket = proposed_ticket();
        let events = advance(
            &mut ticket,
            Status::Ready,
            Actor::human("alice"),
            &RuleBasedGateDecider,
        )
        .unwrap();
        assert_eq!(events[0].actor, Actor::human("alice"));
        assert_eq!(events[0].sequence, 3); // ticket_created and the idea->ux_researcher entry are 1..2
        assert_eq!(
            events[0].subject(),
            format!("factory.ticket.{}.status_changed", ticket.id)
        );
    }
}
