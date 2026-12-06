//! Unicron configuration: `unicron.toml` parsing and validation — project
//! binding, per-role model configuration with instance-default fallback,
//! Postgres/NATS/OpenCode endpoints, the bestpractices sidecar reference, and
//! the dashboard bind address. Also installs the role agent definitions
//! (`unicron init`) and checks sidecar/OpenCode reachability.
//!
//! See `openspec/changes/establish-factory-baseline/specs/factory-configuration/`.

pub mod agents;
pub mod config;
pub mod error;
pub mod reachability;
pub mod role;
pub mod sidecar;

pub use agents::{AGENT_DIR, InstalledAgents, install_agent_definitions};
pub use config::{
    CONFIG_FILE_NAME, Config, ConfigSources, DEFAULT_BIND, DEFAULT_MODEL, DEFAULT_NATS_URL,
    DEFAULT_OPENCODE_BASE_URL, DEFAULT_POSTGRES_URL, DefaultsConfig, ENV_BIND, ENV_DATABASE_URL,
    ENV_NATS_URL, ENV_OPENCHAMBER_URL, ENV_OPENCODE_BASE_URL, ENV_PROJECT_PATH, EndpointsConfig,
    EnvSource, ModelSource, OrchestrationConfig, ProcessEnv, ProjectConfig, RoleConfig,
    RolesConfig, ServerConfig, SidecarConfig, StaticEnv, ValueSource,
};
pub use error::ConfigError;
pub use reachability::{
    DEFAULT_SIDECAR_SOURCE, SidecarRef, check_opencode, check_sidecar, classify_sidecar,
};
pub use role::{ROLES, Role};
pub use sidecar::load_sidecar_instructions;
