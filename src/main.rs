use std::fs;
use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};
use clap::{Parser, Subcommand};
use unicron_config::{
    CONFIG_FILE_NAME, Config, DEFAULT_BIND, DEFAULT_MODEL, DEFAULT_NATS_URL,
    DEFAULT_OPENCODE_BASE_URL, DEFAULT_POSTGRES_URL, DEFAULT_SIDECAR_SOURCE, DefaultsConfig,
    ENV_BIND, ENV_OPENCODE_BASE_URL, EndpointsConfig, ProjectConfig, ROLES, RolesConfig,
    ServerConfig, SidecarConfig, ValueSource, check_opencode, check_opencode_via_dashboard,
    check_sidecar, install_agent_definitions,
};
use unicron_opencode_client::OpenCodeClient;
use unicron_server::bootstrap::{ProjectBootstrapper, SystemProjectBootstrapper};

// The commands that talk to the running instance (design D3) live in cli.rs.
mod cli;
mod compose;

/// Reads an environment variable as an optional override: an empty value
/// means unset — the same rule every config layer applies, so
/// `OPENCODE_BASE_URL=""` falls through to the next layer instead of
/// poisoning the endpoint it names.
fn env_opt(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Dark Factory AI harness: agent-driven software factory control plane.
#[derive(Parser)]
#[command(name = "unicron", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Initialize unicron configuration for the factory project
    Init(InitArgs),
    /// Run the unicron server (dashboard + API + orchestrator)
    Serve,
    /// Start the Compose stack after ensuring the host tool bridge is running
    Up(UpArgs),
    /// Manage tickets
    Ticket {
        #[command(subcommand)]
        command: TicketCommand,
    },
    /// Manage factory projects (created on the projects root)
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Print a factory status summary
    Status,
    /// Validate configuration
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Run the host-side tool bridge on the machine hosting Unicron
    HostBridge(HostBridgeArgs),
    /// Execute a command on the host through the configured host tool bridge
    HostExec(HostExecArgs),
}

#[derive(clap::Args)]
struct UpArgs {
    /// Arguments forwarded verbatim to `docker compose up` (for example `-d`)
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

#[derive(clap::Args)]
struct InitArgs {
    /// Factory project directory (the OpenSpec root unicron drives)
    #[arg(long, value_name = "PATH", default_value = ".")]
    project: PathBuf,

    /// Instance-default model for every agent role (<provider>/<model>)
    #[arg(long, value_name = "PROVIDER/MODEL", default_value = DEFAULT_MODEL)]
    model: String,

    /// bestpractices sidecar: local path or git/https URL
    #[arg(
        long,
        value_name = "SOURCE",
        default_value = DEFAULT_SIDECAR_SOURCE
    )]
    sidecar: String,

    /// Overwrite an existing unicron.toml and existing agent definitions
    #[arg(long)]
    force: bool,
}

#[derive(Subcommand)]
enum TicketCommand {
    /// Create a ticket from an OpenSpec change or a raw idea
    Create(CreateTicketArgs),
    /// List tickets
    List,
}

#[derive(Subcommand)]
enum ProjectCommand {
    /// Create a factory project under the configured projects root
    /// (`<root>/<name>` becomes the directory the factory works on)
    Create(CreateProjectArgs),
}

#[derive(clap::Args)]
struct CreateProjectArgs {
    /// Project name — also the top-level folder name under the projects root
    name: String,
}

#[derive(clap::Args)]
struct CreateTicketArgs {
    /// Ticket title (what the factory should do)
    title: String,

    /// OpenSpec change id to link the ticket to
    #[arg(long, value_name = "CHANGE_ID")]
    change: Option<String>,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Validate the current configuration
    Check,
}

#[derive(clap::Args)]
struct HostBridgeArgs {
    /// Unix socket path the bridge listens on on Unix hosts (default
    /// `~/.local/share/unicron-host-tools/bridge.sock`)
    #[arg(long, value_name = "PATH", conflicts_with = "tcp")]
    socket: Option<PathBuf>,

    /// TCP listen address for macOS/Windows hosts or Docker Desktop
    /// (`host:port`, for example `127.0.0.1:7890`); requires a non-empty
    /// `UNICRON_HOST_TOOLS_TOKEN`. Default on Windows is `127.0.0.1:7890`.
    #[arg(long, value_name = "ADDR")]
    tcp: Option<String>,

    /// Container=host path prefix mapping for project commands (repeatable),
    /// for example `--map /projects=/home/user/project` or on Windows
    /// `--map /projects=C:\Users\me\project`
    #[arg(long = "map", value_name = "CONTAINER=HOST")]
    maps: Vec<String>,

    /// Platform-separated PATH prepended when resolving host tools (default
    /// adds the bridge process PATH and common per-platform tool directories)
    #[arg(long, value_name = "PATH")]
    host_path: Option<String>,
}

#[derive(clap::Args)]
struct HostExecArgs {
    /// Host command/tool name (for example `tar`, `zip`, `jar`, `java`)
    tool: String,

    /// Arguments passed verbatim to the host command
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

/// Default host-side socket path: `$HOME/.local/share/unicron-host-tools/bridge.sock`
/// (or `/tmp/unicron-host-tools/bridge.sock` when HOME is unset). Compose
/// mounts the host directory at `/run/unicron-host-tools`.
#[cfg(unix)]
fn default_host_bridge_socket() -> PathBuf {
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => {
            PathBuf::from(home).join(".local/share/unicron-host-tools/bridge.sock")
        }
        _ => PathBuf::from("/tmp/unicron-host-tools/bridge.sock"),
    }
}

/// Whether `host` is an absolute host path on a POSIX or Windows host:
/// Unix `/...`, Windows drive `C:\...` / `C:/...`, or a UNC `\\server\share`.
fn is_absolute_host_path(host: &str) -> bool {
    if host.starts_with('/') {
        return true;
    }
    if host.starts_with("\\\\") {
        return true;
    }
    let bytes = host.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

/// Trim trailing separators from a host prefix while preserving roots
/// (`/`, `C:\`, `C:/`, and UNC paths keep a meaningful prefix).
fn trim_host_prefix(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.len() == 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
    {
        return raw;
    }
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() { raw } else { trimmed }
}

fn parse_host_path_maps(raw: &[String]) -> anyhow::Result<Vec<(String, String)>> {
    let mut maps = Vec::with_capacity(raw.len());
    for entry in raw {
        let Some((container, host)) = entry.split_once('=') else {
            bail!("invalid --map `{entry}`: expected CONTAINER=HOST");
        };
        let container = container.trim_end_matches('/');
        let host = trim_host_prefix(host);
        if container.is_empty()
            || host.is_empty()
            || !container.starts_with('/')
            || !is_absolute_host_path(host)
        {
            bail!(
                "invalid --map `{entry}`: container prefix must be absolute POSIX and host prefix must be an absolute POSIX or Windows path"
            );
        }
        maps.push((container.to_string(), host.to_string()));
    }
    Ok(maps)
}

async fn host_bridge(args: HostBridgeArgs) -> anyhow::Result<()> {
    // The host bridge spawns host commands as the operator account; harden its
    // own `/proc/<pid>/environ` on Linux too so a same-UID host command cannot
    // recover human-only credentials from the bridge process.
    unicron_server::credential_boundary::harden_process_dumpability()
        .map_err(|error| anyhow::anyhow!(error))?;
    let maps = parse_host_path_maps(&args.maps)?;
    let token = std::env::var(unicron_server::hosttools::ENV_HOST_TOOLS_TOKEN)
        .ok()
        .filter(|value| !value.is_empty());
    if let Some(value) = token.as_deref()
        && (value.trim().is_empty() || value.trim() != value)
    {
        bail!(
            "{} must be non-empty without leading or trailing whitespace",
            unicron_server::hosttools::ENV_HOST_TOOLS_TOKEN
        );
    }
    if let Some(address) = args.tcp {
        let Some(token) = token else {
            bail!(
                "TCP host bridge requires a non-empty {}",
                unicron_server::hosttools::ENV_HOST_TOOLS_TOKEN
            );
        };
        eprintln!("unicron host-bridge listening on tcp://{address}");
        return unicron_server::hosttools::run_host_bridge_tcp(
            address,
            token,
            maps,
            args.host_path,
        )
        .await
        .map_err(|error| anyhow!(error));
    }
    #[cfg(unix)]
    {
        let socket = args.socket.unwrap_or_else(default_host_bridge_socket);
        eprintln!("unicron host-bridge listening on {}", socket.display());
        unicron_server::hosttools::run_host_bridge(socket, maps, args.host_path, token)
            .await
            .map_err(|error| anyhow!(error))
    }
    #[cfg(not(unix))]
    {
        if args.socket.is_some() {
            bail!(
                "Unix sockets are not supported on this platform; use --tcp <address> with {}",
                unicron_server::hosttools::ENV_HOST_TOOLS_TOKEN
            );
        }
        let Some(token) = token else {
            bail!(
                "TCP host bridge requires a non-empty {}",
                unicron_server::hosttools::ENV_HOST_TOOLS_TOKEN
            );
        };
        let address = "127.0.0.1:7890".to_string();
        eprintln!("unicron host-bridge listening on tcp://{address}");
        unicron_server::hosttools::run_host_bridge_tcp(address, token, maps, args.host_path)
            .await
            .map_err(|error| anyhow!(error))
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Command::Init(args) => init(&args).await,
        Command::Serve => serve().await,
        Command::Up(args) => {
            let code = compose::compose_up(args.args).await?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Command::Ticket { command } => match command {
            TicketCommand::Create(args) => {
                let base = cli::base_url()?;
                cli::create_ticket(&base, &args.title, args.change.as_deref())
            }
            TicketCommand::List => {
                let base = cli::base_url()?;
                cli::list_tickets(&base)
            }
        },
        Command::Project { command } => match command {
            ProjectCommand::Create(args) => {
                let base = cli::base_url()?;
                cli::create_project(&base, &args.name)
            }
        },
        Command::Status => status(),
        Command::Config { command } => match command {
            ConfigCommand::Check => config_check(),
        },
        Command::HostBridge(args) => host_bridge(args).await,
        Command::HostExec(args) => {
            let code = unicron_server::hosttools::run_host_exec(args.tool, args.args).await;
            std::process::exit(code);
        }
    }
}

const INIT_FILE_HEADER: &str = "\
# unicron.toml — written by `unicron init`.
# This file configures the unicron instance (the directory it lives in); the
# factory project it drives is [project] path. Environment variables override
# these values: DATABASE_URL, NATS_URL, OPENCODE_BASE_URL,
# UNICRON_BIND, UNICRON_DEFAULT_MODEL, UNICRON_PLANNER_MODEL (role-scoped
# planner model override, e.g. litellm/deepseek-ai/DeepSeek-V4-Flash#low),
# UNICRON_PROJECTS_ROOT (where dashboard-created projects live; a configured
# root also allows starting without a [project] binding). Environment-only
# deployment knobs include UNICRON_PLANNER_WORKERS (bounded planner worker
# count, default 3, range 1..=4) and UNICRON_ROLE_WORKERS (comma-separated
# role=count overrides; planner bounded 1..=4, other roles 1..=8, default 1;
# the legacy planner variable still wins for the planner). Re-run
# `unicron init --force` to regenerate it.
";

async fn init(args: &InitArgs) -> anyhow::Result<()> {
    let project = fs::canonicalize(&args.project).with_context(|| {
        format!(
            "factory project directory `{}` is not accessible",
            args.project.display()
        )
    })?;

    println!("unicron init");
    println!("  project:  {}", project.display());

    // The sidecar is the single source of agent guidance and guardrails, so a
    // configuration pointing at an unreachable sidecar must not be written:
    // agents refuse to start without it.
    let sidecar = check_sidecar(&args.sidecar).map_err(|message| {
        anyhow!(
            "{message}\n  hint: agents must not start without the bestpractices guardrails; \
             pass a reachable sidecar with `--sidecar <local path | git/https URL>` \
             (default: {DEFAULT_SIDECAR_SOURCE})"
        )
    })?;
    println!(
        "  sidecar:  {} — reachable ({})",
        args.sidecar,
        sidecar.describe()
    );

    let opencode_url =
        env_opt(ENV_OPENCODE_BASE_URL).unwrap_or_else(|| DEFAULT_OPENCODE_BASE_URL.to_string());
    let bind = env_opt(ENV_BIND).unwrap_or_else(|| DEFAULT_BIND.to_string());
    print_opencode_reachability("  opencode: ", &opencode_url, &cli::instance_url(&bind));

    let config_path = PathBuf::from(CONFIG_FILE_NAME);
    if config_path.exists() && !args.force {
        bail!(
            "`{}` already exists in the current directory; re-run with --force to overwrite",
            config_path.display()
        );
    }

    let config = Config {
        project: ProjectConfig {
            path: Some(project.clone()),
        },
        defaults: DefaultsConfig {
            model: Some(args.model.clone()),
            selection_model: None,
        },
        roles: RolesConfig::default(),
        endpoints: EndpointsConfig {
            postgres: Some(DEFAULT_POSTGRES_URL.to_string()),
            nats: Some(DEFAULT_NATS_URL.to_string()),
            opencode: Some(opencode_url.clone()),
        },
        sidecar: SidecarConfig {
            source: Some(args.sidecar.clone()),
        },
        server: ServerConfig { bind: Some(bind) },
        ..Config::default()
    };

    let agents = install_agent_definitions(&project, args.force)?;
    for path in &agents.written {
        println!("  agent:    {} — written", path.display());
    }
    for path in &agents.skipped {
        println!(
            "  agent:    {} — already present (use --force to overwrite)",
            path.display()
        );
    }

    // Every factory project is bootstrapped before any ticket work: git init,
    // initialized OpenSpec, CodeGraph index + MCP config, and the project's
    // `AGENTS.md` from OpenCode `/init`. Existing pieces are left untouched.
    let opencode_client = OpenCodeClient::new(&opencode_url)
        .with_context(|| format!("invalid OpenCode endpoint `{opencode_url}`"))?;
    let opencode_client = unicron_server::state::apply_opencode_auth(opencode_client, None);
    let bootstrap = SystemProjectBootstrapper::from_config(&config, opencode_client)
        .map_err(|error| anyhow!("configuring project bootstrap: {error}"))?;
    let report = bootstrap.ensure(&project).await.map_err(|error| {
        anyhow!(
            "bootstrapping project `{}` failed: {error}\n  hint: ensure git, openspec, \
             codegraph, node/npm, and a reachable OpenCode server are available",
            project.display()
        )
    })?;
    if report.changed() {
        for step in &report.performed {
            println!("  bootstrap: {step} — done");
        }
    } else {
        println!("  bootstrap: already complete");
    }
    let openspec_config = project.join("openspec/config.yaml");
    if openspec_config.is_file() {
        println!("  openspec: {} — initialized", openspec_config.display());
    }

    let body = config
        .to_toml()
        .context("failed to serialize unicron.toml")?;
    fs::write(&config_path, format!("{INIT_FILE_HEADER}\n{body}"))
        .with_context(|| format!("failed to write {}", config_path.display()))?;
    println!("  config:   {} — written", config_path.display());

    println!();
    println!(
        "Next: review `{CONFIG_FILE_NAME}`, then run `unicron config check` and `unicron serve`."
    );
    Ok(())
}

fn config_check() -> anyhow::Result<()> {
    let config = Config::load()?;
    println!("unicron config check");
    let failures = print_config_summary(&config);
    if failures.is_empty() {
        println!();
        println!("configuration check passed");
        Ok(())
    } else {
        bail!(
            "configuration check failed:\n  - {}",
            failures.join("\n  - ")
        )
    }
}

fn status() -> anyhow::Result<()> {
    let config = Config::load()?;
    println!("unicron status");
    let failures = print_config_summary(&config);
    if !failures.is_empty() {
        println!();
        for failure in &failures {
            println!("  ! {failure}");
        }
        println!();
        println!("configuration is incomplete — run `unicron config check` for details");
    }
    // The board is the server's data: a down server must not fail the local
    // summary, so the section degrades to a hint instead of an error (design
    // D3). The instance lives at the bind address the config just resolved —
    // the same unicron.toml + UNICRON_BIND the server honored.
    let base = cli::instance_url(config.bind_addr());
    cli::print_board_section(&base)
}

/// One OpenCode reachability line, shared by `init` and the config summary
/// (`status`, `config check`). A failed direct probe falls back to asking
/// the dashboard's OpenCode proxy: a containerized server self-hosts OpenCode
/// behind its dashboard and publishes no OpenCode port, so "unreachable
/// directly" is the normal shape there — the proxy's answer is the truth
/// about the factory. When both paths fail, both facts are reported.
fn print_opencode_reachability(prefix: &str, opencode_url: &str, dashboard_base: &str) {
    match check_opencode(opencode_url) {
        Ok(()) => println!("{prefix}{opencode_url} — reachable"),
        Err(direct_error) => match check_opencode_via_dashboard(dashboard_base) {
            Ok(()) => println!(
                "{prefix}{opencode_url} — not published on this machine; reachable through \
                 the dashboard's proxy at {dashboard_base}"
            ),
            Err(via_error) => println!("{prefix}{direct_error}; {via_error}"),
        },
    }
}

/// Prints the configuration summary shared by `config check` and `status`,
/// returning the problems that make the configuration incomplete.
fn print_config_summary(config: &Config) -> Vec<String> {
    let mut failures = Vec::new();

    match config.config_dir() {
        Some(dir) => println!("config file:  {}", dir.join(CONFIG_FILE_NAME).display()),
        None => println!("config file:  (not loaded from disk)"),
    }

    // The project binding is optional (design D1): a configuration with only
    // a projects root starts unbound and creates its projects from the
    // dashboard. The raw `project.path` decides — `project_path()` falls
    // back to the configuration directory when nothing is set, which would
    // report that directory as bound.
    let project_source = config.sources.project.describe();
    match config.project.path.as_ref().map(|_| config.project_path()) {
        Some(project) => {
            if project.exists() {
                let openspec_dir = project.join("openspec");
                if openspec_dir.exists() {
                    println!(
                        "project:      {} — bound, openspec/ present ({project_source})",
                        project.display()
                    );
                } else {
                    println!(
                        "project:      {} — bound, but openspec/ is missing (not an OpenSpec \
                         root) ({project_source})",
                        project.display()
                    );
                    failures.push(format!(
                        "project directory {} has no openspec/ directory",
                        project.display()
                    ));
                }
            } else {
                println!(
                    "project:      {} — MISSING ({project_source})",
                    project.display()
                );
                failures.push(format!(
                    "project directory {} does not exist",
                    project.display()
                ));
            }
        }
        None => println!("project:      (none — unbound; create projects on the dashboard)"),
    }

    // The projects root dashboard-created projects live under, reported with
    // its provenance like every other endpoint-like value.
    match config.projects_root() {
        Some(root) => println!(
            "projects:     {} — root for dashboard-created projects ({})",
            root.display(),
            config.sources.projects.describe()
        ),
        None => println!("projects:     (not configured)"),
    }

    match check_sidecar(config.sidecar_source()) {
        Ok(sidecar) => println!(
            "sidecar:      {} — reachable ({})",
            config.sidecar_source(),
            sidecar.describe()
        ),
        Err(message) => {
            println!("sidecar:      {} — NOT reachable", config.sidecar_source());
            failures.push(format!(
                "{message}; agents must not start without the bestpractices guardrails"
            ));
        }
    }

    print_opencode_reachability(
        "opencode:     ",
        config.opencode_base_url(),
        &cli::instance_url(config.bind_addr()),
    );
    print_endpoint(
        "postgres",
        config.postgres_url(),
        config.sources.postgres,
        true,
    );
    print_endpoint("nats", config.nats_url(), config.sources.nats, true);
    print_endpoint(
        "opencode",
        Some(config.opencode_base_url()),
        config.sources.opencode,
        false,
    );
    println!(
        "bind:         {} ({})",
        config.bind_addr(),
        config.sources.bind.describe()
    );

    for ignored in config.ignored_selection_models() {
        println!(
            "warning:      `{}` = `{}` ({}) is ignored; guardrails are built deterministically from the sidecar bundle manifest",
            ignored.key, ignored.value, ignored.provenance
        );
    }

    println!("models:");
    println!("{}", format_default_model(config));
    for role in ROLES {
        match config.effective_model_with_source(role) {
            Ok((model, source)) => {
                println!("  {role:<28} {model} ({})", source.describe());
            }
            Err(error) => {
                println!("  {role:<28} NOT CONFIGURED");
                failures.push(error.to_string());
            }
        }
    }

    failures
}

fn print_endpoint(name: &str, value: Option<&str>, source: ValueSource, required_for_serve: bool) {
    match value {
        Some(value) => println!("{name:<13} {value} ({})", source.describe()),
        None if required_for_serve => println!(
            "{name:<13} not set (required before `unicron serve`; set it in unicron.toml \
             or via the environment)"
        ),
        None => println!("{name:<13} not configured"),
    }
}

/// The `models:` section's instance-default line, as `config check` prints
/// it: the effective `[defaults]` model (the built-in default when neither
/// the file nor the environment set one) and where it came from.
fn format_default_model(config: &Config) -> String {
    let model = config.default_model();
    format!(
        "  default:     {model} ({})",
        config.sources.default_model.describe()
    )
}

/// Runs the dashboard + API server (task 7.1). Configuration comes from
/// `unicron.toml` when present; without one (fresh checkout, quick demo) the
/// server starts with the in-memory defaults, honoring `UNICRON_BIND` from
/// the environment.
async fn serve() -> anyhow::Result<()> {
    let config = match Config::load() {
        Ok(config) => config,
        Err(unicron_config::ConfigError::NotFound { path }) => {
            tracing::warn!(
                "`{}` not found — the current directory is the factory project; \
                 endpoints come from the environment (DATABASE_URL, NATS_URL)",
                path.display(),
            );
            Config::fallback(&std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))?
        }
        Err(error) => return Err(error.into()),
    };
    unicron_server::serve(config).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn host_path_maps_accept_posix_and_windows_absolute_host_paths() {
        let maps = parse_host_path_maps(&[
            "/projects=/home/user/project/".to_string(),
            "/projects=C:\\Users\\me\\project\\".to_string(),
            "/projects=C:/Users/me/project".to_string(),
            "/projects=\\\\server\\share\\project\\".to_string(),
        ])
        .expect("absolute maps parse");
        assert_eq!(
            maps,
            vec![
                ("/projects".to_string(), "/home/user/project".to_string()),
                (
                    "/projects".to_string(),
                    "C:\\Users\\me\\project".to_string()
                ),
                ("/projects".to_string(), "C:/Users/me/project".to_string()),
                (
                    "/projects".to_string(),
                    "\\\\server\\share\\project".to_string()
                ),
            ]
        );
    }

    #[test]
    fn host_path_maps_preserve_roots_and_reject_relative_paths() {
        let maps = parse_host_path_maps(&[
            "/projects=/".to_string(),
            "/projects=C:\\".to_string(),
            "/projects=C:/".to_string(),
        ])
        .expect("root maps parse");
        assert_eq!(maps[0].1, "/");
        assert_eq!(maps[1].1, "C:\\");
        assert_eq!(maps[2].1, "C:/");

        for bad in [
            "relative=/tmp/project",
            "/projects=relative/project",
            "/projects=C:relative",
            "C:/projects=C:/project",
            "/projects=",
            "no-separator",
        ] {
            assert!(
                parse_host_path_maps(&[bad.to_string()]).is_err(),
                "expected `{bad}` rejected"
            );
        }
    }

    use super::*;

    /// The client crate deliberately does not depend on the config crate
    /// (adding the dependency would invert the layering; design D2), so its
    /// endpoint consts are pinned here — the root crate is the one place
    /// that depends on both. Drift between the two "4096" defaults must
    /// break the test run, not an operator's deployment.
    #[test]
    fn opencode_client_consts_match_the_config_crate() {
        assert_eq!(
            unicron_opencode_client::DEFAULT_BASE_URL,
            unicron_config::DEFAULT_OPENCODE_BASE_URL
        );
        assert_eq!(
            unicron_opencode_client::BASE_URL_ENV,
            unicron_config::ENV_OPENCODE_BASE_URL
        );
    }

    #[test]
    fn default_model_line_reports_file_and_env_provenance() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fixture = "[project]\npath = \"/tmp/factory\"\n\n[defaults]\n\
                       model = \"opencode/mimo-v2.6-flash-free\"\n\n[sidecar]\n\
                       source = \"/tmp/bestpractices\"\n";
        std::fs::write(dir.path().join(CONFIG_FILE_NAME), fixture).expect("write unicron.toml");

        // File-provided: the summary names the file as the model's origin.
        let config =
            Config::load_from_with(dir.path(), &unicron_config::StaticEnv(&[])).expect("load");
        assert_eq!(
            format_default_model(&config),
            "  default:     opencode/mimo-v2.6-flash-free (from unicron.toml)"
        );

        // Environment-overridden: `UNICRON_DEFAULT_MODEL` wins, and the
        // summary says so.
        struct EnvModel;
        impl unicron_config::EnvSource for EnvModel {
            fn get(&self, key: &str) -> Option<String> {
                (key == unicron_config::ENV_DEFAULT_MODEL)
                    .then(|| "opencode/kimi-k2.5-free".to_string())
            }
        }
        let config = Config::load_from_with(dir.path(), &EnvModel).expect("load");
        assert_eq!(
            format_default_model(&config),
            "  default:     opencode/kimi-k2.5-free (from environment)"
        );
    }

    #[test]
    fn role_summary_uses_builtin_default_and_preserves_overrides() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fixture = "[project]\npath = \"/tmp/factory\"\n\n\
                       [sidecar]\nsource = \"/tmp/bestpractices\"\n\n\
                       [roles.planner]\nmodel = \"opencode/custom\"\n";
        std::fs::write(dir.path().join(CONFIG_FILE_NAME), fixture).expect("write unicron.toml");
        let config =
            Config::load_from_with(dir.path(), &unicron_config::StaticEnv(&[])).expect("load");
        for role in ROLES {
            let (model, source) = config.effective_model_with_source(role).expect("model");
            if role == unicron_config::Role::Planner {
                assert_eq!(
                    (model, source.describe()),
                    ("opencode/custom", "role override")
                );
            } else {
                assert_eq!(
                    (model, source.describe()),
                    (DEFAULT_MODEL, "built-in default")
                );
            }
        }
    }

    #[test]
    fn runtime_image_contents_include_tee_and_diff() {
        let dockerfile = include_str!("../Dockerfile");
        let runtime_copy_list = dockerfile
            .lines()
            .find(|line| line.contains("for tool in awk base64"))
            .expect("runtime utility copy loop exists");
        let tools: Vec<&str> = runtime_copy_list
            .split("for tool in ")
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .split_whitespace()
            .collect();
        assert!(tools.contains(&"tee"), "tee missing: {tools:?}");
        assert!(tools.contains(&"diff"), "diff missing: {tools:?}");
        assert!(
            dockerfile.contains("/usr/bin/diff") && dockerfile.contains("/usr/bin/tee"),
            "ELF dependency copy list must include diff and tee"
        );
        let shim_line = dockerfile
            .lines()
            .find(|line| line.contains("for tool in tar zip unzip"))
            .expect("host-tool shim loop exists");
        assert!(
            !shim_line.contains("tee") && !shim_line.contains("diff"),
            "tee/diff must be real utilities, not host-tool shims: {shim_line}"
        );
    }
}
