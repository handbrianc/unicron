//! Domain events and the audit trail (design D2 subject mapping, D8 audit).
//!
//! Every status change, gate decision, escalation, and agent action emits a
//! serializable [`DomainEvent`]. Events are self-contained payloads so a later
//! change can publish them verbatim on NATS subjects
//! `factory.ticket.<ticket_id>.<event>` (see [`DomainEvent::subject`]).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::audit::BestPracticesAudit;
use crate::escalation::EscalationCase;
use crate::gate::GateKind;
use crate::status::Status;
use crate::ticket::TicketId;

/// The subject prefix every factory subject shares (design D2): domain
/// events publish on `factory.ticket.<ticket_id>.<event>`, work triggers on
/// `factory.ticket.<ticket_id>.trigger.<role>`. One spelling for every
/// builder — [`DomainEvent::subject`], the queue's subject constructors, and
/// the server's subscription all concatenate from it.
pub const NATS_SUBJECT_PREFIX: &str = "factory.ticket.";

/// The display name of the factory's own system actor ([`Actor::system`]):
/// the audit trail's actor for events no agent or human drove.
pub const SYSTEM_ACTOR_NAME: &str = "unicron";

/// The role an actor plays in the factory (design D6 roles, plus humans).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorRole {
    Planner,
    Implementer,
    Verifier,
    Gatekeeper,
    UxResearcher,
    ProductDesigner,
    FrontendEngineer,
    DataEngineer,
    AiMlEngineer,
    PlatformEngineer,
    SecurityEngineer,
    TechnicalWriter,
    DevopsReleaseEngineer,
    SiteReliabilityEngineer,
    SupportEngineer,
    PrivacyComplianceEngineer,
    Human,
    System,
}

impl ActorRole {
    /// Every role, in definition order.
    pub const ALL: [ActorRole; 18] = [
        ActorRole::Planner,
        ActorRole::Implementer,
        ActorRole::Verifier,
        ActorRole::Gatekeeper,
        ActorRole::UxResearcher,
        ActorRole::ProductDesigner,
        ActorRole::FrontendEngineer,
        ActorRole::DataEngineer,
        ActorRole::AiMlEngineer,
        ActorRole::PlatformEngineer,
        ActorRole::SecurityEngineer,
        ActorRole::TechnicalWriter,
        ActorRole::DevopsReleaseEngineer,
        ActorRole::SiteReliabilityEngineer,
        ActorRole::SupportEngineer,
        ActorRole::PrivacyComplianceEngineer,
        ActorRole::Human,
        ActorRole::System,
    ];

    /// The role's serde (snake_case) spelling: the NATS subject segment, the
    /// OpenCode agent name, and the board's role slugs.
    pub fn as_str(&self) -> &'static str {
        match self {
            ActorRole::Planner => "planner",
            ActorRole::Implementer => "implementer",
            ActorRole::Verifier => "verifier",
            ActorRole::Gatekeeper => "gatekeeper",
            ActorRole::UxResearcher => "ux_researcher",
            ActorRole::ProductDesigner => "product_designer",
            ActorRole::FrontendEngineer => "frontend_engineer",
            ActorRole::DataEngineer => "data_engineer",
            ActorRole::AiMlEngineer => "ai_ml_engineer",
            ActorRole::PlatformEngineer => "platform_engineer",
            ActorRole::SecurityEngineer => "security_engineer",
            ActorRole::TechnicalWriter => "technical_writer",
            ActorRole::DevopsReleaseEngineer => "devops_release_engineer",
            ActorRole::SiteReliabilityEngineer => "site_reliability_engineer",
            ActorRole::SupportEngineer => "support_engineer",
            ActorRole::PrivacyComplianceEngineer => "privacy_compliance_engineer",
            ActorRole::Human => "human",
            ActorRole::System => "system",
        }
    }
}

impl std::fmt::Display for ActorRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error parsing an [`ActorRole`] from an unknown spelling.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown actor role: `{0}`")]
pub struct ParseActorRoleError(String);

impl std::str::FromStr for ActorRole {
    type Err = ParseActorRoleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        ActorRole::ALL
            .into_iter()
            .find(|role| role.as_str() == s)
            .ok_or_else(|| ParseActorRoleError(s.to_string()))
    }
}

/// Who performed an action: which agent role (or human/system) and a
/// display name such as a session id or a human username.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub role: ActorRole,
    pub name: String,
}

impl Actor {
    pub fn system() -> Self {
        Self {
            role: ActorRole::System,
            name: SYSTEM_ACTOR_NAME.to_string(),
        }
    }

    pub fn human(name: impl Into<String>) -> Self {
        Self {
            role: ActorRole::Human,
            name: name.into(),
        }
    }

    /// An agent acting through an OpenCode session (the name is the session
    /// id, so every invocation is traceable back to its transcript).
    pub fn agent(role: ActorRole, session: impl Into<String>) -> Self {
        Self {
            role,
            name: session.into(),
        }
    }
}

impl std::fmt::Display for Actor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.role, self.name)
    }
}

/// The result of an audited agent action ("which agent role acted, when, and
/// with what result" — agent-orchestration spec).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcome {
    Succeeded,
    Failed,
    Refused,
    Escalated,
    Skipped,
}

/// The payload of a domain event. Tagged with `event` so the serialized form
/// is self-contained: `{"event": "status_changed", "from": ..., "to": ...}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum EventKind {
    TicketCreated {
        title: String,
    },
    StatusChanged {
        from: Status,
        to: Status,
    },
    ProposalApproved {
        approved_by: String,
    },
    GateApproved {
        gate: GateKind,
    },
    GateFailed {
        gate: GateKind,
        unmet_criteria: Vec<String>,
    },
    Escalated {
        case: EscalationCase,
        reason: String,
        evidence: Vec<String>,
        from: Status,
    },
    EscalationResolved {
        case: EscalationCase,
        resumed_to: Status,
    },
    FailureRecorded {
        summary: String,
        consecutive_failures: u32,
    },
    AgentAction {
        action: String,
        outcome: ActionOutcome,
    },
    BestPracticesAudit {
        audit: BestPracticesAudit,
    },
}

impl EventKind {
    /// The event name used in the NATS subject
    /// `factory.ticket.<ticket_id>.<event>` (design D2).
    pub fn name(&self) -> &'static str {
        match self {
            EventKind::TicketCreated { .. } => "ticket_created",
            EventKind::StatusChanged { .. } => "status_changed",
            EventKind::ProposalApproved { .. } => "proposal_approved",
            EventKind::GateApproved { .. } => "gate_approved",
            EventKind::GateFailed { .. } => "gate_failed",
            EventKind::Escalated { .. } => "escalated",
            EventKind::EscalationResolved { .. } => "escalation_resolved",
            EventKind::FailureRecorded { .. } => "failure_recorded",
            EventKind::AgentAction { .. } => "agent_action",
            EventKind::BestPracticesAudit { .. } => "best_practices_audit",
        }
    }
}

/// A single audited occurrence on a ticket. `sequence` is a per-ticket,
/// gap-free, 1-based ordering so persistence and consumers can detect gaps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainEvent {
    pub sequence: u64,
    pub ticket_id: TicketId,
    pub at: DateTime<Utc>,
    pub actor: Actor,
    pub kind: EventKind,
}

impl DomainEvent {
    /// The NATS subject this event maps to (design D2):
    /// `factory.ticket.<ticket_id>.<event>`.
    pub fn subject(&self) -> String {
        format!(
            "{NATS_SUBJECT_PREFIX}{}.{}",
            self.ticket_id,
            self.kind.name()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::escalation::{Escalation, EscalationCase, escalate, record_failure, resume};
    use crate::machine::advance;
    use crate::status::Status;
    use crate::test_support::{passing_results, verifying_ticket, walk_to};
    use crate::ticket::Ticket;

    #[test]
    fn tickets_and_events_round_trip_through_json() {
        let mut ticket = verifying_ticket();
        record_failure(
            &mut ticket,
            "verifier crashed",
            vec!["session:v1".to_string()],
            Actor::agent(ActorRole::Verifier, "v1"),
        )
        .unwrap();
        let escalation = Escalation::new(EscalationCase::FailingTests, "required suites fail");
        escalate(&mut ticket, escalation, Actor::system()).unwrap();
        resume(&mut ticket, Actor::human("carol")).unwrap();
        ticket.record_agent_action(
            Actor::agent(ActorRole::Verifier, "v1"),
            "re-run test suites",
            ActionOutcome::Succeeded,
        );
        ticket.dashboard_facing = true;
        ticket.attach_test_results(passing_results(true));
        ticket.attach_intent_proof(crate::test_support::passing_intent_proof(
            crate::test_support::CHANGE_ID,
        ));
        ticket.record_lifecycle(crate::test_support::passing_lifecycle(
            crate::test_support::CHANGE_ID,
        ));
        walk_to(&mut ticket, Status::PrivacyComplianceEngineer);
        advance(
            &mut ticket,
            Status::Done,
            Actor::agent(ActorRole::PrivacyComplianceEngineer, "p1"),
            &crate::gate::RuleBasedGateDecider,
        )
        .unwrap();

        let json = serde_json::to_string(&ticket).unwrap();
        let back: Ticket = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ticket);

        // Every event is self-contained: it serializes and deserializes on
        // its own, which is what the NATS payload mapping needs.
        for event in &ticket.events {
            let encoded = serde_json::to_string(event).unwrap();
            let decoded: DomainEvent = serde_json::from_str(&encoded).unwrap();
            assert_eq!(&decoded, event);
        }
    }

    #[test]
    fn event_names_map_onto_the_nats_subject_scheme() {
        let mut ticket = Ticket::new("subject check");
        let event = ticket.emit(
            Actor::system(),
            EventKind::StatusChanged {
                from: Status::Idea,
                to: Status::UxResearcher,
            },
        );
        assert_eq!(event.kind.name(), "status_changed");
        assert_eq!(
            event.subject(),
            format!("factory.ticket.{}.status_changed", ticket.id)
        );

        let names = [
            EventKind::TicketCreated { title: "x".into() },
            EventKind::ProposalApproved {
                approved_by: "a".into(),
            },
            EventKind::GateApproved {
                gate: crate::gate::GateKind::DefinitionOfReady,
            },
            EventKind::GateFailed {
                gate: crate::gate::GateKind::DefinitionOfDone,
                unmet_criteria: vec![],
            },
            EventKind::Escalated {
                case: EscalationCase::FailingTests,
                reason: "r".into(),
                evidence: vec![],
                from: Status::Verifying,
            },
            EventKind::EscalationResolved {
                case: EscalationCase::FailingTests,
                resumed_to: Status::Verifying,
            },
            EventKind::FailureRecorded {
                summary: "s".into(),
                consecutive_failures: 1,
            },
            EventKind::AgentAction {
                action: "a".into(),
                outcome: ActionOutcome::Succeeded,
            },
            EventKind::BestPracticesAudit {
                audit: BestPracticesAudit::default(),
            },
        ];
        let expected = [
            "ticket_created",
            "proposal_approved",
            "gate_approved",
            "gate_failed",
            "escalated",
            "escalation_resolved",
            "failure_recorded",
            "agent_action",
            "best_practices_audit",
        ];
        for (kind, name) in names.iter().zip(expected) {
            assert_eq!(kind.name(), name);
        }
    }

    #[test]
    fn actor_roles_and_action_outcomes_use_their_snake_case_spellings() {
        let expected = [
            (ActorRole::Planner, "planner"),
            (ActorRole::Implementer, "implementer"),
            (ActorRole::Verifier, "verifier"),
            (ActorRole::Gatekeeper, "gatekeeper"),
            (ActorRole::UxResearcher, "ux_researcher"),
            (ActorRole::ProductDesigner, "product_designer"),
            (ActorRole::FrontendEngineer, "frontend_engineer"),
            (ActorRole::DataEngineer, "data_engineer"),
            (ActorRole::AiMlEngineer, "ai_ml_engineer"),
            (ActorRole::PlatformEngineer, "platform_engineer"),
            (ActorRole::SecurityEngineer, "security_engineer"),
            (ActorRole::TechnicalWriter, "technical_writer"),
            (ActorRole::DevopsReleaseEngineer, "devops_release_engineer"),
            (
                ActorRole::SiteReliabilityEngineer,
                "site_reliability_engineer",
            ),
            (ActorRole::SupportEngineer, "support_engineer"),
            (
                ActorRole::PrivacyComplianceEngineer,
                "privacy_compliance_engineer",
            ),
            (ActorRole::Human, "human"),
            (ActorRole::System, "system"),
        ];
        assert_eq!(ActorRole::ALL.len(), expected.len());
        assert_eq!(ActorRole::ALL.len(), 18);
        for (role, name) in expected {
            assert!(ActorRole::ALL.contains(&role));
            assert_eq!(role.as_str(), name);
            assert_eq!(role.to_string(), name);
            assert_eq!(name.parse::<ActorRole>().unwrap(), role);
            let json = serde_json::to_string(&role).unwrap();
            assert_eq!(json, format!("\"{name}\""));
            assert_eq!(serde_json::from_str::<ActorRole>(&json).unwrap(), role);
        }
        assert!(ActorRole::ALL.contains(&ActorRole::UxResearcher));
        assert!("manager".parse::<ActorRole>().is_err());

        let skipped = serde_json::to_string(&ActionOutcome::Skipped).unwrap();
        assert_eq!(skipped, "\"skipped\"");
        assert_eq!(
            serde_json::from_str::<ActionOutcome>(&skipped).unwrap(),
            ActionOutcome::Skipped
        );
    }
}
