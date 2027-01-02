//! The `unicron.toml` schema, loading, validation, and effective-value accessors.
//!
//! The file lives in the instance working directory; `project.path` points at
//! the factory project (the OpenSpec root unicron drives), or `projects.root`
//! names the directory dashboard-created factory projects live under — one of
//! the two bindings is required. Environment variables override file values:
//! `UNICRON_PROJECT_PATH`, `UNICRON_PROJECTS_ROOT`, `DATABASE_URL`, `NATS_URL`,
//! `OPENCODE_BASE_URL`, `UNICRON_BIND`, `UNICRON_DEFAULT_MODEL`, and
//! `UNICRON_PLANNER_MODEL` (role-scoped planner model override, applied to
//! `roles.planner.model`; empty means unset).
//! Deployment knobs that are environment-only (there is no file section for
//! them, like `UNICRON_RECONCILE_MS`): `UNICRON_PG_MAX_CONNECTIONS` (Postgres
//! pool size), `UNICRON_RUNNER_POLL_MS` (role-runner poll interval),
//! `UNICRON_PLANNER_WORKERS` (legacy bounded planner concurrency, default 3,
//! range 1..=4), `UNICRON_ROLE_WORKERS` (comma-separated `role=count`
//! per-role concurrency overrides; non-planner roles default to 1 and are
//! bounded to 1..=8, the planner stays bounded to 1..=4, and the legacy
//! planner variable wins for the planner when both are set),
//! `UNICRON_ACTIVE_TICKETS` (active-ticket window per project, default 3,
//! range 1..=8), `UNICRON_TERMINAL` (host terminal, enabled by default;
//! explicit false-like values disable it), and
//! `UNICRON_TERMINAL_ALLOWED_HOSTS` (extra trusted Host/Origin hosts beyond
//! loopback defaults), and `UNICRON_SESSION_SCOPE` (`ticket` default — one
//! shared session per ticket reused across statuses with agent/model
//! switching — or `role` for the legacy per-role reuse fallback); an
//! unparsable value for any is a startup error naming the variable.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::ConfigError;
use crate::role::{ROLES, Role};

/// Name of the configuration file, expected in the instance working directory.
pub const CONFIG_FILE_NAME: &str = "unicron.toml";

/// Built-in default OpenCode endpoint (overridable via `OPENCODE_BASE_URL`).
pub const DEFAULT_OPENCODE_BASE_URL: &str = "http://localhost:4096";
/// Built-in default dashboard bind address (overridable via `UNICRON_BIND`).
pub const DEFAULT_BIND: &str = "127.0.0.1:8080";
/// Instance default model written by `unicron init` (`--model` overrides it);
/// overridable without a rebuild via `UNICRON_DEFAULT_MODEL`. Names the
/// factory's LiteLLM gateway model, so instances relying on this built-in
/// default require OpenCode provider configuration for the `litellm`
/// provider. The Compose deployment instead keeps naming a credential-free
/// model in its baked `unicron.toml`, so it runs agent sessions out of the
/// box.
pub const DEFAULT_MODEL: &str = "litellm/deepseek-ai/DeepSeek-V4-Flash";
/// Postgres URL written by `unicron init`; matches the Compose stack's
/// published ports as seen from the host.
pub const DEFAULT_POSTGRES_URL: &str = "postgres://unicron:unicron@localhost:5432/unicron";
/// NATS URL written by `unicron init`; matches the Compose stack's published
/// ports as seen from the host.
pub const DEFAULT_NATS_URL: &str = "nats://localhost:4222";

/// Environment variables that override file values (environment wins).
pub const ENV_DATABASE_URL: &str = "DATABASE_URL";
pub const ENV_PROJECT_PATH: &str = "UNICRON_PROJECT_PATH";
/// Projects root override: beats `[projects]` `root` in `unicron.toml` —
/// where dashboard-created factory projects live.
pub const ENV_PROJECTS_ROOT: &str = "UNICRON_PROJECTS_ROOT";
pub const ENV_NATS_URL: &str = "NATS_URL";
pub const ENV_OPENCODE_BASE_URL: &str = "OPENCODE_BASE_URL";
pub const ENV_BIND: &str = "UNICRON_BIND";
/// Instance default model override: beats `[defaults]` `model` in
/// `unicron.toml`, which beats [`DEFAULT_MODEL`].
pub const ENV_DEFAULT_MODEL: &str = "UNICRON_DEFAULT_MODEL";
/// Role-scoped planner model override: applied to `roles.planner.model`
/// during config loading, beating `[roles.planner].model` in `unicron.toml`
/// while every other role keeps the instance default or its own override.
/// Empty means unset.
pub const ENV_PLANNER_MODEL: &str = "UNICRON_PLANNER_MODEL";

/// Legacy environment knob for bounded planner concurrency (number of planner
/// role-runner workers over the planner durable consumer). Environment-only;
/// default [`DEFAULT_PLANNER_WORKERS`], accepted range
/// 1..=[`MAX_PLANNER_WORKERS`]. Unparsable, zero, or over-limit values refuse
/// startup naming the variable. When [`ENV_ROLE_WORKERS`] also sets the
/// planner, this legacy variable is applied last and wins for the planner.
pub const ENV_PLANNER_WORKERS: &str = "UNICRON_PLANNER_WORKERS";
/// Default number of planner role-runner workers.
pub const DEFAULT_PLANNER_WORKERS: usize = 3;
/// Hard maximum number of planner role-runner workers.
pub const MAX_PLANNER_WORKERS: usize = 4;

/// Environment knob for per-role runner concurrency: comma-separated
/// `role=count` pairs (for example
/// `planner=4,product_designer=4,gatekeeper=3,implementer=2,ux_researcher=2`).
/// Whitespace around entries, roles, and counts is trimmed; empty/unset means
/// no overrides. Unknown roles, malformed entries, missing counts,
/// non-integer or zero counts, duplicate roles, and out-of-range counts refuse
/// startup naming the variable and the offending role/value. Planner entries
/// are bounded to `1..=MAX_PLANNER_WORKERS`; every other role to
/// `1..=MAX_ROLE_WORKERS`.
pub const ENV_ROLE_WORKERS: &str = "UNICRON_ROLE_WORKERS";
/// Hard maximum worker count for any non-planner role.
pub const MAX_ROLE_WORKERS: usize = 8;
/// Default worker count for every role other than the planner.
const DEFAULT_ROLE_WORKERS: usize = 1;

/// Environment knob for the per-project active-ticket window: the maximum
/// number of unfinished, non-blocked tickets admitted in work order.
/// Environment-only; default [`DEFAULT_ACTIVE_TICKETS`], accepted integer
/// range `1..=MAX_ACTIVE_TICKETS`. Malformed, zero, or out-of-range values
/// refuse startup naming the variable and the accepted range.
pub const ENV_ACTIVE_TICKETS: &str = "UNICRON_ACTIVE_TICKETS";
/// Default number of unfinished, non-blocked active tickets per project.
pub const DEFAULT_ACTIVE_TICKETS: usize = 3;
/// Hard maximum active-ticket window size.
pub const MAX_ACTIVE_TICKETS: usize = 8;

/// Environment knob selecting how agent sessions are scoped: `ticket` (the
/// default) reuses one shared session per ticket across statuses with
/// agent/model switching; `role` keeps the legacy `(ticket, role)` reuse.
/// Environment-only; unset or blank means `ticket`, and any other value than
/// `ticket`/`role` refuses startup naming the variable.
pub const ENV_SESSION_SCOPE: &str = "UNICRON_SESSION_SCOPE";

/// Whether agent sessions are reused per ticket (shared across roles) or per
/// `(ticket, role)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionScope {
    /// One session per ticket, reused across statuses with agent/model
    /// switching.
    #[default]
    Ticket,
    /// Legacy reuse per `(ticket_id, role)`.
    Role,
}

impl SessionScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ticket => "ticket",
            Self::Role => "role",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ticket" => Some(Self::Ticket),
            "role" => Some(Self::Role),
            _ => None,
        }
    }
}

impl std::str::FromStr for SessionScope {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw).ok_or_else(|| format!("unknown session scope `{raw}`"))
    }
}

impl std::fmt::Display for SessionScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The session reuse scope: `UNICRON_SESSION_SCOPE` when set (and non-blank),
/// else [`SessionScope::Ticket`]. Accepted values are `ticket` and `role`
/// (case-insensitive); any other value is a startup error naming the
/// variable.
pub fn session_scope(env: &dyn EnvSource) -> Result<SessionScope, ConfigError> {
    let Some(raw) = env.get(ENV_SESSION_SCOPE) else {
        return Ok(SessionScope::Ticket);
    };
    if raw.trim().is_empty() {
        return Ok(SessionScope::Ticket);
    }
    SessionScope::parse(&raw).ok_or_else(|| {
        invalid_env_value(
            ENV_SESSION_SCOPE,
            &raw,
            "`ticket` (one shared session per ticket, default) or `role` (per-role reuse)",
        )
    })
}

/// Environment knob for the Postgres connection-pool size. Environment-only
/// (there is no `unicron.toml` section for it); the built-in default is
/// [`DEFAULT_PG_MAX_CONNECTIONS`]. An unparsable value refuses startup.
pub const ENV_PG_MAX_CONNECTIONS: &str = "UNICRON_PG_MAX_CONNECTIONS";

/// Built-in Postgres pool size — the value `pg::connect` hardcoded before
/// the knob existed. Big enough for a laptop deployment; enterprise setups
/// raise it via the environment.
pub const DEFAULT_PG_MAX_CONNECTIONS: u32 = 5;

/// Environment knob for the role-runner poll interval, in milliseconds
/// between queue polls when the queue is empty. Environment-only; the
/// built-in default cadence lives with the runner
/// (`unicron_orchestrator::DEFAULT_RUNNER_POLL_MS`), which the wiring passes
/// in as the fallback — one owner for the number.
pub const ENV_RUNNER_POLL_MS: &str = "UNICRON_RUNNER_POLL_MS";

/// Environment knob for the host terminal. Environment-only and enabled by
/// default: unset or blank means enabled; case-insensitive trimmed `1`,
/// `true`, `yes`, or `on` explicitly enable it, while `0`, `false`, `no`, or
/// `off` explicitly disable it. Any other value refuses startup.
pub const ENV_TERMINAL: &str = "UNICRON_TERMINAL";

/// Environment knob adding trusted Host/Origin authorities to the opt-in host
/// terminal's allowlist beyond the built-in loopback names/IPs. Comma-separated
/// hostnames or IPs (an optional `:port` is ignored); environment-only.
pub const ENV_TERMINAL_ALLOWED_HOSTS: &str = "UNICRON_TERMINAL_ALLOWED_HOSTS";

/// Where an effective value came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ValueSource {
    /// Neither file nor environment set it; the built-in default applies.
    #[default]
    Builtin,
    /// Read from `unicron.toml`.
    File,
    /// Environment override took precedence over the file.
    Env,
}

impl ValueSource {
    /// Human-readable origin, for `config check` / `status` output.
    pub fn describe(self) -> &'static str {
        match self {
            ValueSource::Builtin => "built-in default",
            ValueSource::File => "from unicron.toml",
            ValueSource::Env => "from environment",
        }
    }
}

/// Provenance of the effective project path and endpoint/bind values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConfigSources {
    pub project: ValueSource,
    /// Provenance of the effective projects root.
    pub projects: ValueSource,
    pub postgres: ValueSource,
    pub nats: ValueSource,
    pub opencode: ValueSource,
    pub bind: ValueSource,
    /// Provenance of the effective instance default model.
    pub default_model: ValueSource,
}

/// Where a role's effective model came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSource {
    RoleOverride,
    InstanceDefault,
    Builtin,
}

impl ModelSource {
    /// Human-readable origin, for `config check` / `status` output.
    pub fn describe(self) -> &'static str {
        match self {
            ModelSource::RoleOverride => "role override",
            ModelSource::InstanceDefault => "instance default",
            ModelSource::Builtin => "built-in default",
        }
    }
}

/// Where a role's effective bestpractices selection model came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionModelSource {
    /// The role configured its own `selection_model`.
    RoleOverride,
    /// The role has no override; `[defaults]` `selection_model` applies.
    InstanceDefault,
    /// Neither configured one; selection turns use the role's task model.
    RoleModelFallback,
}

impl SelectionModelSource {
    /// Human-readable origin, for `config check` / `status` output.
    pub fn describe(self) -> &'static str {
        match self {
            SelectionModelSource::RoleOverride => "role override",
            SelectionModelSource::InstanceDefault => "instance default",
            SelectionModelSource::RoleModelFallback => "role model fallback",
        }
    }
}

/// One legacy `selection_model` key found in configuration. It remains
/// parseable for compatibility but is ignored at runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredSelectionModel {
    pub key: String,
    pub value: String,
    pub provenance: String,
}

/// Source of environment overrides; abstracted so unit tests can inject values
/// without mutating process state.
pub trait EnvSource {
    /// Returns the value for `key`, treating empty values as unset.
    fn get(&self, key: &str) -> Option<String>;
}

/// Reads the real process environment.
pub struct ProcessEnv;

impl EnvSource for ProcessEnv {
    fn get(&self, key: &str) -> Option<String> {
        std::env::var(key).ok().filter(|value| !value.is_empty())
    }
}

/// A fixed set of environment values, for tests.
pub struct StaticEnv(pub &'static [(&'static str, &'static str)]);

impl EnvSource for StaticEnv {
    fn get(&self, key: &str) -> Option<String> {
        self.0
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.to_string())
            .filter(|value| !value.is_empty())
    }
}

/// The parsed `unicron.toml` with environment overrides applied.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub project: ProjectConfig,
    pub projects: ProjectsConfig,
    pub defaults: DefaultsConfig,
    #[serde(default, skip_serializing_if = "roles_are_default")]
    pub roles: RolesConfig,
    pub endpoints: EndpointsConfig,
    pub sidecar: SidecarConfig,
    pub server: ServerConfig,
    /// Orchestration tuning: escalation thresholds.
    #[serde(default, skip_serializing_if = "OrchestrationConfig::is_default")]
    pub orchestration: OrchestrationConfig,
    /// Directory that contained `unicron.toml`; relative project paths resolve
    /// against it.
    #[serde(skip)]
    pub config_dir: Option<PathBuf>,
    /// Where each endpoint/bind value came from (file, environment, default).
    #[serde(skip)]
    pub sources: ConfigSources,
    /// Resolved environment-only active-ticket window captured at load time;
    /// `None` means the built-in default applies.
    #[serde(skip)]
    pub resolved_active_ticket_limit: Option<usize>,
    /// Explicit `UNICRON_TERMINAL` environment override captured at load
    /// time; `None` when unset or blank.
    #[serde(skip)]
    pub resolved_terminal_env_override: Option<bool>,
}

/// The factory project binding: exactly one OpenSpec root per instance.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    /// Factory project directory. Relative paths resolve against the directory
    /// holding `unicron.toml`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

/// Where dashboard-created factory projects live.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectsConfig {
    /// Directory factory projects are created under. Relative paths resolve
    /// against the directory holding `unicron.toml`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
}

/// Instance-wide defaults for values roles do not override.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefaultsConfig {
    /// Model every role runs with unless `[roles.<role>]` overrides it, as
    /// `<provider>/<model>` with an optional `#<variant>` suffix (an OpenCode
    /// model id).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Model used for bestpractices selection turns unless `[roles.<role>]`
    /// overrides it, in the same `<provider>/<model>#<variant>` form. When
    /// absent, selection turns use each role's task model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection_model: Option<String>,
}

/// Per-role model overrides.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RolesConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planner: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ux_researcher: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_designer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gatekeeper: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implementer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frontend_engineer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_engineer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_ml_engineer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform_engineer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security_engineer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub technical_writer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verifier: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub devops_release_engineer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_reliability_engineer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub support_engineer: Option<RoleConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub privacy_compliance_engineer: Option<RoleConfig>,
}

/// Settings for a single role.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleConfig {
    /// Model this role runs with, as `<provider>/<model>` with an optional
    /// `#<variant>` suffix. When absent the role falls back to `[defaults]`
    /// `model`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Model this role uses for bestpractices selection turns, in the same
    /// `<provider>/<model>#<variant>` form. When absent the role falls back to
    /// `[defaults]` `selection_model`, then to its task model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection_model: Option<String>,
}

/// Postgres, NATS, and OpenCode endpoints.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointsConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postgres: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nats: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opencode: Option<String>,
}

/// The bestpractices sidecar: the single source of agent guidance and
/// guardrails. Never copied into unicron.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidecarConfig {
    /// Local path (must be an existing directory) or git/https URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Dashboard bind address.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// `<host>:<port>`; loopback by default (the dashboard has no auth in v0).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bind: Option<String>,
}

/// Orchestration tuning: escalation thresholds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrchestrationConfig {
    /// Consecutive step failures after which the repeatedly-failing-loop
    /// escalation fires. When unset, the core default applies
    /// (`core::DEFAULT_FAILURE_THRESHOLD`, currently 3). Must be at least 1:
    /// a threshold of 0 would escalate on the very first failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_threshold: Option<u32>,
}

impl OrchestrationConfig {
    fn is_default(&self) -> bool {
        self.failure_threshold.is_none()
    }
}

impl Config {
    /// Loads and validates `unicron.toml` from the instance working directory.
    pub fn load() -> Result<Self, ConfigError> {
        let cwd = std::env::current_dir().map_err(|source| ConfigError::Io {
            path: PathBuf::from("."),
            source,
        })?;
        Self::load_from(&cwd)
    }

    /// Loads and validates `<dir>/unicron.toml`, then applies environment
    /// overrides (environment wins over file; built-in defaults last).
    pub fn load_from(dir: &Path) -> Result<Self, ConfigError> {
        Self::load_from_with(dir, &ProcessEnv)
    }

    /// [`Config::load_from`] with an injectable environment source (unit tests).
    pub fn load_from_with(dir: &Path, env: &dyn EnvSource) -> Result<Self, ConfigError> {
        let path = dir.join(CONFIG_FILE_NAME);
        let raw = std::fs::read_to_string(&path).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => ConfigError::NotFound { path },
            _ => ConfigError::Io { path, source },
        })?;
        let mut config: Config = toml::from_str(&raw)?;
        config.config_dir = Some(dir.to_path_buf());
        config.finished(env)
    }

    /// The config for running without `unicron.toml`: the directory is the
    /// factory project, built-in defaults apply, and the environment still
    /// wins — the same overrides (and OpenCode URL normalization) the
    /// file-based load applies, so an operator's `DATABASE_URL`/`NATS_URL`
    /// reach `serve` without an init-written file.
    pub fn fallback(dir: &Path) -> Result<Self, ConfigError> {
        Self::fallback_with(dir, &ProcessEnv)
    }

    /// [`Config::fallback`] with an injectable environment source (unit tests).
    pub fn fallback_with(dir: &Path, env: &dyn EnvSource) -> Result<Self, ConfigError> {
        let mut config = Config::default();
        config.project.path = Some(dir.to_path_buf());
        // The sidecar default `unicron init` writes: agent guidance must
        // resolve even without a config file.
        config.sidecar = SidecarConfig {
            source: Some(crate::reachability::DEFAULT_SIDECAR_SOURCE.to_string()),
        };
        let mut config = config.finished(env)?;
        // `finished` labeled the project path "from unicron.toml" because the
        // fallback had already filled it in; it is the fallback's own rule —
        // the directory IS the factory project — so report the built-in
        // default unless the environment set it.
        if config.sources.project == ValueSource::File {
            config.sources.project = ValueSource::Builtin;
        }
        Ok(config)
    }

    /// Shared tail of every load path: environment overrides win over the
    /// parsed file (or built-in defaults), the OpenCode endpoint is
    /// normalized to an explicit port, and the result is validated.
    fn finished(mut self, env: &dyn EnvSource) -> Result<Self, ConfigError> {
        self.apply_env_overrides(env);
        // Environment-only startup knobs are resolved and validated on the
        // single load path, so a malformed value refuses startup before any
        // backing service is touched.
        self.resolved_active_ticket_limit = Some(active_ticket_limit(env)?);
        self.resolved_terminal_env_override = terminal_env_override(env)?;
        // One normalization on the single load path: every consumer of
        // `opencode_base_url()` — the HTTP client, the spawn, the polling,
        // the status check — sees an explicit port, so an endpoint written
        // without one (say `http://localhost`) cannot mean port 80 to one
        // caller and 4096 to another.
        self.endpoints.opencode = self
            .endpoints
            .opencode
            .take()
            .map(|url| crate::opencode::normalize_opencode_url(&url));
        self.validate()?;
        Ok(self)
    }

    fn apply_env_overrides(&mut self, env: &dyn EnvSource) {
        // Which fields the config file provided (env overrides below mark
        // themselves `Env`): `File` when present, `Builtin` at the default.
        let file_source = |provided: bool| {
            if provided {
                ValueSource::File
            } else {
                ValueSource::Builtin
            }
        };
        let file_sources = ConfigSources {
            project: file_source(self.project.path.is_some()),
            projects: file_source(self.projects.root.is_some()),
            postgres: file_source(self.endpoints.postgres.is_some()),
            nats: file_source(self.endpoints.nats.is_some()),
            opencode: file_source(self.endpoints.opencode.is_some()),
            bind: file_source(self.server.bind.is_some()),
            default_model: file_source(self.defaults.model.is_some()),
        };
        self.sources = file_sources;

        if let Some(value) = env.get(ENV_PROJECT_PATH) {
            self.project.path = Some(PathBuf::from(value));
            self.sources.project = ValueSource::Env;
        }
        if let Some(value) = env.get(ENV_PROJECTS_ROOT) {
            self.projects.root = Some(PathBuf::from(value));
            self.sources.projects = ValueSource::Env;
        }
        if let Some(value) = env.get(ENV_DATABASE_URL) {
            self.endpoints.postgres = Some(value);
            self.sources.postgres = ValueSource::Env;
        }
        if let Some(value) = env.get(ENV_NATS_URL) {
            self.endpoints.nats = Some(value);
            self.sources.nats = ValueSource::Env;
        }
        if let Some(value) = env.get(ENV_OPENCODE_BASE_URL) {
            self.endpoints.opencode = Some(value);
            self.sources.opencode = ValueSource::Env;
        }
        if let Some(value) = env.get(ENV_BIND) {
            self.server.bind = Some(value);
            self.sources.bind = ValueSource::Env;
        }
        if let Some(value) = env.get(ENV_DEFAULT_MODEL) {
            self.defaults.model = Some(value);
            self.sources.default_model = ValueSource::Env;
        }
        if let Some(value) = env.get(ENV_PLANNER_MODEL) {
            self.roles
                .planner
                .get_or_insert_with(RoleConfig::default)
                .model = Some(value);
        }
    }

    /// Structural validation beyond parsing: required bindings, model id
    /// shapes, endpoint emptiness, bind address shape.
    fn validate(&self) -> Result<(), ConfigError> {
        // One binding is required: either the classic `[project]` `path` or
        // the projects root dashboard-created projects live under. Neither
        // present leaves the instance with no factory project and nowhere to
        // create one — refused with both surfaces and both env spellings
        // named (design D1).
        if let Some(path) = &self.project.path
            && path.as_os_str().is_empty()
        {
            return Err(ConfigError::Invalid(
                "[project] `path` must not be empty".to_string(),
            ));
        }
        if let Some(root) = &self.projects.root
            && root.as_os_str().is_empty()
        {
            return Err(ConfigError::Invalid(
                "[projects] `root` must not be empty".to_string(),
            ));
        }
        if self.project.path.is_none() && self.projects.root.is_none() {
            return Err(ConfigError::Invalid(
                "missing [project] `path` and [projects] `root`: bind a factory project by path \
                 or configure the projects root projects are created under (unicron.toml \
                 sections, or UNICRON_PROJECT_PATH / UNICRON_PROJECTS_ROOT)"
                    .to_string(),
            ));
        }

        if self.sidecar_source().trim().is_empty() {
            return Err(ConfigError::Invalid(
                "missing [sidecar] `source`: agent guidance and guardrails load from the bestpractices sidecar, so it must be referenced"
                    .to_string(),
            ));
        }

        if let Some(model) = &self.defaults.model {
            validate_model(model, "defaults.model")?;
        }
        for role in ROLES {
            if let Some(role_config) = self.role_config(role)
                && let Some(model) = role_config.model.as_deref()
            {
                validate_model(model, &format!("roles.{role}"))?;
            }
        }

        for (key, value) in [
            ("endpoints.postgres", self.endpoints.postgres.as_deref()),
            ("endpoints.nats", self.endpoints.nats.as_deref()),
            ("endpoints.opencode", self.endpoints.opencode.as_deref()),
        ] {
            if value.is_some_and(|value| value.trim().is_empty()) {
                return Err(ConfigError::Invalid(format!("`{key}` must not be empty")));
            }
            // Authority validation (design D4): a URL that names a scheme
            // must also name a host. `http://` and `postgres://` used to
            // pass the check only to die later with worse errors
            // (`InvalidBaseUrl` at client construction, the autostart
            // "not a usable http(s) URL"); refusing them on the single load
            // path gives file, environment, and fallback values the same
            // early, named refusal.
            if let Some(url) = value
                && let Some(host) = url_host(url)
                && host.is_empty()
            {
                return Err(ConfigError::Invalid(format!(
                    "`{key}` URL `{url}` has no host: write the full endpoint URL \
                     (e.g. `http://localhost:4096`)"
                )));
            }
        }

        if let Some(bind) = &self.server.bind {
            validate_bind(bind)?;
        }

        if self.orchestration.failure_threshold == Some(0) {
            return Err(ConfigError::Invalid(
                "`orchestration.failure_threshold` must be at least 1: a threshold of 0 would \
                 escalate on the very first failure"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// Serializes this configuration as a `unicron.toml` document (used by
    /// `unicron init`).
    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        toml::to_string(self)
    }

    fn role_config(&self, role: Role) -> Option<&RoleConfig> {
        match role {
            Role::Planner => self.roles.planner.as_ref(),
            Role::UxResearcher => self.roles.ux_researcher.as_ref(),
            Role::ProductDesigner => self.roles.product_designer.as_ref(),
            Role::Gatekeeper => self.roles.gatekeeper.as_ref(),
            Role::Implementer => self.roles.implementer.as_ref(),
            Role::FrontendEngineer => self.roles.frontend_engineer.as_ref(),
            Role::DataEngineer => self.roles.data_engineer.as_ref(),
            Role::AiMlEngineer => self.roles.ai_ml_engineer.as_ref(),
            Role::PlatformEngineer => self.roles.platform_engineer.as_ref(),
            Role::SecurityEngineer => self.roles.security_engineer.as_ref(),
            Role::TechnicalWriter => self.roles.technical_writer.as_ref(),
            Role::Verifier => self.roles.verifier.as_ref(),
            Role::DevopsReleaseEngineer => self.roles.devops_release_engineer.as_ref(),
            Role::SiteReliabilityEngineer => self.roles.site_reliability_engineer.as_ref(),
            Role::SupportEngineer => self.roles.support_engineer.as_ref(),
            Role::PrivacyComplianceEngineer => self.roles.privacy_compliance_engineer.as_ref(),
        }
    }

    /// The resolved factory project directory (the OpenSpec root unicron
    /// drives). Relative `project.path` values resolve against the directory
    /// holding `unicron.toml`.
    pub fn project_path(&self) -> PathBuf {
        let base = self
            .config_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        match &self.project.path {
            Some(path) if path.is_absolute() => path.clone(),
            Some(path) => base.join(path),
            None => base,
        }
    }

    /// The projects root dashboard-created factory projects live under, when
    /// configured (`[projects]` `root`, or `UNICRON_PROJECTS_ROOT`).
    /// Relative values resolve against the directory holding `unicron.toml`,
    /// exactly like `project_path()`.
    pub fn projects_root(&self) -> Option<PathBuf> {
        let base = self
            .config_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        match &self.projects.root {
            Some(root) if root.is_absolute() => Some(root.clone()),
            Some(root) => Some(base.join(root)),
            None => None,
        }
    }

    /// Directory that contained `unicron.toml`, when loaded from disk.
    pub fn config_dir(&self) -> Option<&Path> {
        self.config_dir.as_deref()
    }

    /// The bestpractices sidecar reference (validated non-empty at load).
    pub fn sidecar_source(&self) -> &str {
        self.sidecar.source.as_deref().unwrap_or_default()
    }

    /// Postgres endpoint, if configured (no built-in default).
    pub fn postgres_url(&self) -> Option<&str> {
        self.endpoints.postgres.as_deref()
    }

    /// NATS endpoint, if configured (no built-in default).
    pub fn nats_url(&self) -> Option<&str> {
        self.endpoints.nats.as_deref()
    }

    /// OpenCode endpoint; built-in default applies when neither file nor
    /// environment set it.
    pub fn opencode_base_url(&self) -> &str {
        self.endpoints
            .opencode
            .as_deref()
            .unwrap_or(DEFAULT_OPENCODE_BASE_URL)
    }

    /// Dashboard bind address; built-in loopback default applies when neither
    /// file nor environment set it.
    pub fn bind_addr(&self) -> &str {
        self.server.bind.as_deref().unwrap_or(DEFAULT_BIND)
    }

    /// The consecutive-failure threshold override for the
    /// repeatedly-failing-loop escalation; `None` means the core default
    /// applies (`core::DEFAULT_FAILURE_THRESHOLD`).
    pub fn failure_threshold(&self) -> Option<u32> {
        self.orchestration.failure_threshold
    }

    /// The effective active-ticket window resolved from
    /// `UNICRON_ACTIVE_TICKETS` at load time (default
    /// [`DEFAULT_ACTIVE_TICKETS`], range `1..=MAX_ACTIVE_TICKETS`).
    pub fn active_ticket_limit(&self) -> Result<usize, ConfigError> {
        let Some(value) = self.resolved_active_ticket_limit else {
            return Ok(DEFAULT_ACTIVE_TICKETS);
        };
        if value == 0 || value > MAX_ACTIVE_TICKETS {
            return Err(ConfigError::Invalid(format!(
                "`{ENV_ACTIVE_TICKETS}` value `{value}` is outside the accepted range 1..=8 \
                 (allowed: 1..={MAX_ACTIVE_TICKETS})"
            )));
        }
        Ok(value)
    }

    /// The explicit `UNICRON_TERMINAL` override captured at load time:
    /// `Some(true)`/`Some(false)` for an explicit enabling/disabling value,
    /// and `None` when the variable was unset or blank (the default-enabled
    /// state, or a persisted UI opt-out, applies).
    pub fn terminal_env_override(&self) -> Result<Option<bool>, ConfigError> {
        Ok(self.resolved_terminal_env_override)
    }

    /// The effective instance default, including the built-in fallback.
    pub fn default_model(&self) -> &str {
        self.defaults.model.as_deref().unwrap_or(DEFAULT_MODEL)
    }

    /// The model a role runs with: its `[roles.<role>]` override, else the
    /// `[defaults]` instance default, else the built-in default.
    pub fn effective_model(&self, role: Role) -> Result<&str, ConfigError> {
        self.effective_model_with_source(role)
            .map(|(model, _)| model)
    }

    /// [`Config::effective_model`] plus where the model came from.
    pub fn effective_model_with_source(
        &self,
        role: Role,
    ) -> Result<(&str, ModelSource), ConfigError> {
        if let Some(model) = self
            .role_config(role)
            .and_then(|role_config| role_config.model.as_deref())
        {
            return Ok((model, ModelSource::RoleOverride));
        }
        if let Some(model) = self.defaults.model.as_deref() {
            return Ok((model, ModelSource::InstanceDefault));
        }
        Ok((self.default_model(), ModelSource::Builtin))
    }

    /// Legacy `selection_model` keys are accepted for parse compatibility but
    /// ignored: no role has an effective selection model.
    pub fn selection_model(&self, _role: Role) -> Option<&str> {
        None
    }

    /// Legacy `selection_model` lookups always report the task-model fallback
    /// and no effective selection model.
    pub fn selection_model_with_source(&self, _role: Role) -> (Option<&str>, SelectionModelSource) {
        (None, SelectionModelSource::RoleModelFallback)
    }

    /// Every legacy `selection_model` key present in configuration, in
    /// deterministic order, with its configured value and provenance.
    pub fn ignored_selection_models(&self) -> Vec<IgnoredSelectionModel> {
        let provenance = self
            .config_dir
            .as_ref()
            .map(|dir| dir.join(CONFIG_FILE_NAME).display().to_string())
            .unwrap_or_else(|| CONFIG_FILE_NAME.to_string());
        let mut ignored = Vec::new();
        if let Some(value) = self.defaults.selection_model.as_deref() {
            ignored.push(IgnoredSelectionModel {
                key: "defaults.selection_model".to_string(),
                value: value.to_string(),
                provenance: provenance.clone(),
            });
        }
        for role in ROLES {
            if let Some(role_config) = self.role_config(role)
                && let Some(value) = role_config.selection_model.as_deref()
            {
                ignored.push(IgnoredSelectionModel {
                    key: format!("roles.{role}.selection_model"),
                    value: value.to_string(),
                    provenance: provenance.clone(),
                });
            }
        }
        ignored
    }
}

fn roles_are_default(roles: &RolesConfig) -> bool {
    roles.planner.is_none()
        && roles.ux_researcher.is_none()
        && roles.product_designer.is_none()
        && roles.gatekeeper.is_none()
        && roles.implementer.is_none()
        && roles.frontend_engineer.is_none()
        && roles.data_engineer.is_none()
        && roles.ai_ml_engineer.is_none()
        && roles.platform_engineer.is_none()
        && roles.security_engineer.is_none()
        && roles.technical_writer.is_none()
        && roles.verifier.is_none()
        && roles.devops_release_engineer.is_none()
        && roles.site_reliability_engineer.is_none()
        && roles.support_engineer.is_none()
        && roles.privacy_compliance_engineer.is_none()
}

fn validate_model(model: &str, key: &str) -> Result<(), ConfigError> {
    let expected = "expected `<provider>/<model>` with an optional `#<variant>` suffix";
    if model.trim().is_empty() {
        return Err(ConfigError::Invalid(format!(
            "`{key}` must not be empty: {expected}"
        )));
    }
    if model.chars().any(char::is_whitespace) {
        return Err(ConfigError::Invalid(format!(
            "`{key}` model `{model}` must not contain whitespace: {expected}"
        )));
    }
    if model.matches('#').count() > 1 {
        return Err(ConfigError::Invalid(format!(
            "`{key}` model `{model}` must contain at most one `#` variant separator: {expected}"
        )));
    }
    let (base, variant) = match model.split_once('#') {
        Some((base, variant)) => (base, Some(variant)),
        None => (model, None),
    };
    if variant.is_some_and(str::is_empty) {
        return Err(ConfigError::Invalid(format!(
            "`{key}` model `{model}` has an empty `#<variant>`: {expected}"
        )));
    }
    let Some((provider, model_id)) = base.split_once('/') else {
        return Err(ConfigError::Invalid(format!(
            "`{key}` model `{model}` is missing a provider prefix: {expected}"
        )));
    };
    if provider.is_empty() || model_id.is_empty() {
        return Err(ConfigError::Invalid(format!(
            "`{key}` model `{model}` must have non-empty provider and model parts: {expected}"
        )));
    }
    Ok(())
}

fn validate_bind(bind: &str) -> Result<(), ConfigError> {
    let invalid = || {
        ConfigError::Invalid(format!(
            "`server.bind` value `{bind}` is not a valid bind address: expected `<host>:<port>`"
        ))
    };
    let Some((host, port)) = bind.rsplit_once(':') else {
        return Err(invalid());
    };
    if host.is_empty() || port.is_empty() || port.parse::<u16>().is_err() {
        return Err(invalid());
    }
    Ok(())
}

/// The host of a `scheme://…` URL's authority (userinfo stripped), `None`
/// when the value carries no `scheme://` prefix at all. Hand-parsed like
/// `opencode::parse_host_port` — the config crate has no URL dependency —
/// but scheme-agnostic, so postgres/nats endpoints get the same check as
/// the http(s) ones. Scheme-less values are left alone: their consumers
/// already refuse them with their own errors, and the authority check only
/// exists to catch URLs that name a scheme but no host.
fn url_host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if let Some(bracketed) = authority.strip_prefix('[') {
        return Some(bracketed.split_once(']').map_or("", |(host, _)| host));
    }
    Some(authority.split(':').next().unwrap_or_default())
}

/// The Postgres connection-pool size: `UNICRON_PG_MAX_CONNECTIONS` when set
/// (and non-empty), else [`DEFAULT_PG_MAX_CONNECTIONS`]. An unparsable or
/// zero value is a startup error naming the variable — unlike the reconcile
/// knob's silent fallback, a pool size that silently did not apply would
/// change how much concurrent load the database takes, and a pool of zero
/// could never serve a query at all.
pub fn pg_max_connections(env: &dyn EnvSource) -> Result<u32, ConfigError> {
    let Some(raw) = env.get(ENV_PG_MAX_CONNECTIONS) else {
        return Ok(DEFAULT_PG_MAX_CONNECTIONS);
    };
    let parsed = raw.parse::<u32>().map_err(|_| {
        invalid_env_value(
            ENV_PG_MAX_CONNECTIONS,
            &raw,
            "a positive integer (connection-pool size)",
        )
    })?;
    if parsed == 0 {
        return Err(ConfigError::Invalid(format!(
            "`{ENV_PG_MAX_CONNECTIONS}` must be at least 1: a pool of 0 connections can never \
             serve a query"
        )));
    }
    Ok(parsed)
}

/// Resolved per-role worker counts for the orchestrator's role runners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleWorkers {
    counts: [usize; ROLES.len()],
}

impl Default for RoleWorkers {
    fn default() -> Self {
        let mut counts = [DEFAULT_ROLE_WORKERS; ROLES.len()];
        counts[role_index(Role::Planner)] = DEFAULT_PLANNER_WORKERS;
        Self { counts }
    }
}

impl RoleWorkers {
    /// Worker count resolved for `role`.
    pub fn for_role(&self, role: Role) -> usize {
        self.counts[role_index(role)]
    }

    fn set(&mut self, role: Role, count: usize) {
        self.counts[role_index(role)] = count;
    }
}

fn role_index(role: Role) -> usize {
    ROLES
        .iter()
        .position(|candidate| *candidate == role)
        .expect("ROLES lists every role")
}

fn max_workers_for_role(role: Role) -> usize {
    if matches!(role, Role::Planner) {
        MAX_PLANNER_WORKERS
    } else {
        MAX_ROLE_WORKERS
    }
}

fn apply_role_worker_overrides(env: &dyn EnvSource) -> Result<RoleWorkers, ConfigError> {
    let mut workers = RoleWorkers::default();
    let Some(raw) = env.get(ENV_ROLE_WORKERS) else {
        return Ok(workers);
    };
    if raw.trim().is_empty() {
        return Ok(workers);
    }
    let mut seen = [false; ROLES.len()];
    for entry in raw
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        let Some((role_name, count_raw)) = entry.split_once('=') else {
            return Err(ConfigError::Invalid(format!(
                "`{ENV_ROLE_WORKERS}` entry `{entry}` is malformed: expected `role=count`"
            )));
        };
        let role_name = role_name.trim();
        let count_raw = count_raw.trim();
        let Some(role) = Role::parse(role_name) else {
            return Err(ConfigError::Invalid(format!(
                "`{ENV_ROLE_WORKERS}` names unknown role `{role_name}` in entry `{entry}`"
            )));
        };
        let index = role_index(role);
        if seen[index] {
            return Err(ConfigError::Invalid(format!(
                "`{ENV_ROLE_WORKERS}` duplicates role `{role_name}` in entry `{entry}`"
            )));
        }
        seen[index] = true;
        if count_raw.is_empty() {
            return Err(ConfigError::Invalid(format!(
                "`{ENV_ROLE_WORKERS}` entry `{entry}` is missing a worker count: expected \
                 `{role_name}=<count>`"
            )));
        }
        let count = count_raw.parse::<usize>().map_err(|_| {
            ConfigError::Invalid(format!(
                "`{ENV_ROLE_WORKERS}` value `{count_raw}` for role `{role_name}` is not an integer"
            ))
        })?;
        let max = max_workers_for_role(role);
        if count == 0 || count > max {
            return Err(ConfigError::Invalid(format!(
                "`{ENV_ROLE_WORKERS}` value `{count_raw}` for role `{role_name}` is outside the \
                 accepted range 1..={max}"
            )));
        }
        workers.set(role, count);
    }
    Ok(workers)
}

/// Resolves every role's worker count from the environment.
///
/// Starts from the defaults (planner [`DEFAULT_PLANNER_WORKERS`], every other
/// role 1), applies [`ENV_ROLE_WORKERS`] `role=count` overrides, then applies
/// the legacy [`ENV_PLANNER_WORKERS`] knob for the planner last so existing
/// deployments keep exact precedence and validation/error messages. Planner
/// entries in either variable are bounded to `1..=MAX_PLANNER_WORKERS`; every
/// other role to `1..=MAX_ROLE_WORKERS`.
pub fn role_workers(env: &dyn EnvSource) -> Result<RoleWorkers, ConfigError> {
    let mut workers = apply_role_worker_overrides(env)?;
    if env.get(ENV_PLANNER_WORKERS).is_some() {
        let planner = planner_workers(env)?;
        workers.set(Role::Planner, planner);
    }
    Ok(workers)
}

/// The bounded planner worker count: `UNICRON_PLANNER_WORKERS` when set (and
/// non-empty), else [`DEFAULT_PLANNER_WORKERS`]. The accepted range is
/// `1..=MAX_PLANNER_WORKERS`; an unparsable, zero, or over-limit value is a
/// startup error naming the variable and the accepted range.
pub fn planner_workers(env: &dyn EnvSource) -> Result<usize, ConfigError> {
    let Some(raw) = env.get(ENV_PLANNER_WORKERS) else {
        return Ok(DEFAULT_PLANNER_WORKERS);
    };
    let parsed = raw.parse::<usize>().map_err(|_| {
        invalid_env_value(
            ENV_PLANNER_WORKERS,
            &raw,
            "an integer planner worker count in the accepted range 1..=4",
        )
    })?;
    if parsed == 0 || parsed > MAX_PLANNER_WORKERS {
        return Err(ConfigError::Invalid(format!(
            "`{ENV_PLANNER_WORKERS}` value `{raw}` is outside the accepted range 1..=4 \
             (allowed: 1..={MAX_PLANNER_WORKERS})"
        )));
    }
    Ok(parsed)
}

/// The role-runner poll interval: `UNICRON_RUNNER_POLL_MS` (milliseconds)
/// when set (and non-empty), else `default` — the runner's own
/// `DEFAULT_RUNNER_POLL_MS`, passed in by the wiring so the cadence has one
/// owner. An unparsable or zero value is a startup error naming the
/// variable: a zero interval would busy-loop the queue, not speed up the
/// factory.
pub fn runner_poll_ms(env: &dyn EnvSource, default: Duration) -> Result<Duration, ConfigError> {
    let Some(raw) = env.get(ENV_RUNNER_POLL_MS) else {
        return Ok(default);
    };
    let parsed = raw.parse::<u64>().map_err(|_| {
        invalid_env_value(
            ENV_RUNNER_POLL_MS,
            &raw,
            "a positive integer (milliseconds between runner polls)",
        )
    })?;
    if parsed == 0 {
        return Err(ConfigError::Invalid(format!(
            "`{ENV_RUNNER_POLL_MS}` must be at least 1: a 0 ms poll interval is a busy loop"
        )));
    }
    Ok(Duration::from_millis(parsed))
}

/// The per-project active-ticket window: `UNICRON_ACTIVE_TICKETS` when set
/// (and non-blank), else [`DEFAULT_ACTIVE_TICKETS`]. Accepted values are
/// integers in `1..=MAX_ACTIVE_TICKETS`; a malformed, zero, or over-limit
/// value is a startup error naming the variable and the accepted range.
pub fn active_ticket_limit(env: &dyn EnvSource) -> Result<usize, ConfigError> {
    let Some(raw) = env.get(ENV_ACTIVE_TICKETS) else {
        return Ok(DEFAULT_ACTIVE_TICKETS);
    };
    let value = raw.trim();
    if value.is_empty() {
        return Ok(DEFAULT_ACTIVE_TICKETS);
    }
    let parsed = value.parse::<usize>().map_err(|_| {
        invalid_env_value(
            ENV_ACTIVE_TICKETS,
            &raw,
            "an integer active-ticket limit in the accepted range 1..=8",
        )
    })?;
    if parsed == 0 || parsed > MAX_ACTIVE_TICKETS {
        return Err(ConfigError::Invalid(format!(
            "`{ENV_ACTIVE_TICKETS}` value `{raw}` is outside the accepted range 1..=8 \
             (allowed: 1..={MAX_ACTIVE_TICKETS})"
        )));
    }
    Ok(parsed)
}

/// Whether the host terminal is enabled (`UNICRON_TERMINAL`).
///
/// Enabled by default: unset, empty, or blank resolves to `true`. Accepted
/// values are trimmed and matched case-insensitively: `1`, `true`, `yes`, and
/// `on` explicitly enable the terminal; `0`, `false`, `no`, and `off`
/// explicitly disable it. Any other value is a startup error naming the
/// variable and the accepted values.
pub fn terminal_enabled(env: &dyn EnvSource) -> Result<bool, ConfigError> {
    Ok(terminal_env_override(env)?.unwrap_or(true))
}

/// The explicit `UNICRON_TERMINAL` environment override, distinguishing an
/// explicit enabling/disabling value from unset or blank.
///
/// Returns `Some(true)` for case-insensitive trimmed `1`, `true`, `yes`, or
/// `on`, `Some(false)` for `0`, `false`, `no`, or `off`, and `None` when the
/// variable is unset, empty, or whitespace-only. Any other value refuses
/// startup naming the variable and the accepted values.
pub fn terminal_env_override(env: &dyn EnvSource) -> Result<Option<bool>, ConfigError> {
    let Some(raw) = env.get(ENV_TERMINAL) else {
        return Ok(None);
    };
    let value = raw.trim().to_ascii_lowercase();
    match value.as_str() {
        "" => Ok(None),
        "0" | "false" | "no" | "off" => Ok(Some(false)),
        "1" | "true" | "yes" | "on" => Ok(Some(true)),
        _ => Err(ConfigError::Invalid(format!(
            "`{ENV_TERMINAL}` value `{raw}` is not a usable value: expected one of \
             `1`, `true`, `yes`, `on` (enable) or `0`, `false`, `no`, `off` (disable)"
        ))),
    }
}

/// Additional trusted hostnames/IPs for the opt-in host terminal
/// (`UNICRON_TERMINAL_ALLOWED_HOSTS`), parsed from a comma-separated list.
/// Blank entries are ignored; an unset or empty variable yields no extra
/// entries (the server still trusts loopback names/IPs and any IP-literal host
/// by default).
pub fn terminal_allowed_hosts(env: &dyn EnvSource) -> Vec<String> {
    let Some(raw) = env.get(ENV_TERMINAL_ALLOWED_HOSTS) else {
        return Vec::new();
    };
    raw.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The startup error for an environment knob whose value cannot be used:
/// names the variable and the expected format (the spec requires startup to
/// refuse with both).
fn invalid_env_value(name: &str, raw: &str, expected: &str) -> ConfigError {
    ConfigError::Invalid(format!(
        "`{name}` value `{raw}` is not a usable value: expected {expected}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("unicron-config-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn write_config(dir: &Path, contents: &str) {
        std::fs::write(dir.join(CONFIG_FILE_NAME), contents).expect("write unicron.toml");
    }

    const MINIMAL: &str = "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/deepseek-v4.1-flash-free\"

[sidecar]
source = \"/tmp/bestpractices\"
";

    const WITH_ENDPOINTS: &str = "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/deepseek-v4.1-flash-free\"

[endpoints]
postgres = \"postgres://file/db\"
nats = \"nats://file:4222\"
opencode = \"http://file:4096\"

[server]
bind = \"127.0.0.1:9000\"

[sidecar]
source = \"/tmp/bestpractices\"
";

    /// The OpenCode endpoint written without a port — legal in the file, and
    /// the load path must pin it to OpenCode's default before anything dials
    /// or spawns it.
    const PORTLESS_OPENCODE: &str = "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/deepseek-v4.1-flash-free\"

[endpoints]
opencode = \"http://file\"

[server]
bind = \"127.0.0.1:9000\"

[sidecar]
source = \"/tmp/bestpractices\"
";

    #[test]
    fn opencode_url_without_a_port_gets_the_default() {
        let dir = temp_dir("portless-opencode");
        write_config(&dir, PORTLESS_OPENCODE);
        let config = Config::load_from(&dir).expect("load");
        // Every consumer — HTTP client, spawn, poll — sees the same
        // explicit port.
        assert_eq!(config.opencode_base_url(), "http://file:4096");
    }

    #[test]
    fn builtin_defaults_apply_when_file_omits_values() {
        let dir = temp_dir("defaults");
        write_config(&dir, MINIMAL);
        let config = Config::load_from(&dir).expect("load");

        assert_eq!(config.opencode_base_url(), DEFAULT_OPENCODE_BASE_URL);
        assert_eq!(config.bind_addr(), DEFAULT_BIND);
        assert_eq!(config.postgres_url(), None);
        assert_eq!(config.nats_url(), None);
        assert_eq!(config.failure_threshold(), None);
        assert_eq!(config.sources.opencode, ValueSource::Builtin);
        assert_eq!(config.sources.bind, ValueSource::Builtin);
        assert_eq!(config.sources.postgres, ValueSource::Builtin);
        assert_eq!(config.config_dir(), Some(dir.as_path()));
        // MINIMAL configures `[defaults]` `model` from the file.
        assert_eq!(config.sources.default_model, ValueSource::File);

        for role in ROLES {
            assert_eq!(
                config.effective_model(role).expect("effective model"),
                "opencode/deepseek-v4.1-flash-free"
            );
            let (model, source) = config
                .effective_model_with_source(role)
                .expect("with source");
            assert_eq!(model, "opencode/deepseek-v4.1-flash-free");
            assert_eq!(source, ModelSource::InstanceDefault);
        }
    }

    #[test]
    fn role_override_wins_over_instance_default() {
        let dir = temp_dir("override");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/deepseek-v4.1-flash-free\"

[roles.verifier]
model = \"anthropic/claude-sonnet-4\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load");

        let (verifier, source) = config
            .effective_model_with_source(Role::Verifier)
            .expect("verifier");
        assert_eq!(verifier, "anthropic/claude-sonnet-4");
        assert_eq!(source, ModelSource::RoleOverride);

        let (planner, source) = config
            .effective_model_with_source(Role::Planner)
            .expect("planner");
        assert_eq!(planner, "opencode/deepseek-v4.1-flash-free");
        assert_eq!(source, ModelSource::InstanceDefault);
    }

    #[test]
    fn env_default_model_beats_the_file() {
        let dir = temp_dir("env-model");
        write_config(&dir, MINIMAL);
        let env = StaticEnv(&[(ENV_DEFAULT_MODEL, "opencode/mimo-v2.6-flash-free")]);
        let config = Config::load_from_with(&dir, &env).expect("load");

        assert_eq!(
            config.defaults.model.as_deref(),
            Some("opencode/mimo-v2.6-flash-free")
        );
        assert_eq!(config.sources.default_model, ValueSource::Env);
    }

    #[test]
    fn empty_env_default_model_means_unset() {
        let dir = temp_dir("env-model-empty");
        write_config(
            &dir,
            &MINIMAL.replace(
                "opencode/deepseek-v4.1-flash-free",
                "opencode/mimo-v2.6-flash-free",
            ),
        );
        let env = StaticEnv(&[(ENV_DEFAULT_MODEL, "")]);
        let config = Config::load_from_with(&dir, &env).expect("load");

        // The file value survives; the empty override is treated as unset.
        assert_eq!(
            config.defaults.model.as_deref(),
            Some("opencode/mimo-v2.6-flash-free")
        );
        assert_eq!(config.sources.default_model, ValueSource::File);
    }

    #[test]
    fn env_planner_model_overrides_file_and_default_for_planner_only() {
        // A file with both an instance default and a planner override, plus
        // another role's own override: the env planner model wins for planner
        // and leaves every other role alone.
        let dir = temp_dir("env-planner-model");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/default-model\"

[roles.planner]
model = \"opencode/file-planner\"

[roles.verifier]
model = \"anthropic/claude-sonnet-4\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let env = StaticEnv(&[(
            ENV_PLANNER_MODEL,
            "litellm/deepseek-ai/DeepSeek-V4-Flash#low",
        )]);
        let config = Config::load_from_with(&dir, &env).expect("load");

        let (planner, source) = config
            .effective_model_with_source(Role::Planner)
            .expect("planner");
        assert_eq!(planner, "litellm/deepseek-ai/DeepSeek-V4-Flash#low");
        assert_eq!(source, ModelSource::RoleOverride);
        assert_eq!(
            config
                .roles
                .planner
                .as_ref()
                .and_then(|r| r.model.as_deref()),
            Some("litellm/deepseek-ai/DeepSeek-V4-Flash#low")
        );
        assert_eq!(
            config.effective_model(Role::Verifier).expect("verifier"),
            "anthropic/claude-sonnet-4"
        );
        assert_eq!(
            config
                .effective_model(Role::Implementer)
                .expect("implementer"),
            "opencode/default-model"
        );

        // Without a file planner override, the env still wins over the
        // instance default for planner while other roles keep the default.
        let dir_default = temp_dir("env-planner-model-default");
        write_config(&dir_default, MINIMAL);
        let config = Config::load_from_with(&dir_default, &env).expect("load default");
        let (planner, source) = config
            .effective_model_with_source(Role::Planner)
            .expect("planner default");
        assert_eq!(planner, "litellm/deepseek-ai/DeepSeek-V4-Flash#low");
        assert_eq!(source, ModelSource::RoleOverride);
        let (implementer, source) = config
            .effective_model_with_source(Role::Implementer)
            .expect("implementer default");
        assert_eq!(implementer, "opencode/deepseek-v4.1-flash-free");
        assert_eq!(source, ModelSource::InstanceDefault);
    }

    #[test]
    fn empty_env_planner_model_means_unset_and_falls_back() {
        let dir = temp_dir("env-planner-model-empty");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/default-model\"

[roles.planner]
model = \"opencode/file-planner#low\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let env = StaticEnv(&[(ENV_PLANNER_MODEL, "")]);
        let config = Config::load_from_with(&dir, &env).expect("load");
        let (planner, source) = config
            .effective_model_with_source(Role::Planner)
            .expect("planner");
        assert_eq!(planner, "opencode/file-planner#low");
        assert_eq!(source, ModelSource::RoleOverride);

        // Without a file planner override the empty env still falls through
        // to the instance default.
        let dir_default = temp_dir("env-planner-model-empty-default");
        write_config(&dir_default, MINIMAL);
        let config = Config::load_from_with(&dir_default, &env).expect("load default");
        let (planner, source) = config
            .effective_model_with_source(Role::Planner)
            .expect("planner default");
        assert_eq!(planner, "opencode/deepseek-v4.1-flash-free");
        assert_eq!(source, ModelSource::InstanceDefault);
    }

    #[test]
    fn malformed_env_planner_model_is_rejected_naming_the_planner_path() {
        let dir = temp_dir("env-planner-model-invalid");
        write_config(&dir, MINIMAL);
        let env = StaticEnv(&[(ENV_PLANNER_MODEL, "not-a-model")]);
        let error = Config::load_from_with(&dir, &env).expect_err("malformed planner model");
        assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains("roles.planner"), "{message}");
        assert!(message.contains("not-a-model"), "{message}");
    }

    #[test]
    fn role_section_without_model_falls_back_to_default() {
        let dir = temp_dir("empty-role");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/deepseek-v4.1-flash-free\"

[roles.planner]

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load");
        let (model, source) = config
            .effective_model_with_source(Role::Planner)
            .expect("planner");
        assert_eq!(model, "opencode/deepseek-v4.1-flash-free");
        assert_eq!(source, ModelSource::InstanceDefault);
    }

    #[test]
    fn environment_overrides_take_precedence_over_file() {
        let dir = temp_dir("env");
        write_config(&dir, WITH_ENDPOINTS);
        let env = StaticEnv(&[
            (ENV_PROJECT_PATH, "/shared/factory"),
            (ENV_DATABASE_URL, "postgres://env/db"),
            (ENV_NATS_URL, "nats://env:4222"),
            (ENV_OPENCODE_BASE_URL, "http://env:4096"),
            (ENV_BIND, "0.0.0.0:9000"),
        ]);
        let config = Config::load_from_with(&dir, &env).expect("load");

        assert_eq!(config.project_path(), PathBuf::from("/shared/factory"));
        assert_eq!(config.postgres_url(), Some("postgres://env/db"));
        assert_eq!(config.nats_url(), Some("nats://env:4222"));
        assert_eq!(config.opencode_base_url(), "http://env:4096");
        assert_eq!(config.bind_addr(), "0.0.0.0:9000");
        assert_eq!(config.sources.postgres, ValueSource::Env);
        assert_eq!(config.sources.nats, ValueSource::Env);
        assert_eq!(config.sources.opencode, ValueSource::Env);
        assert_eq!(config.sources.bind, ValueSource::Env);
    }

    #[test]
    fn empty_environment_values_count_as_unset() {
        let dir = temp_dir("env-empty");
        write_config(&dir, WITH_ENDPOINTS);
        let env = StaticEnv(&[
            (ENV_PROJECT_PATH, ""),
            (ENV_DATABASE_URL, ""),
            (ENV_NATS_URL, ""),
            (ENV_OPENCODE_BASE_URL, ""),
            (ENV_BIND, ""),
        ]);
        let config = Config::load_from_with(&dir, &env).expect("load");

        // Every empty override falls through to the file's value.
        assert_eq!(config.project_path(), PathBuf::from("/tmp/factory"));
        assert_eq!(config.postgres_url(), Some("postgres://file/db"));
        assert_eq!(config.nats_url(), Some("nats://file:4222"));
        assert_eq!(config.opencode_base_url(), "http://file:4096");
        assert_eq!(config.bind_addr(), "127.0.0.1:9000");
        assert_eq!(config.sources.postgres, ValueSource::File);
        assert_eq!(config.sources.bind, ValueSource::File);
    }

    #[test]
    fn pg_max_connections_knob_parses_or_refuses() {
        // Absent — and empty (the shared empty-means-unset rule) — resolves
        // to the built-in default.
        assert_eq!(
            pg_max_connections(&StaticEnv(&[])).expect("absent"),
            DEFAULT_PG_MAX_CONNECTIONS
        );
        assert_eq!(
            pg_max_connections(&StaticEnv(&[(ENV_PG_MAX_CONNECTIONS, "")])).expect("empty"),
            DEFAULT_PG_MAX_CONNECTIONS
        );
        // A valid override passes through.
        assert_eq!(
            pg_max_connections(&StaticEnv(&[(ENV_PG_MAX_CONNECTIONS, "20")])).expect("20"),
            20
        );
        // Unparsable: refused, naming the variable and its format.
        let error = pg_max_connections(&StaticEnv(&[(ENV_PG_MAX_CONNECTIONS, "abc")]))
            .expect_err("unparsable");
        let message = error.to_string();
        assert!(message.contains(ENV_PG_MAX_CONNECTIONS), "{message}");
        assert!(message.contains("abc"), "{message}");
        assert!(message.contains("positive integer"), "{message}");
        // Zero can never serve a query; refused the same way.
        let error = pg_max_connections(&StaticEnv(&[(ENV_PG_MAX_CONNECTIONS, "0")]))
            .expect_err("zero pool");
        assert!(
            error.to_string().contains(ENV_PG_MAX_CONNECTIONS),
            "{error}"
        );
    }

    #[test]
    fn runner_poll_ms_knob_parses_or_refuses() {
        let default = Duration::from_millis(250);
        // Absent — and empty — resolves to the passed-in default.
        assert_eq!(
            runner_poll_ms(&StaticEnv(&[]), default).expect("absent"),
            default
        );
        assert_eq!(
            runner_poll_ms(&StaticEnv(&[(ENV_RUNNER_POLL_MS, "")]), default).expect("empty"),
            default
        );
        // A valid override wins.
        assert_eq!(
            runner_poll_ms(&StaticEnv(&[(ENV_RUNNER_POLL_MS, "100")]), default).expect("100"),
            Duration::from_millis(100)
        );
        // Unparsable: refused, naming the variable and its format.
        let error = runner_poll_ms(&StaticEnv(&[(ENV_RUNNER_POLL_MS, "abc")]), default)
            .expect_err("unparsable");
        let message = error.to_string();
        assert!(message.contains(ENV_RUNNER_POLL_MS), "{message}");
        assert!(message.contains("abc"), "{message}");
        assert!(message.contains("milliseconds"), "{message}");
        // Zero is a busy loop; refused the same way.
        let error = runner_poll_ms(&StaticEnv(&[(ENV_RUNNER_POLL_MS, "0")]), default)
            .expect_err("zero interval");
        assert!(error.to_string().contains(ENV_RUNNER_POLL_MS), "{error}");
    }

    #[test]
    fn planner_workers_knob_parses_or_refuses() {
        // Absent — and empty — resolves to the built-in default.
        assert_eq!(
            planner_workers(&StaticEnv(&[])).expect("absent"),
            DEFAULT_PLANNER_WORKERS
        );
        assert_eq!(
            planner_workers(&StaticEnv(&[(ENV_PLANNER_WORKERS, "")])).expect("empty"),
            DEFAULT_PLANNER_WORKERS
        );
        // Every accepted bound passes through.
        assert_eq!(
            planner_workers(&StaticEnv(&[(ENV_PLANNER_WORKERS, "1")])).expect("1"),
            1
        );
        assert_eq!(
            planner_workers(&StaticEnv(&[(ENV_PLANNER_WORKERS, "2")])).expect("2"),
            2
        );
        assert_eq!(
            planner_workers(&StaticEnv(&[(ENV_PLANNER_WORKERS, "4")])).expect("4"),
            4
        );
        // Unparsable: refused, naming the variable, bad value, and range.
        let error =
            planner_workers(&StaticEnv(&[(ENV_PLANNER_WORKERS, "abc")])).expect_err("unparsable");
        assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains(ENV_PLANNER_WORKERS), "{message}");
        assert!(message.contains("abc"), "{message}");
        assert!(message.contains("1..=4"), "{message}");
        // Zero and over-limit values refuse startup naming the variable and
        // the accepted range.
        for value in ["0", "5"] {
            let error =
                planner_workers(&OneEnv(ENV_PLANNER_WORKERS, value)).expect_err("out of range");
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(ENV_PLANNER_WORKERS), "{message}");
            assert!(message.contains(value), "{message}");
            assert!(message.contains("1..=4"), "{message}");
        }
    }

    #[test]
    fn role_workers_defaults_and_empty_knobs() {
        let defaults = role_workers(&StaticEnv(&[])).expect("unset");
        assert_eq!(defaults.for_role(Role::Planner), DEFAULT_PLANNER_WORKERS);
        for role in ROLES {
            if role != Role::Planner {
                assert_eq!(defaults.for_role(role), 1, "{role}");
            }
        }
        assert_eq!(defaults, RoleWorkers::default());

        // Empty or whitespace-only values mean no overrides.
        for env in [
            StaticEnv(&[(ENV_ROLE_WORKERS, "")]),
            StaticEnv(&[(ENV_ROLE_WORKERS, ""), (ENV_PLANNER_WORKERS, "")]),
        ] {
            assert_eq!(
                role_workers(&env).expect("empty role workers"),
                RoleWorkers::default()
            );
        }
        assert_eq!(
            role_workers(&OneEnv(ENV_ROLE_WORKERS, "   ")).expect("whitespace"),
            RoleWorkers::default()
        );
    }

    #[test]
    fn role_workers_accepts_valid_overrides_including_all_roles() {
        let resolved = role_workers(&StaticEnv(&[(
            ENV_ROLE_WORKERS,
            "planner=4,product_designer=4,gatekeeper=3,implementer=2,ux_researcher=2",
        )]))
        .expect("example override");
        assert_eq!(resolved.for_role(Role::Planner), 4);
        assert_eq!(resolved.for_role(Role::ProductDesigner), 4);
        assert_eq!(resolved.for_role(Role::Gatekeeper), 3);
        assert_eq!(resolved.for_role(Role::Implementer), 2);
        assert_eq!(resolved.for_role(Role::UxResearcher), 2);
        assert_eq!(resolved.for_role(Role::FrontendEngineer), 1);

        // Every role can be overridden, up to each role's accepted maximum.
        let mut entries = Vec::new();
        let mut expected = Vec::new();
        for (position, role) in ROLES.into_iter().enumerate() {
            let count = if role == Role::Planner {
                MAX_PLANNER_WORKERS
            } else {
                (position % MAX_ROLE_WORKERS) + 1
            };
            entries.push(format!("{role}={count}"));
            expected.push((role, count));
        }
        let raw = entries.join(",");
        let resolved = role_workers(&OneEnv(ENV_ROLE_WORKERS, &raw)).expect("all roles");
        for (role, count) in expected {
            assert_eq!(resolved.for_role(role), count, "{role}");
        }

        // Whitespace around entries, role names, and counts is trimmed.
        let resolved = role_workers(&StaticEnv(&[(
            ENV_ROLE_WORKERS,
            " planner = 2 , ux_researcher = 5 , implementer = 8 ",
        )]))
        .expect("whitespace");
        assert_eq!(resolved.for_role(Role::Planner), 2);
        assert_eq!(resolved.for_role(Role::UxResearcher), 5);
        assert_eq!(resolved.for_role(Role::Implementer), 8);
        assert_eq!(resolved.for_role(Role::Gatekeeper), 1);
    }

    #[test]
    fn role_workers_refuses_duplicates_unknown_malformed_and_out_of_range() {
        // Duplicate entries (including with surrounding whitespace) refuse
        // startup naming the variable and offending role/value.
        for raw in [
            "implementer=2,implementer=3",
            " implementer = 2 , implementer = 3 ",
        ] {
            let error = role_workers(&OneEnv(ENV_ROLE_WORKERS, raw)).expect_err("duplicate");
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(ENV_ROLE_WORKERS), "{message}");
            assert!(message.contains("implementer"), "{message}");
            assert!(message.contains('3'), "{message}");
        }

        // Unknown role and malformed entries name the variable and the
        // offending text.
        for (raw, offending) in [
            ("reviewer=2", "reviewer"),
            ("implementer=2,reviewer=2", "reviewer"),
            ("planner", "planner"),
            ("planner=2=3", "2=3"),
            ("=2", "=2"),
        ] {
            let error = role_workers(&OneEnv(ENV_ROLE_WORKERS, raw)).expect_err(offending);
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(ENV_ROLE_WORKERS), "{message}");
            assert!(message.contains(offending), "{message}");
        }

        // Missing count and non-integer counts name the variable, role, and
        // offending value.
        for (raw, role, value) in [
            ("planner=", "planner", "planner="),
            ("planner=abc", "planner", "abc"),
            ("implementer=two", "implementer", "two"),
        ] {
            let error = role_workers(&OneEnv(ENV_ROLE_WORKERS, raw)).expect_err(value);
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(ENV_ROLE_WORKERS), "{message}");
            assert!(message.contains(role), "{message}");
            assert!(message.contains(value), "{message}");
        }

        // Zero, planner above 4, and non-planner above 8 refuse startup naming
        // the variable, role, value, and accepted range.
        for (raw, role, value, range) in [
            ("planner=0", "planner", "0", "1..=4"),
            ("planner=5", "planner", "5", "1..=4"),
            ("implementer=0", "implementer", "0", "1..=8"),
            ("implementer=9", "implementer", "9", "1..=8"),
            (
                "privacy_compliance_engineer=9",
                "privacy_compliance_engineer",
                "9",
                "1..=8",
            ),
        ] {
            let error = role_workers(&OneEnv(ENV_ROLE_WORKERS, raw)).expect_err(value);
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(ENV_ROLE_WORKERS), "{message}");
            assert!(message.contains(role), "{message}");
            assert!(message.contains(value), "{message}");
            assert!(message.contains(range), "{message}");
        }
    }

    #[test]
    fn role_workers_honours_legacy_planner_knob_last() {
        // Legacy planner knob alone still resolves and validates.
        let resolved =
            role_workers(&StaticEnv(&[(ENV_PLANNER_WORKERS, "2")])).expect("legacy planner");
        assert_eq!(resolved.for_role(Role::Planner), 2);
        assert_eq!(resolved.for_role(Role::Implementer), 1);

        // Without the legacy knob, the planner override from the generic knob
        // is preserved rather than reset to the default.
        let resolved = role_workers(&StaticEnv(&[(ENV_ROLE_WORKERS, "planner=2,implementer=4")]))
            .expect("generic planner");
        assert_eq!(resolved.for_role(Role::Planner), 2);
        assert_eq!(resolved.for_role(Role::Implementer), 4);

        // When both are set, the legacy variable is applied last and wins for
        // the planner while other roles keep their generic overrides.
        let resolved = role_workers(&StaticEnv(&[
            (ENV_ROLE_WORKERS, "planner=2,implementer=4"),
            (ENV_PLANNER_WORKERS, "4"),
        ]))
        .expect("legacy precedence");
        assert_eq!(resolved.for_role(Role::Planner), 4);
        assert_eq!(resolved.for_role(Role::Implementer), 4);
        assert_eq!(resolved.for_role(Role::Gatekeeper), 1);

        // Legacy validation still applies and errors name the legacy variable.
        for value in ["0", "5", "abc"] {
            let error = role_workers(&PairEnv(
                ENV_ROLE_WORKERS,
                "planner=2,implementer=4",
                ENV_PLANNER_WORKERS,
                value,
            ))
            .expect_err("invalid legacy planner");
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(ENV_PLANNER_WORKERS), "{message}");
            assert!(message.contains(value), "{message}");
            assert!(message.contains("1..=4"), "{message}");
        }
    }

    /// A single environment value backed by a runtime string, so table-driven
    /// tests can vary the value without needing a `'static` slice.
    struct OneEnv<'a>(&'a str, &'a str);

    impl EnvSource for OneEnv<'_> {
        fn get(&self, key: &str) -> Option<String> {
            (key == self.0 && !self.1.is_empty()).then(|| self.1.to_string())
        }
    }

    /// Two environment values backed by runtime strings.
    struct PairEnv<'a>(&'a str, &'a str, &'a str, &'a str);

    impl EnvSource for PairEnv<'_> {
        fn get(&self, key: &str) -> Option<String> {
            [(self.0, self.1), (self.2, self.3)]
                .into_iter()
                .find(|(name, value)| *name == key && !value.is_empty())
                .map(|(_, value)| value.to_string())
        }
    }

    #[test]
    fn session_scope_knob_defaults_to_ticket_and_accepts_role() {
        assert_eq!(
            session_scope(&StaticEnv(&[])).expect("unset"),
            SessionScope::Ticket
        );
        assert_eq!(
            session_scope(&StaticEnv(&[(ENV_SESSION_SCOPE, "")])).expect("empty"),
            SessionScope::Ticket
        );
        assert_eq!(
            session_scope(&OneEnv(ENV_SESSION_SCOPE, "   ")).expect("blank"),
            SessionScope::Ticket
        );
        for (raw, expected) in [
            ("ticket", SessionScope::Ticket),
            ("ROLE", SessionScope::Role),
            (" Role ", SessionScope::Role),
            ("TICKET", SessionScope::Ticket),
        ] {
            assert_eq!(
                session_scope(&OneEnv(ENV_SESSION_SCOPE, raw))
                    .unwrap_or_else(|error| panic!("`{raw}`: {error}")),
                expected
            );
        }
        let error = session_scope(&OneEnv(ENV_SESSION_SCOPE, "per-ticket"))
            .expect_err("invalid session scope");
        assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains(ENV_SESSION_SCOPE), "{message}");
        assert!(message.contains("per-ticket"), "{message}");
        assert!(message.contains("ticket"), "{message}");
        assert!(message.contains("role"), "{message}");
    }

    #[test]
    fn active_ticket_limit_knob_defaults_bounds_and_refuses_invalid() {
        // Absent, empty, and blank resolve to the built-in default of 3.
        assert_eq!(
            active_ticket_limit(&StaticEnv(&[])).expect("unset"),
            DEFAULT_ACTIVE_TICKETS
        );
        assert_eq!(DEFAULT_ACTIVE_TICKETS, 3);
        assert_eq!(
            active_ticket_limit(&StaticEnv(&[(ENV_ACTIVE_TICKETS, "")])).expect("empty"),
            DEFAULT_ACTIVE_TICKETS
        );
        assert_eq!(
            active_ticket_limit(&OneEnv(ENV_ACTIVE_TICKETS, "   ")).expect("blank"),
            DEFAULT_ACTIVE_TICKETS
        );

        // Every accepted bound and interior value passes through.
        for value in ["1", "2", "3", "7", "8", " 4 "] {
            let expected = value.trim().parse::<usize>().unwrap();
            assert_eq!(
                active_ticket_limit(&OneEnv(ENV_ACTIVE_TICKETS, value))
                    .unwrap_or_else(|error| panic!("`{value}`: {error}")),
                expected
            );
        }

        // Malformed, zero, and out-of-range values refuse startup naming the
        // variable, bad value, and accepted range.
        for value in ["abc", "0", "9", "-1", "3.5"] {
            let error = active_ticket_limit(&OneEnv(ENV_ACTIVE_TICKETS, value))
                .expect_err("invalid active-ticket limit");
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(ENV_ACTIVE_TICKETS), "{message}");
            assert!(message.contains(value), "{message}");
            assert!(message.contains("1..=8"), "{message}");
        }
    }

    #[test]
    fn active_ticket_limit_loads_defaults_override_and_validates_startup() {
        let dir = temp_dir("active-ticket-config");
        write_config(&dir, MINIMAL);

        // Unset and empty environment values leave the default in place and
        // preserve file provenance like every other environment-only knob.
        let config = Config::load_from_with(&dir, &StaticEnv(&[])).expect("unset");
        assert_eq!(config.active_ticket_limit().expect("default"), 3);
        assert_eq!(config.sources.project, ValueSource::File);
        assert_eq!(config.sources.default_model, ValueSource::File);
        assert_eq!(config.sources.bind, ValueSource::Builtin);

        let config =
            Config::load_from_with(&dir, &StaticEnv(&[(ENV_ACTIVE_TICKETS, "")])).expect("empty");
        assert_eq!(config.active_ticket_limit().expect("default"), 3);
        assert_eq!(config.sources.project, ValueSource::File);

        let config =
            Config::load_from_with(&dir, &StaticEnv(&[(ENV_ACTIVE_TICKETS, "8")])).expect("8");
        assert_eq!(config.active_ticket_limit().expect("override"), 8);

        // Bad values are caught by the load-time startup validation.
        for value in ["0", "9", "abc"] {
            let error = Config::load_from_with(&dir, &OneEnv(ENV_ACTIVE_TICKETS, value))
                .expect_err("invalid active-ticket value must refuse startup");
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(ENV_ACTIVE_TICKETS), "{message}");
            assert!(message.contains(value), "{message}");
            assert!(message.contains("1..=8"), "{message}");
        }
    }

    #[test]
    fn terminal_enabled_knob_defaults_enabled_and_parses() {
        // Unset, empty, and whitespace-only values enable the terminal by
        // default.
        assert!(terminal_enabled(&StaticEnv(&[])).expect("unset"));
        assert!(terminal_enabled(&StaticEnv(&[(ENV_TERMINAL, "")])).expect("empty"));
        assert!(terminal_enabled(&StaticEnv(&[(ENV_TERMINAL, "   ")])).expect("whitespace"));

        // Every accepted disabling spelling (case-insensitive, trimmed).
        for value in [
            "0", "false", "FALSE", "False", "no", "NO", "off", " off ", " oFf ",
        ] {
            assert!(
                !terminal_enabled(&OneEnv(ENV_TERMINAL, value))
                    .unwrap_or_else(|error| panic!("`{value}`: {error}")),
                "`{value}` should disable the terminal"
            );
        }

        // Every accepted enabling spelling (case-insensitive, trimmed).
        for value in [
            "1", "true", "TRUE", "True", "yes", "YES", "on", " on ", " oN ",
        ] {
            assert!(
                terminal_enabled(&OneEnv(ENV_TERMINAL, value))
                    .unwrap_or_else(|error| panic!("`{value}`: {error}")),
                "`{value}` should enable the terminal"
            );
        }

        // Unrecognized values refuse startup naming the variable and the
        // accepted values.
        for value in ["maybe", "2", "enabled", "truee"] {
            let error = terminal_enabled(&OneEnv(ENV_TERMINAL, value))
                .expect_err("invalid value must be refused");
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(ENV_TERMINAL), "{message}");
            assert!(message.contains(value), "{message}");
            assert!(message.contains("true"), "{message}");
            assert!(message.contains("false"), "{message}");
            assert!(message.contains("yes"), "{message}");
            assert!(message.contains("on"), "{message}");
        }
    }

    #[test]
    fn terminal_env_override_distinguishes_explicit_values_from_blank() {
        // Unset, empty, and whitespace-only all report no explicit override.
        assert_eq!(terminal_env_override(&StaticEnv(&[])).expect("unset"), None);
        assert_eq!(
            terminal_env_override(&StaticEnv(&[(ENV_TERMINAL, "")])).expect("empty"),
            None
        );
        assert_eq!(
            terminal_env_override(&StaticEnv(&[(ENV_TERMINAL, "   ")])).expect("blank"),
            None
        );

        for value in ["0", "false", "FALSE", "no", "off", " oFf "] {
            assert_eq!(
                terminal_env_override(&OneEnv(ENV_TERMINAL, value))
                    .unwrap_or_else(|error| panic!("`{value}`: {error}")),
                Some(false),
                "`{value}` should be an explicit disabling override"
            );
        }
        for value in ["1", "true", "TRUE", "yes", "on", " oN "] {
            assert_eq!(
                terminal_env_override(&OneEnv(ENV_TERMINAL, value))
                    .unwrap_or_else(|error| panic!("`{value}`: {error}")),
                Some(true),
                "`{value}` should be an explicit enabling override"
            );
        }
        for value in ["maybe", "2", "enabled"] {
            let error = terminal_env_override(&OneEnv(ENV_TERMINAL, value))
                .expect_err("invalid override must be refused");
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(ENV_TERMINAL), "{message}");
            assert!(message.contains(value), "{message}");
            assert!(message.contains("true"), "{message}");
            assert!(message.contains("false"), "{message}");
            assert!(message.contains("yes"), "{message}");
            assert!(message.contains("on"), "{message}");
        }

        // The Config method mirrors the load-time resolution: None for
        // unset/blank, Some for explicit environment values, and malformed
        // values refuse startup.
        let dir = temp_dir("terminal-override-config");
        write_config(&dir, MINIMAL);
        let config = Config::load_from_with(&dir, &StaticEnv(&[(ENV_TERMINAL, "  ")]))
            .expect("blank loads default");
        assert_eq!(config.terminal_env_override().expect("override"), None);
        let config = Config::load_from_with(&dir, &StaticEnv(&[(ENV_TERMINAL, "off")]))
            .expect("explicit disable loads");
        assert_eq!(
            config.terminal_env_override().expect("override"),
            Some(false)
        );
        let config = Config::load_from_with(&dir, &StaticEnv(&[(ENV_TERMINAL, "on")]))
            .expect("explicit enable loads");
        assert_eq!(
            config.terminal_env_override().expect("override"),
            Some(true)
        );
        let error = Config::load_from_with(&dir, &StaticEnv(&[(ENV_TERMINAL, "maybe")]))
            .expect_err("malformed terminal must refuse startup");
        assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains(ENV_TERMINAL), "{message}");
        assert!(message.contains("maybe"), "{message}");
    }

    #[test]
    fn terminal_allowed_hosts_parses_comma_separated_entries() {
        assert!(
            terminal_allowed_hosts(&StaticEnv(&[])).is_empty(),
            "unset allowlist has no extras"
        );
        assert!(
            terminal_allowed_hosts(&OneEnv(ENV_TERMINAL_ALLOWED_HOSTS, " , ")).is_empty(),
            "blank entries are ignored"
        );
        let hosts = terminal_allowed_hosts(&OneEnv(
            ENV_TERMINAL_ALLOWED_HOSTS,
            " dashboard.example , 192.168.0.26:8080,[::1]:9000 ,, ",
        ));
        assert_eq!(
            hosts,
            vec![
                "dashboard.example".to_string(),
                "192.168.0.26:8080".to_string(),
                "[::1]:9000".to_string()
            ]
        );
    }

    #[test]
    fn authority_less_endpoint_urls_are_rejected() {
        for (key, url) in [
            ("opencode", "http://"),
            ("opencode", "http://:4096"),
            ("opencode", "http://user@:4096"),
            ("postgres", "postgres://"),
            ("nats", "nats://"),
        ] {
            let dir = temp_dir("authority-less");
            write_config(
                &dir,
                &format!(
                    "\
[project]
path = \"/tmp/factory\"

[endpoints]
{key} = \"{url}\"

[sidecar]
source = \"/tmp/bestpractices\"
"
                ),
            );
            let error = Config::load_from(&dir).expect_err(url);
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains(key), "{message}");
            assert!(message.contains("no host"), "{message}");
        }
    }

    #[test]
    fn url_host_extracts_bracketed_ipv6_host() {
        assert_eq!(url_host("http://[::1]:4096"), Some("::1"));
        assert_eq!(
            url_host("http://user@[2001:db8::1]:4096"),
            Some("2001:db8::1")
        );
        assert_eq!(url_host("http://:4096"), Some(""));
    }

    #[test]
    fn project_path_provenance_is_tracked() {
        let dir = temp_dir("project-source");
        write_config(&dir, MINIMAL);
        let config = Config::load_from(&dir).expect("load");
        assert_eq!(config.sources.project, ValueSource::File);

        // The environment override is labeled too.
        let config =
            Config::load_from_with(&dir, &StaticEnv(&[(ENV_PROJECT_PATH, "/shared/factory")]))
                .expect("load");
        assert_eq!(config.sources.project, ValueSource::Env);

        // The config-less fallback's directory-as-project rule is the
        // built-in default, not a file value.
        let config = Config::fallback_with(&dir, &StaticEnv(&[])).expect("fallback");
        assert_eq!(config.sources.project, ValueSource::Builtin);
        let config = Config::fallback_with(&dir, &StaticEnv(&[(ENV_PROJECT_PATH, "/other")]))
            .expect("fallback with override");
        assert_eq!(config.sources.project, ValueSource::Env);
    }

    #[test]
    fn fallback_honors_endpoint_env_overrides() {
        // No `unicron.toml` anywhere: the directory is the factory project
        // and the environment still configures the persisted stack's
        // endpoints — the remediation `serve` prints must actually work.
        let dir = temp_dir("fallback-env");
        let env = StaticEnv(&[
            (ENV_DATABASE_URL, "postgres://env/db"),
            (ENV_NATS_URL, "nats://env:4222"),
            (ENV_OPENCODE_BASE_URL, "http://env"),
            (ENV_BIND, "127.0.0.1:9100"),
        ]);
        let config = Config::fallback_with(&dir, &env).expect("fallback");

        assert_eq!(config.project_path(), dir);
        assert_eq!(config.postgres_url(), Some("postgres://env/db"));
        assert_eq!(config.nats_url(), Some("nats://env:4222"));
        // The fallback normalizes like the file-based load: a portless URL
        // means the same port to every consumer.
        assert_eq!(config.opencode_base_url(), "http://env:4096");
        assert_eq!(config.bind_addr(), "127.0.0.1:9100");
        assert_eq!(config.sources.postgres, ValueSource::Env);
        assert_eq!(config.sources.nats, ValueSource::Env);
    }

    #[test]
    fn fallback_without_environment_has_no_endpoints() {
        // Built-in defaults only: the accessors stay Option-returning, so
        // `serve` fails fast instead of guessing an endpoint.
        let dir = temp_dir("fallback-bare");
        let config = Config::fallback_with(&dir, &StaticEnv(&[])).expect("fallback");

        assert_eq!(config.project_path(), dir);
        assert_eq!(config.postgres_url(), None);
        assert_eq!(config.nats_url(), None);
        assert_eq!(config.bind_addr(), DEFAULT_BIND);
    }

    #[test]
    fn relative_project_path_resolves_against_config_dir() {
        let dir = temp_dir("relative");
        write_config(
            &dir,
            "\
[project]
path = \"../factory\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load");
        assert_eq!(config.project_path(), dir.join("../factory"));
    }

    #[test]
    fn projects_root_from_file_is_loaded() {
        let dir = temp_dir("projects-root-file");
        write_config(
            &dir,
            "\
[projects]
root = \"/projects\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load");

        assert_eq!(config.projects_root(), Some(PathBuf::from("/projects")));
        assert_eq!(config.sources.projects, ValueSource::File);
    }

    #[test]
    fn projects_root_env_beats_the_file() {
        let dir = temp_dir("projects-root-env");
        write_config(
            &dir,
            "\
[projects]
root = \"/projects\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let env = StaticEnv(&[(ENV_PROJECTS_ROOT, "/env/projects")]);
        let config = Config::load_from_with(&dir, &env).expect("load");

        assert_eq!(config.projects_root(), Some(PathBuf::from("/env/projects")));
        assert_eq!(config.sources.projects, ValueSource::Env);
    }

    #[test]
    fn empty_projects_root_env_means_unset() {
        let dir = temp_dir("projects-root-env-empty");
        write_config(
            &dir,
            "\
[projects]
root = \"/projects\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let env = StaticEnv(&[(ENV_PROJECTS_ROOT, "")]);
        let config = Config::load_from_with(&dir, &env).expect("load");

        // The file value survives; the empty override is treated as unset.
        assert_eq!(config.projects_root(), Some(PathBuf::from("/projects")));
        assert_eq!(config.sources.projects, ValueSource::File);
    }

    #[test]
    fn empty_projects_root_is_rejected() {
        let dir = temp_dir("projects-root-empty");
        write_config(
            &dir,
            "\
[projects]
root = \"\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let error = Config::load_from(&dir).expect_err("empty root");
        assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
        assert!(
            error.to_string().contains("`root` must not be empty"),
            "{error}"
        );
    }

    #[test]
    fn relative_projects_root_resolves_against_config_dir() {
        let dir = temp_dir("projects-root-relative");
        write_config(
            &dir,
            "\
[projects]
root = \"../projects\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load");
        assert_eq!(config.projects_root(), Some(dir.join("../projects")));
    }

    #[test]
    fn projects_section_round_trips_through_to_toml() {
        let dir = temp_dir("projects-roundtrip");
        write_config(
            &dir,
            "\
[projects]
root = \"/projects\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load");

        // The section survives a write/read round trip (unicron init).
        let body = config.to_toml().expect("serialize");
        assert!(body.contains("[projects]"), "{body}");
        assert!(body.contains("/projects"), "{body}");
        let dir_roundtrip = temp_dir("projects-roundtrip-reload");
        write_config(&dir_roundtrip, &body);
        let reloaded = Config::load_from(&dir_roundtrip).expect("reload");
        assert_eq!(reloaded.projects_root(), Some(PathBuf::from("/projects")));
    }

    #[test]
    fn missing_config_file_names_init_as_the_fix() {
        let dir = temp_dir("missing");
        let error = Config::load_from(&dir).expect_err("missing file");
        assert!(matches!(error, ConfigError::NotFound { .. }));
        assert!(error.to_string().contains("unicron init"));
    }

    #[test]
    fn unknown_role_name_is_rejected() {
        let dir = temp_dir("unknown-role");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[sidecar]
source = \"/tmp/bestpractices\"

[roles.reviewer]
model = \"anthropic/claude-sonnet-4\"
",
        );
        let error = Config::load_from(&dir).expect_err("unknown role");
        assert!(matches!(error, ConfigError::Parse(_)), "{error}");
        assert!(error.to_string().contains("reviewer"));
    }

    #[test]
    fn unknown_top_level_key_is_rejected() {
        let dir = temp_dir("unknown-key");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[sidecar]
source = \"/tmp/bestpractices\"

[database]
url = \"postgres://x\"
",
        );
        let error = Config::load_from(&dir).expect_err("unknown key");
        assert!(matches!(error, ConfigError::Parse(_)), "{error}");
    }

    #[test]
    fn project_path_or_projects_root_is_required() {
        // Neither binding: refused, naming both surfaces and both env
        // spellings (design D1).
        let dir = temp_dir("no-binding");
        write_config(
            &dir,
            "\
[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let error = Config::load_from(&dir).expect_err("no binding");
        assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains("[project] `path`"), "{message}");
        assert!(message.contains("[projects] `root`"), "{message}");
        assert!(message.contains("UNICRON_PROJECT_PATH"), "{message}");
        assert!(message.contains("UNICRON_PROJECTS_ROOT"), "{message}");

        // Only the projects root: legal — that is where created projects go.
        let dir = temp_dir("root-only");
        write_config(
            &dir,
            "\
[projects]
root = \"/projects\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("root only");
        assert_eq!(config.projects_root(), Some(PathBuf::from("/projects")));

        // Only the project path: legal — the classic binding; the projects
        // root stays unset and reports the built-in default.
        let dir = temp_dir("path-only");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("path only");
        assert_eq!(config.projects_root(), None);
        assert_eq!(config.sources.projects, ValueSource::Builtin);
    }

    #[test]
    fn missing_sidecar_reference_is_rejected() {
        let dir = temp_dir("no-sidecar");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"
",
        );
        let error = Config::load_from(&dir).expect_err("no sidecar");
        assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
        assert!(error.to_string().contains("sidecar"));
    }

    #[test]
    fn invalid_model_ids_are_rejected() {
        for model in ["", "no-slash", "has space/model"] {
            let dir = temp_dir("bad-model");
            write_config(
                &dir,
                &format!(
                    "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"{model}\"

[sidecar]
source = \"/tmp/bestpractices\"
"
                ),
            );
            let error = Config::load_from(&dir).expect_err(model);
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            assert!(error.to_string().contains("<provider>/<model>"));
        }
    }

    #[test]
    fn role_model_ids_are_validated_too() {
        let dir = temp_dir("bad-role-model");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/deepseek-v4.1-flash-free\"

[roles.gatekeeper]
model = \"gatekeeper-model\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let error = Config::load_from(&dir).expect_err("bad role model");
        assert!(error.to_string().contains("roles.gatekeeper"));
    }

    #[test]
    fn orchestration_failure_threshold_override_is_loaded_and_round_trips() {
        let dir = temp_dir("orchestration-threshold");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/deepseek-v4.1-flash-free\"

[sidecar]
source = \"/tmp/bestpractices\"

[orchestration]
failure_threshold = 5
",
        );
        let config = Config::load_from(&dir).expect("load");
        assert_eq!(config.failure_threshold(), Some(5));

        // The override survives a write/read round trip (unicron init).
        let body = config.to_toml().expect("serialize");
        assert!(body.contains("failure_threshold"), "{body}");
        let dir_roundtrip = temp_dir("orchestration-roundtrip");
        write_config(&dir_roundtrip, &body);
        let reloaded = Config::load_from(&dir_roundtrip).expect("reload");
        assert_eq!(reloaded.failure_threshold(), Some(5));
    }

    #[test]
    fn zero_failure_threshold_is_rejected() {
        let dir = temp_dir("orchestration-zero");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[sidecar]
source = \"/tmp/bestpractices\"

[orchestration]
failure_threshold = 0
",
        );
        let error = Config::load_from(&dir).expect_err("zero threshold");
        assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
        assert!(error.to_string().contains("failure_threshold"));
    }

    #[test]
    fn invalid_bind_address_is_rejected() {
        for bind in ["127.0.0.1", "127.0.0.1:99999", ":8080", "127.0.0.1:port"] {
            let dir = temp_dir("bad-bind");
            write_config(
                &dir,
                &format!(
                    "\
[project]
path = \"/tmp/factory\"

[server]
bind = \"{bind}\"

[sidecar]
source = \"/tmp/bestpractices\"
"
                ),
            );
            let error = Config::load_from(&dir).expect_err(bind);
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
        }
    }

    #[test]
    fn missing_default_model_uses_builtin_for_each_role() {
        let dir = temp_dir("no-model");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from_with(&dir, &StaticEnv(&[])).expect("load");
        assert_eq!(config.sources.default_model, ValueSource::Builtin);
        assert!(
            validate_model(DEFAULT_MODEL, "defaults.model").is_ok(),
            "built-in default `{DEFAULT_MODEL}` must be a valid model"
        );
        for role in ROLES {
            assert_eq!(
                config.effective_model_with_source(role).expect("model"),
                (DEFAULT_MODEL, ModelSource::Builtin)
            );
        }
        let mut config = config;
        config.roles.planner = Some(RoleConfig {
            model: Some("example/custom".to_string()),
            selection_model: None,
        });
        assert_eq!(
            config
                .effective_model_with_source(Role::Planner)
                .expect("model"),
            ("example/custom", ModelSource::RoleOverride)
        );
    }

    #[test]
    fn written_config_round_trips_through_load() {
        let config = Config {
            project: ProjectConfig {
                path: Some(PathBuf::from("/tmp/factory")),
            },
            defaults: DefaultsConfig {
                model: Some("opencode/deepseek-v4.1-flash-free".to_string()),
                selection_model: None,
            },
            roles: RolesConfig {
                verifier: Some(RoleConfig {
                    model: Some("anthropic/claude-sonnet-4".to_string()),
                    selection_model: None,
                }),
                ..RolesConfig::default()
            },
            endpoints: EndpointsConfig {
                postgres: Some(DEFAULT_POSTGRES_URL.to_string()),
                nats: Some(DEFAULT_NATS_URL.to_string()),
                opencode: Some(DEFAULT_OPENCODE_BASE_URL.to_string()),
            },
            sidecar: SidecarConfig {
                source: Some("https://github.com/handbrianc/bestpractices".to_string()),
            },
            server: ServerConfig {
                bind: Some(DEFAULT_BIND.to_string()),
            },
            ..Config::default()
        };

        let body = toml::to_string(&config).expect("serialize");
        let dir = temp_dir("roundtrip");
        write_config(&dir, &body);
        let loaded = Config::load_from(&dir).expect("load");

        assert_eq!(loaded.project_path(), PathBuf::from("/tmp/factory"));
        assert_eq!(
            loaded.effective_model(Role::Verifier).expect("verifier"),
            "anthropic/claude-sonnet-4"
        );
        assert_eq!(
            loaded.effective_model(Role::Planner).expect("planner"),
            "opencode/deepseek-v4.1-flash-free"
        );
        assert_eq!(loaded.postgres_url(), Some(DEFAULT_POSTGRES_URL));
        assert_eq!(loaded.nats_url(), Some(DEFAULT_NATS_URL));
        assert_eq!(loaded.opencode_base_url(), DEFAULT_OPENCODE_BASE_URL);
        assert_eq!(
            loaded.sidecar_source(),
            "https://github.com/handbrianc/bestpractices"
        );
        assert_eq!(loaded.bind_addr(), DEFAULT_BIND);
        // Omitted selection-model fields serialize away and reload as None.
        assert!(!body.contains("selection_model"), "{body}");
        for role in ROLES {
            assert_eq!(loaded.selection_model(role), None);
            assert_eq!(
                loaded.selection_model_with_source(role),
                (None, SelectionModelSource::RoleModelFallback)
            );
        }
    }

    #[test]
    fn model_variants_are_accepted_when_well_formed() {
        for model in [
            "opencode/deepseek-v4.1-flash-free",
            "opencode/deepseek-v4.1-flash-free#low",
            "litellm/deepseek-ai/DeepSeek-V4-Flash#low",
            "provider/model#variant-with.dots_1",
        ] {
            assert!(
                validate_model(model, "test.model").is_ok(),
                "`{model}` must be a valid model"
            );
        }

        let dir = temp_dir("variant-model");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"litellm/deepseek-ai/DeepSeek-V4-Flash#low\"
selection_model = \"litellm/deepseek-ai/deepseek-v4-flash#minimal\"

[roles.verifier]
model = \"opencode/deepseek-v4.1-flash-free#high\"
selection_model = \"opencode/mimo-v2.6-flash-free#low\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load variant config");
        assert_eq!(
            config.effective_model(Role::Verifier).expect("verifier"),
            "opencode/deepseek-v4.1-flash-free#high"
        );
        assert_eq!(config.selection_model(Role::Verifier), None);
        assert_eq!(config.selection_model(Role::Planner), None);
        let ignored = config.ignored_selection_models();
        assert_eq!(ignored.len(), 2);
        assert!(
            ignored
                .iter()
                .any(|entry| entry.key == "defaults.selection_model"
                    && entry.value == "litellm/deepseek-ai/deepseek-v4-flash#minimal")
        );
        assert!(
            ignored
                .iter()
                .any(|entry| entry.key == "roles.verifier.selection_model"
                    && entry.value == "opencode/mimo-v2.6-flash-free#low")
        );
    }

    #[test]
    fn malformed_model_variants_are_rejected() {
        for model in [
            "opencode/model#",
            "opencode/model#low#high",
            "opencode/model#low high",
            "#low",
            "/model",
            "provider/",
            "provider/model#",
        ] {
            assert!(
                validate_model(model, "defaults.model").is_err(),
                "`{model}` must be rejected"
            );
            let dir = temp_dir("bad-variant");
            write_config(
                &dir,
                &format!(
                    "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"{model}\"

[sidecar]
source = \"/tmp/bestpractices\"
"
                ),
            );
            let error = Config::load_from(&dir).expect_err(model);
            assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
            let message = error.to_string();
            assert!(message.contains("defaults.model"), "{message}");
            assert!(message.contains("<provider>/<model>"), "{message}");
        }
    }

    #[test]
    fn selection_model_precedence_and_fallback_report_provenance() {
        let dir = temp_dir("selection-precedence");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/task-default\"
selection_model = \"opencode/selection-default\"

[roles.verifier]
model = \"opencode/task-verifier\"
selection_model = \"opencode/selection-verifier\"

[roles.planner]
model = \"opencode/task-planner\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load");

        // Legacy selection_model keys are ignored: no role has an effective
        // selection model, and every configured key is reported with its
        // provenance.
        for role in ROLES {
            assert_eq!(config.selection_model(role), None);
            assert_eq!(
                config.selection_model_with_source(role),
                (None, SelectionModelSource::RoleModelFallback)
            );
        }
        assert_eq!(
            config.selection_model_with_source(Role::Verifier),
            (None, SelectionModelSource::RoleModelFallback)
        );
        let ignored = config.ignored_selection_models();
        assert_eq!(ignored.len(), 2);
        assert!(
            ignored
                .iter()
                .any(|entry| entry.key == "defaults.selection_model"
                    && entry.value == "opencode/selection-default"
                    && entry.provenance.contains("unicron.toml"))
        );
        assert!(
            ignored
                .iter()
                .any(|entry| entry.key == "roles.verifier.selection_model"
                    && entry.value == "opencode/selection-verifier")
        );
        // Diagnostics carry the human-readable provenance.
        assert_eq!(
            SelectionModelSource::RoleOverride.describe(),
            "role override"
        );
        assert_eq!(
            SelectionModelSource::InstanceDefault.describe(),
            "instance default"
        );
        assert_eq!(
            SelectionModelSource::RoleModelFallback.describe(),
            "role model fallback"
        );

        // With neither configured, selection turns fall back to the task model.
        let dir = temp_dir("selection-fallback");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/task-default\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load");
        for role in ROLES {
            assert_eq!(config.selection_model(role), None);
            assert_eq!(
                config.selection_model_with_source(role),
                (None, SelectionModelSource::RoleModelFallback)
            );
        }
    }

    #[test]
    fn invalid_selection_models_are_accepted_and_warn_ignored() {
        let dir = temp_dir("bad-selection-model");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
selection_model = \"bad\"

[roles.gatekeeper]
selection_model = \"provider/model#\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("legacy keys are accepted but ignored");
        let ignored = config.ignored_selection_models();
        assert_eq!(ignored.len(), 2);
        assert!(
            ignored
                .iter()
                .any(|entry| entry.key == "defaults.selection_model" && entry.value == "bad")
        );
        assert!(
            ignored
                .iter()
                .any(|entry| entry.key == "roles.gatekeeper.selection_model"
                    && entry.value == "provider/model#")
        );
        for role in ROLES {
            assert_eq!(config.selection_model(role), None);
            assert_eq!(
                config.selection_model_with_source(role),
                (None, SelectionModelSource::RoleModelFallback)
            );
            assert_eq!(
                config.effective_model(role).expect("task model"),
                DEFAULT_MODEL,
                "selection_model must not replace the task model"
            );
        }
    }

    #[test]
    fn selection_model_round_trips_and_omits_when_unset() {
        let dir = temp_dir("selection-roundtrip");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/task-default\"
selection_model = \"opencode/selection-default\"

[roles.planner]
model = \"opencode/task-planner\"
selection_model = \"opencode/selection-planner#low\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load");
        let body = config.to_toml().expect("serialize");
        assert!(body.contains("selection_model"), "{body}");
        let dir_roundtrip = temp_dir("selection-roundtrip-reload");
        write_config(&dir_roundtrip, &body);
        let reloaded = Config::load_from(&dir_roundtrip).expect("reload");
        assert_eq!(reloaded.selection_model(Role::Planner), None);
        assert_eq!(reloaded.selection_model(Role::Implementer), None);
        assert_eq!(reloaded.ignored_selection_models().len(), 2);

        let dir_unset = temp_dir("selection-omit");
        write_config(&dir_unset, MINIMAL);
        let config = Config::load_from(&dir_unset).expect("load");
        let body = config.to_toml().expect("serialize");
        assert!(!body.contains("selection_model"), "{body}");
    }

    #[test]
    fn specialist_models_resolve_overrides_defaults_and_selection() {
        let dir = temp_dir("specialist-models");
        write_config(
            &dir,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/instance-default\"
selection_model = \"opencode/instance-selection\"

[roles.security_engineer]
model = \"anthropic/claude-security\"
selection_model = \"opencode/security-selection\"

[roles.ai_ml_engineer]
model = \"opencode/ai-task\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let config = Config::load_from(&dir).expect("load");

        // A specialist role override is honored for the task model; legacy
        // selection_model keys are ignored with warnings.
        assert_eq!(
            config
                .effective_model_with_source(Role::SecurityEngineer)
                .expect("security model"),
            ("anthropic/claude-security", ModelSource::RoleOverride)
        );
        assert_eq!(
            config.selection_model_with_source(Role::SecurityEngineer),
            (None, SelectionModelSource::RoleModelFallback)
        );
        // A specialist with only a task model uses that task model.
        assert_eq!(
            config
                .effective_model_with_source(Role::AiMlEngineer)
                .expect("ai model"),
            ("opencode/ai-task", ModelSource::RoleOverride)
        );
        assert_eq!(
            config.selection_model_with_source(Role::AiMlEngineer),
            (None, SelectionModelSource::RoleModelFallback)
        );
        // A specialist without an override falls back to the instance default.
        assert_eq!(
            config
                .effective_model_with_source(Role::DataEngineer)
                .expect("data model"),
            ("opencode/instance-default", ModelSource::InstanceDefault)
        );
        assert_eq!(
            config.selection_model_with_source(Role::DataEngineer),
            (None, SelectionModelSource::RoleModelFallback)
        );
        assert_eq!(config.ignored_selection_models().len(), 2);

        // Without an instance selection model, a specialist falls back to its task model.
        let dir_fallback = temp_dir("specialist-selection-fallback");
        write_config(
            &dir_fallback,
            "\
[project]
path = \"/tmp/factory\"

[defaults]
model = \"opencode/instance-default\"

[roles.support_engineer]
model = \"opencode/support-task\"

[sidecar]
source = \"/tmp/bestpractices\"
",
        );
        let fallback = Config::load_from(&dir_fallback).expect("load fallback");
        assert_eq!(
            fallback.selection_model_with_source(Role::SupportEngineer),
            (None, SelectionModelSource::RoleModelFallback)
        );
        assert_eq!(
            fallback
                .effective_model(Role::SupportEngineer)
                .expect("model"),
            "opencode/support-task"
        );
    }
}
