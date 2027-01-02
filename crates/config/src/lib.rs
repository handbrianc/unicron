//! Unicron configuration: `unicron.toml` parsing and validation — project
//! binding, per-role model configuration with instance-default fallback,
//! Postgres/NATS/OpenCode endpoints, the bestpractices sidecar reference, and
//! the dashboard bind address. Also installs the role agent definitions
//! (`unicron init`), checks sidecar/OpenCode reachability, and starts a
//! local OpenCode server for `unicron serve` when none is running.
//!
//! See `openspec/changes/establish-factory-baseline/specs/factory-configuration/`.

pub mod agents;
pub mod bundle;
pub mod config;
pub mod error;
pub mod library;
pub mod memory;
pub mod opencode;
pub mod reachability;
pub mod role;
pub mod sidecar;

pub use agents::{AGENT_DIR, InstalledAgents, install_agent_definitions};
pub use bundle::{BUNDLE_SCHEMA, BundleManifest, BundlePiece, ResolvedBundles, ResolvedRoleBundle};
pub use config::{
    CONFIG_FILE_NAME, Config, ConfigSources, DEFAULT_ACTIVE_TICKETS, DEFAULT_BIND, DEFAULT_MODEL,
    DEFAULT_NATS_URL, DEFAULT_OPENCODE_BASE_URL, DEFAULT_PG_MAX_CONNECTIONS,
    DEFAULT_PLANNER_WORKERS, DEFAULT_POSTGRES_URL, DefaultsConfig, ENV_ACTIVE_TICKETS, ENV_BIND,
    ENV_DATABASE_URL, ENV_DEFAULT_MODEL, ENV_NATS_URL, ENV_OPENCODE_BASE_URL,
    ENV_PG_MAX_CONNECTIONS, ENV_PLANNER_MODEL, ENV_PLANNER_WORKERS, ENV_PROJECT_PATH,
    ENV_PROJECTS_ROOT, ENV_ROLE_WORKERS, ENV_RUNNER_POLL_MS, ENV_SESSION_SCOPE, ENV_TERMINAL,
    ENV_TERMINAL_ALLOWED_HOSTS, EndpointsConfig, EnvSource, IgnoredSelectionModel,
    MAX_ACTIVE_TICKETS, MAX_PLANNER_WORKERS, MAX_ROLE_WORKERS, ModelSource, OrchestrationConfig,
    ProcessEnv, ProjectConfig, ProjectsConfig, RoleConfig, RoleWorkers, RolesConfig,
    SelectionModelSource, ServerConfig, SessionScope, SidecarConfig, StaticEnv, ValueSource,
    active_ticket_limit, pg_max_connections, planner_workers, role_workers, runner_poll_ms,
    session_scope, terminal_allowed_hosts, terminal_enabled, terminal_env_override,
};
pub use error::ConfigError;
pub use library::{SidecarDocument, SidecarLibrary, SidecarPiece, SidecarSection};
pub use memory::{
    BestPracticesProvider, LOOKUP_LIBRARY_DIR, LOOKUP_LIBRARY_EXCLUDE_ENTRY, LOOKUP_LIBRARY_PATH,
    LookupLibrary, MemoryPiece, PROJECT_MEMORY_DIR, PROJECT_MEMORY_EXCLUDE_ENTRY,
    PROJECT_MEMORY_SCHEMA, PROJECT_PREFLIGHT_CACHE_PATH, PROJECT_PREFLIGHT_EXCLUDE_ENTRY,
    ProjectMemory, ProjectMemoryMetadata, SidecarSourceProvider, base_memory_path, body_sha256,
    ensure_project_memory_git_exclude, lookup_library_path, materialize_lookup_library,
    memory_path, read_base_project_memory, read_lookup_library, read_project_memory,
    render_memory_body, write_project_memory,
};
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
