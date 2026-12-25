//! Ticket status and the linear pipeline order (design D6/D7).

use serde::{Deserialize, Serialize};

use crate::event::ActorRole;

/// The statuses a ticket occupies on the board, left to right, plus `Blocked`.
///
/// The board's nineteen statuses cover the nineteen job roles defined by the
/// bestpractices role-foundations volume (Volume 22), one status per role.
/// The assigned role is documented next to each status.
///
/// Pipeline: `idea -> proposed -> ready -> implementing -> verifying -> done`.
/// The specialist role statuses between those stages are additional role
/// lanes: they have no default agent role and are not auto-traversed by
/// [`Status::next_pipeline`]. `Blocked` holds tickets that need a human;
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

    /// The next status on the automated pipeline, if any (`done` is terminal).
    ///
    /// The specialist role statuses are additional board lanes, not automatic
    /// pipeline stages, so they return `None` here.
    pub fn next_pipeline(&self) -> Option<Status> {
        match self {
            Status::Idea => Some(Status::Proposed),
            Status::Proposed => Some(Status::Ready),
            Status::Ready => Some(Status::Implementing),
            Status::Implementing => Some(Status::Verifying),
            Status::Verifying => Some(Status::Done),
            Status::Done
            | Status::Blocked
            | Status::UxResearcher
            | Status::ProductDesigner
            | Status::FrontendEngineer
            | Status::DataEngineer
            | Status::AiMlEngineer
            | Status::PlatformEngineer
            | Status::SecurityEngineer
            | Status::TechnicalWriter
            | Status::DevopsReleaseEngineer
            | Status::SiteReliabilityEngineer
            | Status::SupportEngineer
            | Status::PrivacyComplianceEngineer => None,
        }
    }

    /// Whether the direct pipeline transition `self -> to` is allowed.
    ///
    /// Transitions into and out of `Blocked` go through the escalation path
    /// ([`crate::escalation::escalate`] / [`crate::escalation::resume`]),
    /// never through [`crate::machine::advance`].
    pub fn can_advance_to(&self, to: Status) -> bool {
        self.next_pipeline() == Some(to)
    }

    /// The agent role invoked by default when a ticket enters this status.
    ///
    /// This is the factory's default configuration; the orchestrator may
    /// override it per deployment. A status without a role invokes no agent
    /// (the ticket waits until a human advances or a role is configured).
    /// The added specialist role statuses have no default role yet.
    pub fn default_role(&self) -> Option<ActorRole> {
        match self {
            Status::Idea => Some(ActorRole::Planner),
            Status::Proposed => Some(ActorRole::Gatekeeper),
            Status::Ready => Some(ActorRole::Implementer),
            Status::Implementing => Some(ActorRole::Implementer),
            Status::Verifying => Some(ActorRole::Verifier),
            Status::Done
            | Status::Blocked
            | Status::UxResearcher
            | Status::ProductDesigner
            | Status::FrontendEngineer
            | Status::DataEngineer
            | Status::AiMlEngineer
            | Status::PlatformEngineer
            | Status::SecurityEngineer
            | Status::TechnicalWriter
            | Status::DevopsReleaseEngineer
            | Status::SiteReliabilityEngineer
            | Status::SupportEngineer
            | Status::PrivacyComplianceEngineer => None,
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
    fn role_statuses_are_off_pipeline_with_no_default_role() {
        for status in [
            Status::UxResearcher,
            Status::ProductDesigner,
            Status::FrontendEngineer,
            Status::DataEngineer,
            Status::AiMlEngineer,
            Status::PlatformEngineer,
            Status::SecurityEngineer,
            Status::TechnicalWriter,
            Status::DevopsReleaseEngineer,
            Status::SiteReliabilityEngineer,
            Status::SupportEngineer,
            Status::PrivacyComplianceEngineer,
        ] {
            assert_eq!(status.next_pipeline(), None, "{status}");
            assert_eq!(status.default_role(), None, "{status}");
        }
        assert_eq!(Status::ALL.len(), 19);
        for (index, status) in Status::ALL.iter().enumerate() {
            assert!(
                !Status::ALL[..index].iter().any(|earlier| earlier == status),
                "duplicate status {status}"
            );
        }
    }
}
