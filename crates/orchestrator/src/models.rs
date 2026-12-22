//! Per-role model resolution (design D6): each role runs with its
//! `[roles.<role>]` override, falling back to the `[defaults]` instance
//! default. The orchestrator resolves every role up front so a missing model
//! fails at startup instead of mid-run.

use std::collections::HashMap;

use unicron_config::{Config, ROLES, Role};
use unicron_core::ActorRole;

use crate::error::OrchestrationError;

/// The agent roles mapped onto their configuration entry; `None` for actors
/// that are not factory agent roles (humans, the system itself).
pub fn config_role(role: ActorRole) -> Option<Role> {
    match role {
        ActorRole::Planner => Some(Role::Planner),
        ActorRole::Implementer => Some(Role::Implementer),
        ActorRole::Verifier => Some(Role::Verifier),
        ActorRole::Gatekeeper => Some(Role::Gatekeeper),
        ActorRole::Human | ActorRole::System => None,
    }
}

/// The resolved models for every factory role: each role's task model plus an
/// optional explicitly configured selection model (design D2). An absent
/// selection model means selection turns use the role's task model and no
/// model switch is needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleModels {
    models: HashMap<Role, String>,
    selection_models: HashMap<Role, String>,
}

impl RoleModels {
    /// Resolves the effective model for every role (fails fast when a role
    /// has neither a `[roles.<role>]` override nor a `[defaults]` model).
    /// Explicitly configured selection models are recorded only when present
    /// (`Config::selection_model` applies role override > instance default,
    /// returning `None` for the role-model fallback).
    pub fn from_config(config: &Config) -> Result<Self, OrchestrationError> {
        let mut models = HashMap::new();
        let mut selection_models = HashMap::new();
        for role in ROLES {
            let model = config.effective_model(role)?.to_string();
            models.insert(role, model);
            if let Some(selection_model) = config.selection_model(role) {
                selection_models.insert(role, selection_model.to_string());
            }
        }
        Ok(Self {
            models,
            selection_models,
        })
    }

    /// The model a configuration role runs with.
    pub fn model_for(&self, role: Role) -> Option<&str> {
        self.models.get(&role).map(String::as_str)
    }

    /// The explicitly configured model a role uses for bestpractices selection
    /// turns. `None` means no selection model is configured (selection turns
    /// use the role's task model, so no switch occurs).
    pub fn selection_model_for(&self, role: Role) -> Option<&str> {
        self.selection_models.get(&role).map(String::as_str)
    }

    /// The model an actor role runs with; humans and the system have none.
    pub fn for_actor(&self, role: ActorRole) -> Option<&str> {
        config_role(role).and_then(|role| self.model_for(role))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicron_config::{DefaultsConfig, ProjectConfig, RoleConfig, RolesConfig};

    fn config_with(defaults: Option<&str>, overrides: &[(&str, &str)]) -> Config {
        Config {
            project: ProjectConfig {
                path: Some("/tmp/factory".into()),
            },
            defaults: DefaultsConfig {
                model: defaults.map(str::to_string),
                selection_model: None,
            },
            roles: RolesConfig {
                planner: overrides
                    .iter()
                    .find(|(role, _)| *role == "planner")
                    .map(|(_, model)| RoleConfig {
                        model: Some(model.to_string()),
                        selection_model: None,
                    }),
                implementer: overrides
                    .iter()
                    .find(|(role, _)| *role == "implementer")
                    .map(|(_, model)| RoleConfig {
                        model: Some(model.to_string()),
                        selection_model: None,
                    }),
                verifier: overrides.iter().find(|(role, _)| *role == "verifier").map(
                    |(_, model)| RoleConfig {
                        model: Some(model.to_string()),
                        selection_model: None,
                    },
                ),
                gatekeeper: overrides
                    .iter()
                    .find(|(role, _)| *role == "gatekeeper")
                    .map(|(_, model)| RoleConfig {
                        model: Some(model.to_string()),
                        selection_model: None,
                    }),
            },
            ..Config::default()
        }
    }

    #[test]
    fn every_role_resolves_to_the_instance_default() {
        let config = config_with(Some("opencode/deepseek-v4.1-flash-free"), &[]);
        let models = RoleModels::from_config(&config).expect("all roles resolved");
        for role in ROLES {
            assert_eq!(
                models.model_for(role),
                Some("opencode/deepseek-v4.1-flash-free"),
                "{role}"
            );
        }
    }

    #[test]
    fn role_overrides_win_over_the_instance_default() {
        let config = config_with(
            Some("opencode/deepseek-v4.1-flash-free"),
            &[("verifier", "anthropic/claude-sonnet-4")],
        );
        let models = RoleModels::from_config(&config).expect("all roles resolved");
        assert_eq!(
            models.model_for(Role::Verifier),
            Some("anthropic/claude-sonnet-4")
        );
        assert_eq!(
            models.model_for(Role::Implementer),
            Some("opencode/deepseek-v4.1-flash-free")
        );
        assert_eq!(
            models.for_actor(ActorRole::Verifier),
            Some("anthropic/claude-sonnet-4")
        );
        assert_eq!(
            models.for_actor(ActorRole::Implementer),
            Some("opencode/deepseek-v4.1-flash-free")
        );
    }

    #[test]
    fn resolving_uses_builtin_when_no_model_is_configured() {
        let config = config_with(None, &[]);
        let models = RoleModels::from_config(&config).expect("all roles resolved");
        for role in ROLES {
            assert_eq!(models.model_for(role), Some(unicron_config::DEFAULT_MODEL));
        }
    }

    #[test]
    fn human_and_system_actors_have_no_model() {
        let config = config_with(Some("opencode/deepseek-v4.1-flash-free"), &[]);
        let models = RoleModels::from_config(&config).expect("all roles resolved");
        assert_eq!(models.for_actor(ActorRole::Human), None);
        assert_eq!(models.for_actor(ActorRole::System), None);
        assert_eq!(config_role(ActorRole::Human), None);
        assert_eq!(config_role(ActorRole::Planner), Some(Role::Planner));
    }

    #[test]
    fn selection_models_fall_back_to_none_when_not_configured() {
        let config = config_with(Some("opencode/deepseek-v4.1-flash-free"), &[]);
        let models = RoleModels::from_config(&config).expect("all roles resolved");
        for role in ROLES {
            assert_eq!(
                models.selection_model_for(role),
                None,
                "{role} falls back to its task model"
            );
        }
    }

    #[test]
    fn selection_models_resolve_role_override_then_instance_default() {
        let mut config = config_with(
            Some("opencode/task-default"),
            &[("verifier", "other/verifier-task")],
        );
        config.defaults.selection_model = Some("opencode/selection-default".into());
        config.roles.verifier.as_mut().unwrap().selection_model =
            Some("opencode/selection-verifier".into());

        let models = RoleModels::from_config(&config).expect("all roles resolved");
        assert_eq!(
            models.selection_model_for(Role::Verifier),
            Some("opencode/selection-verifier")
        );
        for role in [Role::Planner, Role::Implementer, Role::Gatekeeper] {
            assert_eq!(
                models.selection_model_for(role),
                Some("opencode/selection-default"),
                "{role} uses the instance default"
            );
        }
        // Task models stay untouched by the selection-model resolution.
        assert_eq!(
            models.model_for(Role::Verifier),
            Some("other/verifier-task")
        );
        assert_eq!(
            models.model_for(Role::Implementer),
            Some("opencode/task-default")
        );
    }
}
