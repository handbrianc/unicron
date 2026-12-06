//! Ticket status and the linear pipeline order (design D6/D7).

use serde::{Deserialize, Serialize};

use crate::event::ActorRole;

/// The statuses a ticket occupies on the board, left to right, plus `Blocked`.
///
/// Pipeline: `idea -> proposed -> ready -> implementing -> verifying -> done`.
/// `Blocked` holds tickets that need a human; [`crate::escalation::resume`]
/// returns the ticket to its prior status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Idea,
    Proposed,
    Ready,
    Implementing,
    Verifying,
    Done,
    Blocked,
}

impl Status {
    /// Every status, in pipeline order with `Blocked` last.
    pub const ALL: [Status; 7] = [
        Status::Idea,
        Status::Proposed,
        Status::Ready,
        Status::Implementing,
        Status::Verifying,
        Status::Done,
        Status::Blocked,
    ];

    /// The next status on the pipeline, if any (`done` is terminal).
    pub fn next_pipeline(&self) -> Option<Status> {
        match self {
            Status::Idea => Some(Status::Proposed),
            Status::Proposed => Some(Status::Ready),
            Status::Ready => Some(Status::Implementing),
            Status::Implementing => Some(Status::Verifying),
            Status::Verifying => Some(Status::Done),
            Status::Done | Status::Blocked => None,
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
    pub fn default_role(&self) -> Option<ActorRole> {
        match self {
            Status::Idea => Some(ActorRole::Planner),
            Status::Proposed => Some(ActorRole::Gatekeeper),
            Status::Ready => Some(ActorRole::Implementer),
            Status::Implementing => Some(ActorRole::Implementer),
            Status::Verifying => Some(ActorRole::Verifier),
            Status::Done | Status::Blocked => None,
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Status::Idea => "idea",
            Status::Proposed => "proposed",
            Status::Ready => "ready",
            Status::Implementing => "implementing",
            Status::Verifying => "verifying",
            Status::Done => "done",
            Status::Blocked => "blocked",
        };
        f.write_str(name)
    }
}
