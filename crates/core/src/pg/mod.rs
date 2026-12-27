//! PostgreSQL persistence for the ports (design D8), behind the crate's
//! `postgres` feature: embedded migrations plus compile-time-checked
//! (`query!`) implementations over [`sqlx::PgPool`].
//!
//! The default build stays framework-free — only the persistence lane pulls
//! in sqlx. Compile-time verification uses the committed `.sqlx/` query
//! metadata (see the Dockerfile requirement: `SQLX_OFFLINE=true`), so the
//! schema does not have to be reachable at build time.
//!
//! Enum columns carry the domain enums in their serde (snake_case) spelling;
//! [`status_name`], [`role_name`], [`case_name`], and [`outcome_name`] are
//! the single source of those spellings.

pub mod escalation_store;
pub mod factory_state_store;
pub mod session_store;
pub mod ticket_repo;
pub mod transcript_store;

use std::str::FromStr;

use crate::escalation::EscalationCase;
use crate::event::{ActionOutcome, ActorRole};
use crate::ports::StorageError;
use crate::status::Status;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

pub use escalation_store::PgEscalationStore;
pub use factory_state_store::PgFactoryStateStore;
pub use session_store::PgSessionStore;
pub use ticket_repo::PgTicketRepository;
pub use transcript_store::PgTranscriptStore;

/// Connect a pool to the factory database, allowing at most
/// `max_connections` connections in the pool. The value comes from the
/// caller (`UNICRON_PG_MAX_CONNECTIONS`, resolved by the server) — core
/// reads no environment.
pub async fn connect(url: &str, max_connections: u32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .connect(url)
        .await
}

/// Run the embedded migrations (`crates/core/migrations`). The binary calls
/// this on start, so a fresh Compose stack bootstraps its own schema.
pub async fn run_migrations(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    sqlx::migrate!().run(pool).await
}

/// Map a driver error onto the port error.
pub(crate) fn storage_error(error: impl std::fmt::Display) -> StorageError {
    StorageError::Backend(error.to_string())
}

/// Serialize a domain value into a JSONB column payload.
pub(crate) fn to_json<T: serde::Serialize + ?Sized>(
    value: &T,
    field: &'static str,
) -> Result<serde_json::Value, StorageError> {
    serde_json::to_value(value).map_err(|error| StorageError::Serde(format!("{field}: {error}")))
}

/// Deserialize a JSONB column payload into a domain value.
pub(crate) fn from_json<T: serde::de::DeserializeOwned>(
    value: serde_json::Value,
    field: &'static str,
) -> Result<T, StorageError> {
    serde_json::from_value(value).map_err(|error| StorageError::Serde(format!("{field}: {error}")))
}

/// The `sessions.state` value of an open session row.
pub(crate) const SESSION_STATE_OPEN: &str = "open";

/// The `sessions.state` value of a closed session row.
pub(crate) const SESSION_STATE_CLOSED: &str = "closed";

/// The column spelling of a [`Status`] (serde snake_case).
pub(crate) fn status_name(status: Status) -> &'static str {
    match status {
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
    }
}

pub(crate) fn status_from_str(raw: &str) -> Result<Status, StorageError> {
    Status::ALL
        .into_iter()
        .find(|status| status_name(*status) == raw)
        .ok_or_else(|| StorageError::Serde(format!("unknown status: {raw}")))
}

/// The column spelling of an [`ActorRole`] (serde snake_case).
pub(crate) fn role_name(role: ActorRole) -> &'static str {
    role.as_str()
}

pub(crate) fn role_from_str(raw: &str) -> Result<ActorRole, StorageError> {
    ActorRole::from_str(raw).map_err(|_| StorageError::Serde(format!("unknown actor role: {raw}")))
}

/// The column spelling of an [`EscalationCase`] (serde snake_case).
pub(crate) fn case_name(case: EscalationCase) -> &'static str {
    match case {
        EscalationCase::ProposalApproval => "proposal_approval",
        EscalationCase::InitialArchitecture => "initial_architecture",
        EscalationCase::HighRiskArchitectureChange => "high_risk_architecture_change",
        EscalationCase::RepeatedlyFailingLoop => "repeatedly_failing_loop",
        EscalationCase::FailingTests => "failing_tests",
        EscalationCase::ContradictoryRequirements => "contradictory_requirements",
        EscalationCase::HighRiskPullRequest => "high_risk_pull_request",
        EscalationCase::HighRiskDeployment => "high_risk_deployment",
        EscalationCase::HostToolInstallation => "host_tool_installation",
    }
}

pub(crate) fn case_from_str(raw: &str) -> Result<EscalationCase, StorageError> {
    match raw {
        "proposal_approval" => Ok(EscalationCase::ProposalApproval),
        "initial_architecture" => Ok(EscalationCase::InitialArchitecture),
        "high_risk_architecture_change" => Ok(EscalationCase::HighRiskArchitectureChange),
        "repeatedly_failing_loop" => Ok(EscalationCase::RepeatedlyFailingLoop),
        "failing_tests" => Ok(EscalationCase::FailingTests),
        "contradictory_requirements" => Ok(EscalationCase::ContradictoryRequirements),
        "high_risk_pull_request" => Ok(EscalationCase::HighRiskPullRequest),
        "high_risk_deployment" => Ok(EscalationCase::HighRiskDeployment),
        "host_tool_installation" => Ok(EscalationCase::HostToolInstallation),
        other => Err(StorageError::Serde(format!(
            "unknown escalation case: {other}"
        ))),
    }
}

/// The column spelling of an [`ActionOutcome`] (serde snake_case).
pub(crate) fn outcome_name(outcome: ActionOutcome) -> &'static str {
    match outcome {
        ActionOutcome::Succeeded => "succeeded",
        ActionOutcome::Failed => "failed",
        ActionOutcome::Refused => "refused",
        ActionOutcome::Escalated => "escalated",
        ActionOutcome::Skipped => "skipped",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_round_trip_through_their_column_names() {
        for status in Status::ALL {
            assert_eq!(status_from_str(status_name(status)).unwrap(), status);
        }
        assert!(status_from_str("flying").is_err());
    }

    #[test]
    fn roles_round_trip_through_their_column_names() {
        for role in ActorRole::ALL {
            assert_eq!(role_from_str(role_name(role)).unwrap(), role);
        }
        assert!(role_from_str("manager").is_err());
    }

    #[test]
    fn escalation_cases_round_trip_through_their_column_names() {
        for case in EscalationCase::ALL {
            assert_eq!(case_from_str(case_name(case)).unwrap(), case);
        }
        assert!(case_from_str("meteor strike").is_err());
    }

    #[test]
    fn outcomes_have_their_serde_spellings() {
        let pairs = [
            (ActionOutcome::Succeeded, "succeeded"),
            (ActionOutcome::Failed, "failed"),
            (ActionOutcome::Refused, "refused"),
            (ActionOutcome::Escalated, "escalated"),
            (ActionOutcome::Skipped, "skipped"),
        ];
        for (outcome, name) in pairs {
            let expected = serde_json::to_value(outcome).unwrap();
            assert_eq!(expected, serde_json::json!(name));
        }
    }
}
