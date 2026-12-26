//! The agent roles unicron orchestrates.

use std::fmt;

/// The factory agent roles (design D1/D6). Each role maps to an OpenCode agent
/// definition installed by `unicron init` and to a `[roles.<role>]` model
/// override in `unicron.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Planner,
    UxResearcher,
    ProductDesigner,
    Gatekeeper,
    Implementer,
    FrontendEngineer,
    DataEngineer,
    AiMlEngineer,
    PlatformEngineer,
    SecurityEngineer,
    TechnicalWriter,
    Verifier,
    DevopsReleaseEngineer,
    SiteReliabilityEngineer,
    SupportEngineer,
    PrivacyComplianceEngineer,
}

/// All roles, in lifecycle order.
pub const ROLES: [Role; 16] = [
    Role::Planner,
    Role::UxResearcher,
    Role::ProductDesigner,
    Role::Gatekeeper,
    Role::Implementer,
    Role::FrontendEngineer,
    Role::DataEngineer,
    Role::AiMlEngineer,
    Role::PlatformEngineer,
    Role::SecurityEngineer,
    Role::TechnicalWriter,
    Role::Verifier,
    Role::DevopsReleaseEngineer,
    Role::SiteReliabilityEngineer,
    Role::SupportEngineer,
    Role::PrivacyComplianceEngineer,
];

impl Role {
    /// Role name as used in `unicron.toml`, agent file names, and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Role::Planner => "planner",
            Role::UxResearcher => "ux_researcher",
            Role::ProductDesigner => "product_designer",
            Role::Gatekeeper => "gatekeeper",
            Role::Implementer => "implementer",
            Role::FrontendEngineer => "frontend_engineer",
            Role::DataEngineer => "data_engineer",
            Role::AiMlEngineer => "ai_ml_engineer",
            Role::PlatformEngineer => "platform_engineer",
            Role::SecurityEngineer => "security_engineer",
            Role::TechnicalWriter => "technical_writer",
            Role::Verifier => "verifier",
            Role::DevopsReleaseEngineer => "devops_release_engineer",
            Role::SiteReliabilityEngineer => "site_reliability_engineer",
            Role::SupportEngineer => "support_engineer",
            Role::PrivacyComplianceEngineer => "privacy_compliance_engineer",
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
        assert_eq!(ROLES.len(), 16);
        assert_eq!(Role::parse("reviewer"), None);
        assert_eq!(Role::parse(""), None);
        assert_eq!(Role::parse("Planner"), None);
    }
}
