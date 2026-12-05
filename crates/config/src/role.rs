//! The agent roles unicron orchestrates.

use std::fmt;

/// The factory agent roles (design D6). Each role maps to an OpenCode agent
/// definition installed by `unicron init` and to a `[roles.<role>]` model
/// override in `unicron.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Planner,
    Implementer,
    Verifier,
    Gatekeeper,
}

/// All roles, in pipeline order.
pub const ROLES: [Role; 4] = [
    Role::Planner,
    Role::Implementer,
    Role::Verifier,
    Role::Gatekeeper,
];

impl Role {
    /// Role name as used in `unicron.toml`, agent file names, and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Role::Planner => "planner",
            Role::Implementer => "implementer",
            Role::Verifier => "verifier",
            Role::Gatekeeper => "gatekeeper",
        }
    }

    /// Parses a role name; the inverse of [`Role::as_str`].
    pub fn parse(name: &str) -> Option<Self> {
        ROLES.iter().copied().find(|role| role.as_str() == name)
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_round_trips_as_str() {
        for role in ROLES {
            assert_eq!(Role::parse(role.as_str()), Some(role));
        }
        assert_eq!(Role::parse("reviewer"), None);
        assert_eq!(Role::parse(""), None);
        assert_eq!(Role::parse("Planner"), None);
    }
}
