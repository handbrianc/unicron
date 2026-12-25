//! Unicron configuration: `unicron.toml` parsing and validation — project
//! binding, per-role model configuration with instance-default fallback,
//! Postgres/NATS/OpenCode endpoints, the bestpractices sidecar reference, and
//! the dashboard bind address. Also installs the role agent definitions
//! (`unicron init`), checks sidecar/OpenCode reachability, and starts a
//! local OpenCode server for `unicron serve` when none is running.
//!
//! See `openspec/changes/establish-factory-baseline/specs/factory-configuration/`.

pub mod agents;
pub mod config;
pub mod error;
pub mod library;
pub mod opencode;
pub mod reachability;
pub mod role;
pub mod sidecar;

pub use agents::{AGENT_DIR, InstalledAgents, install_agent_definitions};
pub use config::{
    CONFIG_FILE_NAME, Config, ConfigSources, DEFAULT_BIND, DEFAULT_MODEL, DEFAULT_NATS_URL,
    DEFAULT_OPENCODE_BASE_URL, DEFAULT_PG_MAX_CONNECTIONS, DEFAULT_POSTGRES_URL, DefaultsConfig,
    ENV_BESTPRACTICES_PIECE_BUDGET_CHARS, ENV_BIND, ENV_DATABASE_URL, ENV_DEFAULT_MODEL,
    ENV_NATS_URL, ENV_OPENCODE_BASE_URL, ENV_PG_MAX_CONNECTIONS, ENV_PROJECT_PATH,
    ENV_PROJECTS_ROOT, ENV_RUNNER_POLL_MS, ENV_TERMINAL, ENV_TERMINAL_ALLOWED_HOSTS,
    EndpointsConfig, EnvSource, ModelSource, OrchestrationConfig, ProcessEnv, ProjectConfig,
    ProjectsConfig, RoleConfig, RolesConfig, SelectionModelSource, ServerConfig, SidecarConfig,
    StaticEnv, ValueSource, pg_max_connections, piece_budget_chars, runner_poll_ms,
    terminal_allowed_hosts, terminal_enabled,
};
pub use error::ConfigError;
pub use library::{SidecarDocument, SidecarLibrary, SidecarPiece, SidecarSection};
pub use opencode::{
    DEFAULT_OPENCODE_BIN, DEFAULT_OPENCODE_USERNAME, DEFAULT_OPENCODE_WAIT, ENV_OPENCODE_AUTOSTART,
    ENV_OPENCODE_BIN, ENV_OPENCODE_PASSWORD, ENV_OPENCODE_SERVER_PASSWORD, ENV_OPENCODE_USERNAME,
    OpenCodeProvisioned, ensure_opencode, ensure_opencode_with,
};
pub use reachability::{
    DEFAULT_SIDECAR_SOURCE, SidecarRef, check_opencode, check_opencode_via_dashboard,
    check_sidecar, classify_sidecar,
};
pub use role::{ROLES, Role};
pub use sidecar::{SidecarContext, load_sidecar};
