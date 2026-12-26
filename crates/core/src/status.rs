//! Ticket status and the board lifecycle order.

use serde::{Deserialize, Serialize};

use crate::event::ActorRole;

/// The statuses a ticket occupies on the board, left to right, plus `Blocked`.
///
/// The board's nineteen statuses cover the nineteen job roles defined by the
/// bestpractices role-foundations volume (Volume 22), one status per role.
/// The assigned role is documented next to each status.
///
/// Lifecycle: `idea -> ux_researcher -> product_designer -> proposed -> ready
/// -> implementing -> frontend_engineer -> data_engineer -> ai_ml_engineer ->
/// platform_engineer -> security_engineer -> technical_writer -> verifying ->
/// devops_release_engineer -> site_reliability_engineer -> support_engineer ->
/// privacy_compliance_engineer -> done`. Every non-terminal, non-blocked
/// status has a governing default agent role and routes to its successor via
/// [`Status::next_status`]. `Blocked` holds tickets that need a human;
/// [`crate::escalation::resume`] returns the ticket to its prior status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Product Manager lane.
    Idea,
    /// UX Researcher lane.
    UxResearcher,
    /// Product Designer lane.
    ProductDesigner,
    /// Software Architect lane.
    Proposed,
    /// Delivery Manager lane.
    Ready,
    /// Software Engineer lane.
    Implementing,
    /// Frontend Engineer lane.
    FrontendEngineer,
    /// Data Engineer lane.
    DataEngineer,
    /// AI/ML Engineer lane.
    AiMlEngineer,
    /// Platform Engineer lane.
    PlatformEngineer,
    /// Security Engineer lane.
    SecurityEngineer,
    /// Technical Writer lane.
    TechnicalWriter,
    /// QA Engineer lane.
    Verifying,
    /// DevOps / Release Engineer lane.
    DevopsReleaseEngineer,
    /// Site Reliability Engineer lane.
    SiteReliabilityEngineer,
    /// Support Engineer lane.
    SupportEngineer,
    /// Privacy & Compliance Engineer lane.
    PrivacyComplianceEngineer,
    /// Head of Engineering / CTO lane (terminal completed state).
    Done,
    /// Engineering Manager / human escalation lane.
    Blocked,
}

impl Status {
    /// Every status, in board column order with `Blocked` last.
    pub const ALL: [Status; 19] = [
        Status::Idea,
        Status::UxResearcher,
        Status::ProductDesigner,
        Status::Proposed,
        Status::Ready,
        Status::Implementing,
        Status::FrontendEngineer,
        Status::DataEngineer,
        Status::AiMlEngineer,
        Status::PlatformEngineer,
        Status::SecurityEngineer,
        Status::TechnicalWriter,
        Status::Verifying,
        Status::DevopsReleaseEngineer,
        Status::SiteReliabilityEngineer,
        Status::SupportEngineer,
        Status::PrivacyComplianceEngineer,
        Status::Done,
        Status::Blocked,
    ];

    /// The next status in board lifecycle order, if any (`done` and `blocked`
    /// are terminal here).
    ///
    /// Follows [`Status::ALL`] while skipping `Blocked`, so every
    /// non-terminal, non-blocked status routes to the next lifecycle column.
    pub fn next_status(&self) -> Option<Status> {
        match self {
            Status::Idea => Some(Status::UxResearcher),
            Status::UxResearcher => Some(Status::ProductDesigner),
            Status::ProductDesigner => Some(Status::Proposed),
            Status::Proposed => Some(Status::Ready),
            Status::Ready => Some(Status::Implementing),
            Status::Implementing => Some(Status::FrontendEngineer),
            Status::FrontendEngineer => Some(Status::DataEngineer),
            Status::DataEngineer => Some(Status::AiMlEngineer),
            Status::AiMlEngineer => Some(Status::PlatformEngineer),
            Status::PlatformEngineer => Some(Status::SecurityEngineer),
            Status::SecurityEngineer => Some(Status::TechnicalWriter),
            Status::TechnicalWriter => Some(Status::Verifying),
            Status::Verifying => Some(Status::DevopsReleaseEngineer),
            Status::DevopsReleaseEngineer => Some(Status::SiteReliabilityEngineer),
            Status::SiteReliabilityEngineer => Some(Status::SupportEngineer),
            Status::SupportEngineer => Some(Status::PrivacyComplianceEngineer),
            Status::PrivacyComplianceEngineer => Some(Status::Done),
            Status::Done | Status::Blocked => None,
        }
    }

    /// Whether the direct lifecycle transition `self -> to` is allowed.
    ///
    /// Transitions into and out of `Blocked` go through the escalation path
    /// ([`crate::escalation::escalate`] / [`crate::escalation::resume`]),
    /// never through [`crate::machine::advance`].
    pub fn can_advance_to(&self, to: Status) -> bool {
        self.next_status() == Some(to)
    }

    /// The agent role invoked by default when a ticket enters this status.
    ///
    /// This is the factory's default configuration; the orchestrator may
    /// override it per deployment. `blocked` and `done` invoke no agent.
    pub fn default_role(&self) -> Option<ActorRole> {
        match self {
            Status::Idea => Some(ActorRole::Planner),
            Status::UxResearcher => Some(ActorRole::UxResearcher),
            Status::ProductDesigner => Some(ActorRole::ProductDesigner),
            Status::Proposed => Some(ActorRole::Gatekeeper),
            Status::Ready => Some(ActorRole::Implementer),
            Status::Implementing => Some(ActorRole::Implementer),
            Status::FrontendEngineer => Some(ActorRole::FrontendEngineer),
            Status::DataEngineer => Some(ActorRole::DataEngineer),
            Status::AiMlEngineer => Some(ActorRole::AiMlEngineer),
            Status::PlatformEngineer => Some(ActorRole::PlatformEngineer),
            Status::SecurityEngineer => Some(ActorRole::SecurityEngineer),
            Status::TechnicalWriter => Some(ActorRole::TechnicalWriter),
            Status::Verifying => Some(ActorRole::Verifier),
            Status::DevopsReleaseEngineer => Some(ActorRole::DevopsReleaseEngineer),
            Status::SiteReliabilityEngineer => Some(ActorRole::SiteReliabilityEngineer),
            Status::SupportEngineer => Some(ActorRole::SupportEngineer),
            Status::PrivacyComplianceEngineer => Some(ActorRole::PrivacyComplianceEngineer),
            Status::Done | Status::Blocked => None,
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Status::Idea => "idea",
            Status::UxResearcher => "ux_researcher",
            Status::ProductDesigner => "product_designer",
            Status::Proposed => "proposed",
            Status::Ready => "ready",
            Status::Implementing => "implementing",
            Status::FrontendEngineer => "frontend_engineer",
            Status::DataEngineer => "data_engineer",
            Status::AiMlEngineer => "ai_ml_engineer",
            Status::PlatformEngineer => "platform_engineer",
            Status::SecurityEngineer => "security_engineer",
            Status::TechnicalWriter => "technical_writer",
            Status::Verifying => "verifying",
            Status::DevopsReleaseEngineer => "devops_release_engineer",
            Status::SiteReliabilityEngineer => "site_reliability_engineer",
            Status::SupportEngineer => "support_engineer",
            Status::PrivacyComplianceEngineer => "privacy_compliance_engineer",
            Status::Done => "done",
            Status::Blocked => "blocked",
        };
        f.write_str(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_chain_and_default_roles_cover_every_routed_status() {
        let chain = [
            Status::Idea,
            Status::UxResearcher,
            Status::ProductDesigner,
            Status::Proposed,
            Status::Ready,
            Status::Implementing,
            Status::FrontendEngineer,
            Status::DataEngineer,
            Status::AiMlEngineer,
            Status::PlatformEngineer,
            Status::SecurityEngineer,
            Status::TechnicalWriter,
            Status::Verifying,
            Status::DevopsReleaseEngineer,
            Status::SiteReliabilityEngineer,
            Status::SupportEngineer,
            Status::PrivacyComplianceEngineer,
            Status::Done,
        ];
        assert_eq!(Status::ALL.len(), 19);
        for (index, status) in Status::ALL.iter().enumerate() {
            assert!(
                !Status::ALL[..index].iter().any(|earlier| earlier == status),
                "duplicate status {status}"
            );
        }

        for (index, status) in chain.iter().enumerate() {
            let expected_next = chain.get(index + 1).copied();
            assert_eq!(status.next_status(), expected_next, "{status}");
            if let Some(next) = expected_next {
                assert!(status.can_advance_to(next), "{status} -> {next}");
                for candidate in Status::ALL {
                    if candidate != next {
                        assert!(
                            !status.can_advance_to(candidate),
                            "{status} must not advance directly to {candidate}"
                        );
                    }
                }
            }
        }
        assert_eq!(Status::Done.next_status(), None);
        assert_eq!(Status::Blocked.next_status(), None);
        assert!(!Status::Done.can_advance_to(Status::Blocked));
        assert!(!Status::Blocked.can_advance_to(Status::Idea));

        let expected_roles = [
            (Status::Idea, ActorRole::Planner),
            (Status::UxResearcher, ActorRole::UxResearcher),
            (Status::ProductDesigner, ActorRole::ProductDesigner),
            (Status::Proposed, ActorRole::Gatekeeper),
            (Status::Ready, ActorRole::Implementer),
            (Status::Implementing, ActorRole::Implementer),
            (Status::FrontendEngineer, ActorRole::FrontendEngineer),
            (Status::DataEngineer, ActorRole::DataEngineer),
            (Status::AiMlEngineer, ActorRole::AiMlEngineer),
            (Status::PlatformEngineer, ActorRole::PlatformEngineer),
            (Status::SecurityEngineer, ActorRole::SecurityEngineer),
            (Status::TechnicalWriter, ActorRole::TechnicalWriter),
            (Status::Verifying, ActorRole::Verifier),
            (
                Status::DevopsReleaseEngineer,
                ActorRole::DevopsReleaseEngineer,
            ),
            (
                Status::SiteReliabilityEngineer,
                ActorRole::SiteReliabilityEngineer,
            ),
            (Status::SupportEngineer, ActorRole::SupportEngineer),
            (
                Status::PrivacyComplianceEngineer,
                ActorRole::PrivacyComplianceEngineer,
            ),
        ];
        for (status, role) in expected_roles {
            assert_eq!(status.default_role(), Some(role), "{status}");
        }
        assert_eq!(Status::Done.default_role(), None);
        assert_eq!(Status::Blocked.default_role(), None);
    }
}
