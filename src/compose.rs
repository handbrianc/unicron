//! Host-side Compose startup: ensure the host tool bridge is running on the
//! host before `docker compose up` starts the containers.
//!
//! Docker Compose manages containers only, while the host tool bridge must run
//! on the host to execute host binaries and package managers. `unicron up`
//! resolves the same endpoint, path map, and token settings Compose uses
//! (process environment over `.env` over defaults), reuses a reachable bridge
//! or launches `unicron host-bridge` detached, waits for a real bridge probe,
//! and then forwards its arguments to `docker compose up`.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
#[cfg(unix)]
use unicron_server::hosttools::UnixHostToolBackend;
use unicron_server::hosttools::{
    ENV_HOST_TOOLS_SOCKET, ENV_HOST_TOOLS_TCP, ENV_HOST_TOOLS_TOKEN, HostToolBackend,
    TcpHostToolBackend,
};

const ENV_PROJECTS_ROOT: &str = "UNICRON_PROJECTS_ROOT";
const ENV_PROJECTS_HOST_PATH: &str = "UNICRON_PROJECTS_HOST_PATH";
const ENV_HOST_TOOLS_HOST_DIR: &str = "UNICRON_HOST_TOOLS_HOST_DIR";
const ENV_HOST_TOOLS_HOST_SOCKET: &str = "UNICRON_HOST_TOOLS_HOST_SOCKET";
const ENV_HOST_BRIDGE_TCP: &str = "UNICRON_HOST_BRIDGE_TCP";
const ENV_DOCKER_BIN: &str = "UNICRON_DOCKER_BIN";

const DEFAULT_PROJECTS_ROOT: &str = "/projects";
const DEFAULT_PROJECTS_HOST_PATH: &str = "~/project";
const DEFAULT_HOST_TOOLS_DIR: &str = "~/.local/share/unicron-host-tools";
const DEFAULT_CONTAINER_SOCKET: &str = "/run/unicron-host-tools/bridge.sock";

const PROBE_TOOL: &str = "tar";
const PROBE_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(1);
const READINESS_DEADLINE: Duration = Duration::from_secs(15);
const READINESS_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[cfg(windows)]
const CREATE_DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// The transport the host bridge listens on.
#[derive(Debug, Clone, PartialEq, Eq)]
enum BridgeEndpoint {
    #[cfg(unix)]
    Unix {
        socket: PathBuf,
    },
    Tcp {
        bind: String,
        connect: String,
    },
}

impl BridgeEndpoint {
    fn display(&self) -> String {
        match self {
            #[cfg(unix)]
            BridgeEndpoint::Unix { socket } => format!("unix socket `{}`", socket.display()),
            BridgeEndpoint::Tcp { connect, .. } => format!("tcp://{connect}"),
        }
    }
}

/// Resolved host-side bridge start plan derived from Compose settings.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UpPlan {
    endpoint: BridgeEndpoint,
    maps: Vec<String>,
    token: Option<String>,
    host_dir: PathBuf,
    docker_bin: String,
    warnings: Vec<String>,
}

impl UpPlan {
    fn bridge_args(&self) -> Vec<String> {
        let mut args = vec!["host-bridge".to_string()];
        match &self.endpoint {
            #[cfg(unix)]
            BridgeEndpoint::Unix { socket } => {
                args.push("--socket".to_string());
                args.push(socket.display().to_string());
            }
            BridgeEndpoint::Tcp { bind, .. } => {
                args.push("--tcp".to_string());
                args.push(bind.clone());
            }
        }
        for map in &self.maps {
            args.push("--map".to_string());
            args.push(map.clone());
        }
        args
    }

    fn log_path(&self) -> PathBuf {
        self.host_dir.join("bridge.log")
    }

    fn pid_path(&self) -> PathBuf {
        self.host_dir.join("bridge.pid")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BridgeStart {
    Reused,
    Started { pid: u32 },
}

/// Parse the working directory `.env` file with the subset of Compose dotenv
/// syntax the bridge settings need: comments, optional `export`, quoted
/// values, and `#` comments after whitespace on unquoted values.
fn load_dotenv(contents: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for (index, raw_line) in contents.lines().enumerate() {
        let line = if index == 0 {
            raw_line.trim_start_matches('\u{feff}')
        } else {
            raw_line
        };
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export ")
            .or_else(|| line.strip_prefix("export\t"))
            .map(str::trim_start)
            .unwrap_or(line);
        let Some((key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        values.insert(key.to_string(), parse_dotenv_value(raw_value.trim_start()));
    }
    values
}

fn parse_dotenv_value(raw: &str) -> String {
    let raw = raw.trim_end();
    if let Some(rest) = raw.strip_prefix('\'') {
        return rest
            .find('\'')
            .map(|end| rest[..end].to_string())
            .unwrap_or_else(|| rest.to_string());
    }
    if let Some(rest) = raw.strip_prefix('"') {
        let mut value = String::new();
        let mut chars = rest.chars();
        while let Some(character) = chars.next() {
            match character {
                '"' => break,
                '\\' => match chars.next() {
                    Some('n') => value.push('\n'),
                    Some('r') => value.push('\r'),
                    Some('t') => value.push('\t'),
                    Some('\\') => value.push('\\'),
                    Some('"') => value.push('"'),
                    Some(other) => {
                        value.push('\\');
                        value.push(other);
                    }
                    None => value.push('\\'),
                },
                other => value.push(other),
            }
        }
        return value;
    }
    let mut value = raw;
    for marker in [" #", "\t#"] {
        if let Some(position) = value.find(marker) {
            value = &value[..position];
            break;
        }
    }
    value.trim_end().to_string()
}

fn env_value(dotenv: &BTreeMap<String, String>, key: &str) -> Option<String> {
    if let Some(value) = std::env::var(key)
        .ok()
        .filter(|value| !value.trim().is_empty())
    {
        return Some(value);
    }
    dotenv
        .get(key)
        .filter(|value| !value.trim().is_empty())
        .cloned()
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let key = "USERPROFILE";
    #[cfg(not(windows))]
    let key = "HOME";
    std::env::var_os(key)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

fn expand_host_path(cwd: &Path, raw: &str, home: Option<&Path>) -> anyhow::Result<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        bail!("host path is empty");
    }
    let expanded = if raw == "~" {
        home.map(Path::to_path_buf)
            .ok_or_else(|| anyhow!("cannot expand `~`: HOME/USERPROFILE is not set"))?
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        let home = home.ok_or_else(|| anyhow!("cannot expand `~`: HOME/USERPROFILE is not set"))?;
        home.join(rest)
    } else {
        PathBuf::from(raw)
    };
    let path = if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    };
    Ok(path
        .components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect())
}

fn parse_port(address: &str) -> Option<u16> {
    let (_, port) = address.rsplit_once(':')?;
    let port = port.trim();
    port.parse::<u16>().ok().filter(|port| *port > 0)
}

fn default_tcp_bind(container_address: &str) -> anyhow::Result<String> {
    let port = parse_port(container_address).ok_or_else(|| {
        anyhow!(
            "invalid {ENV_HOST_TOOLS_TCP} `{container_address}`: expected host:port (for example host.docker.internal:7890)"
        )
    })?;
    Ok(format!("127.0.0.1:{port}"))
}

fn connect_address(bind: &str) -> String {
    let Some(port) = parse_port(bind) else {
        return bind.to_string();
    };
    let host = bind.rsplit_once(':').map(|(host, _)| host).unwrap_or("");
    match host {
        "0.0.0.0" => format!("127.0.0.1:{port}"),
        "[::]" | "::" => format!("[::1]:{port}"),
        _ => bind.to_string(),
    }
}

fn resolve_plan_with<F>(
    cwd: &Path,
    lookup: &F,
    home: Option<&Path>,
    unix: bool,
) -> anyhow::Result<UpPlan>
where
    F: Fn(&str) -> Option<String>,
{
    let host_dir_raw =
        lookup(ENV_HOST_TOOLS_HOST_DIR).unwrap_or_else(|| DEFAULT_HOST_TOOLS_DIR.to_string());
    let host_dir = expand_host_path(cwd, &host_dir_raw, home)
        .with_context(|| format!("resolving {ENV_HOST_TOOLS_HOST_DIR}"))?;
    let mut warnings = Vec::new();
    let projects_root =
        lookup(ENV_PROJECTS_ROOT).unwrap_or_else(|| DEFAULT_PROJECTS_ROOT.to_string());
    let projects_root = projects_root.trim().trim_end_matches('/');
    if !projects_root.starts_with('/') || projects_root.is_empty() {
        bail!(
            "{ENV_PROJECTS_ROOT} `{projects_root}` must be an absolute in-container path (for example /projects)"
        );
    }
    let projects_host =
        lookup(ENV_PROJECTS_HOST_PATH).unwrap_or_else(|| DEFAULT_PROJECTS_HOST_PATH.to_string());
    let maps = if projects_host.trim() == "projects" {
        warnings.push(format!(
            "{ENV_PROJECTS_HOST_PATH}=projects uses a named Docker volume; the host tool bridge gets no host path map, so host tools cannot access project files"
        ));
        Vec::new()
    } else {
        let host_path = expand_host_path(cwd, &projects_host, home)
            .with_context(|| format!("resolving {ENV_PROJECTS_HOST_PATH}"))?;
        vec![format!("{}={}", projects_root, host_path.display())]
    };

    let token = lookup(ENV_HOST_TOOLS_TOKEN);
    let endpoint = if let Some(container_tcp) = lookup(ENV_HOST_TOOLS_TCP) {
        if token.is_none() {
            bail!(
                "{ENV_HOST_TOOLS_TCP} selects TCP mode but {ENV_HOST_TOOLS_TOKEN} is unset; set a non-empty {ENV_HOST_TOOLS_TOKEN} in the environment or .env"
            );
        }
        let bind = match lookup(ENV_HOST_BRIDGE_TCP) {
            Some(bind) => bind,
            None => default_tcp_bind(&container_tcp)?,
        };
        let connect = connect_address(&bind);
        BridgeEndpoint::Tcp { bind, connect }
    } else if unix {
        #[cfg(unix)]
        {
            let host_socket = match lookup(ENV_HOST_TOOLS_HOST_SOCKET) {
                Some(raw) => expand_host_path(cwd, &raw, home)
                    .with_context(|| format!("resolving {ENV_HOST_TOOLS_HOST_SOCKET}"))?,
                None => {
                    let container_socket = lookup(ENV_HOST_TOOLS_SOCKET)
                        .unwrap_or_else(|| DEFAULT_CONTAINER_SOCKET.to_string());
                    let file_name = Path::new(&container_socket)
                        .file_name()
                        .ok_or_else(|| {
                            anyhow!(
                                "invalid {ENV_HOST_TOOLS_SOCKET} `{container_socket}`: expected a socket file path"
                            )
                        })?
                        .to_os_string();
                    host_dir.join(file_name)
                }
            };
            BridgeEndpoint::Unix {
                socket: host_socket,
            }
        }
        #[cfg(not(unix))]
        {
            let _ = unix;
            bail!(
                "host tool bridge on this platform requires TCP: set {ENV_HOST_TOOLS_TCP} and a non-empty {ENV_HOST_TOOLS_TOKEN} in the environment or .env"
            );
        }
    } else {
        bail!(
            "host tool bridge on this platform requires TCP: set {ENV_HOST_TOOLS_TCP} and a non-empty {ENV_HOST_TOOLS_TOKEN} in the environment or .env"
        );
    };
    let docker_bin = lookup(ENV_DOCKER_BIN).unwrap_or_else(|| "docker".to_string());
    Ok(UpPlan {
        endpoint,
        maps,
        token,
        host_dir,
        docker_bin,
        warnings,
    })
}

fn resolve_up_plan(cwd: &Path) -> anyhow::Result<UpPlan> {
    let dotenv_path = cwd.join(".env");
    let dotenv = match std::fs::read_to_string(&dotenv_path) {
        Ok(contents) => load_dotenv(&contents),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(error) => {
            return Err(error).with_context(|| format!("reading {}", dotenv_path.display()));
        }
    };
    let lookup = |key: &str| env_value(&dotenv, key);
    let home = home_dir();
    resolve_plan_with(cwd, &lookup, home.as_deref(), cfg!(unix))
}

fn backend_for(plan: &UpPlan) -> Arc<dyn HostToolBackend> {
    match &plan.endpoint {
        #[cfg(unix)]
        BridgeEndpoint::Unix { socket } => {
            Arc::new(UnixHostToolBackend::new(socket.clone()).with_token(plan.token.clone()))
        }
        BridgeEndpoint::Tcp { connect, .. } => {
            Arc::new(TcpHostToolBackend::new(connect.clone(), plan.token.clone()))
        }
    }
}

async fn bridge_reachable(backend: &Arc<dyn HostToolBackend>) -> bool {
    matches!(
        tokio::time::timeout(PROBE_ATTEMPT_TIMEOUT, backend.probe(PROBE_TOOL)).await,
        Ok(Ok(_))
    )
}

#[cfg(unix)]
fn detach_command(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid` is async-signal-safe and runs between fork and exec in
    // the child, where only the closing of inherited descriptors and this
    // call occur.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

#[cfg(windows)]
fn detach_command(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(CREATE_DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

async fn ensure_host_bridge(plan: &UpPlan) -> anyhow::Result<BridgeStart> {
    let backend = backend_for(plan);
    if bridge_reachable(&backend).await {
        return Ok(BridgeStart::Reused);
    }
    std::fs::create_dir_all(&plan.host_dir).with_context(|| {
        format!(
            "failed to create host tool bridge directory `{}`",
            plan.host_dir.display()
        )
    })?;
    let log_path = plan.log_path();
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("opening host tool bridge log `{}`", log_path.display()))?;
    let stderr = log
        .try_clone()
        .with_context(|| format!("opening host tool bridge log `{}`", log_path.display()))?;
    let executable = std::env::current_exe()
        .context("failed to determine the unicron executable to start host-bridge")?;
    let mut command = Command::new(&executable);
    command
        .args(plan.bridge_args())
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr));
    if let Some(token) = &plan.token {
        command.env(ENV_HOST_TOOLS_TOKEN, token);
    }
    detach_command(&mut command);
    let mut child = command.spawn().with_context(|| {
        format!(
            "failed to start host tool bridge at {} (see {})",
            plan.endpoint.display(),
            log_path.display()
        )
    })?;
    let pid = child.id();
    let _ = std::fs::write(plan.pid_path(), format!("{pid}\n"));

    let deadline = Instant::now() + READINESS_DEADLINE;
    loop {
        if bridge_reachable(&backend).await {
            return Ok(BridgeStart::Started { pid });
        }
        if let Some(status) = child
            .try_wait()
            .context("checking host tool bridge process")?
        {
            bail!(
                "host tool bridge at {} exited before becoming ready ({status}); see {}",
                plan.endpoint.display(),
                log_path.display()
            );
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "host tool bridge at {} did not answer within {}s; see {}",
                plan.endpoint.display(),
                READINESS_DEADLINE.as_secs(),
                log_path.display()
            );
        }
        tokio::time::sleep(READINESS_POLL_INTERVAL).await;
    }
}

fn status_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

pub(crate) async fn compose_up(args: Vec<String>) -> anyhow::Result<i32> {
    let cwd = std::env::current_dir().context("failed to determine current directory")?;
    let plan = resolve_up_plan(&cwd)?;
    for warning in &plan.warnings {
        eprintln!("unicron up: warning: {warning}");
    }
    match ensure_host_bridge(&plan).await? {
        BridgeStart::Reused => eprintln!(
            "unicron up: host tool bridge already reachable at {}",
            plan.endpoint.display()
        ),
        BridgeStart::Started { pid } => eprintln!(
            "unicron up: started host tool bridge (pid {pid}) at {}",
            plan.endpoint.display()
        ),
    }
    let status = Command::new(&plan.docker_bin)
        .arg("compose")
        .arg("up")
        .args(&args)
        .status()
        .with_context(|| format!("failed to run `{} compose up`", plan.docker_bin))?;
    Ok(status_code(status))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let values: BTreeMap<String, String> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        move |key| values.get(key).cloned()
    }

    #[test]
    fn dotenv_parses_comments_export_and_quotes() {
        let values = load_dotenv(
            "\u{feff}# comment\n\
             export UNICRON_PROJECTS_ROOT=/work/projects\n\
             UNICRON_HOST_TOOLS_TOKEN=\"abc\\n123\" # trailing\n\
             UNICRON_HOST_TOOLS_HOST_DIR='~/bridge dir'\n\
             UNICRON_PROJECTS_HOST_PATH=/srv/foo # inline comment\n",
        );
        assert_eq!(
            values.get("UNICRON_PROJECTS_ROOT").map(String::as_str),
            Some("/work/projects")
        );
        assert_eq!(
            values.get("UNICRON_HOST_TOOLS_TOKEN").map(String::as_str),
            Some("abc\n123")
        );
        assert_eq!(
            values
                .get("UNICRON_HOST_TOOLS_HOST_DIR")
                .map(String::as_str),
            Some("~/bridge dir")
        );
        assert_eq!(
            values.get("UNICRON_PROJECTS_HOST_PATH").map(String::as_str),
            Some("/srv/foo")
        );
    }

    #[test]
    fn unix_defaults_map_projects_and_bridge_socket() {
        let home = Path::new("/home/operator");
        let plan = resolve_plan_with(Path::new("/repo"), &lookup(&[]), Some(home), true)
            .expect("unix defaults");
        assert_eq!(
            plan.endpoint,
            BridgeEndpoint::Unix {
                socket: PathBuf::from("/home/operator/.local/share/unicron-host-tools/bridge.sock")
            }
        );
        assert_eq!(
            plan.maps,
            vec!["/projects=/home/operator/project".to_string()]
        );
        assert_eq!(plan.token, None);
        assert_eq!(plan.docker_bin, "docker");
    }

    #[test]
    fn custom_projects_and_socket_paths_resolve_against_cwd() {
        let home = Path::new("/home/operator");
        let env = lookup(&[
            ("UNICRON_PROJECTS_ROOT", "/work"),
            ("UNICRON_PROJECTS_HOST_PATH", "./data/projects"),
            ("UNICRON_HOST_TOOLS_HOST_DIR", "./bridge"),
            (
                "UNICRON_HOST_TOOLS_SOCKET",
                "/run/unicron-host-tools/custom.sock",
            ),
            ("UNICRON_HOST_TOOLS_TOKEN", "secret"),
        ]);
        let plan =
            resolve_plan_with(Path::new("/repo"), &env, Some(home), true).expect("custom paths");
        assert_eq!(
            plan.endpoint,
            BridgeEndpoint::Unix {
                socket: PathBuf::from("/repo/bridge/custom.sock")
            }
        );
        assert_eq!(plan.maps, vec!["/work=/repo/data/projects".to_string()]);
        assert_eq!(plan.token.as_deref(), Some("secret"));
        assert_eq!(
            plan.bridge_args(),
            vec![
                "host-bridge".to_string(),
                "--socket".to_string(),
                "/repo/bridge/custom.sock".to_string(),
                "--map".to_string(),
                "/work=/repo/data/projects".to_string(),
            ]
        );
    }

    #[test]
    fn host_socket_override_wins() {
        let home = Path::new("/home/operator");
        let env = lookup(&[(
            "UNICRON_HOST_TOOLS_HOST_SOCKET",
            "/var/run/unicron/bridge.sock",
        )]);
        let plan =
            resolve_plan_with(Path::new("/repo"), &env, Some(home), true).expect("socket override");
        assert_eq!(
            plan.endpoint,
            BridgeEndpoint::Unix {
                socket: PathBuf::from("/var/run/unicron/bridge.sock")
            }
        );
    }

    #[test]
    fn tcp_mode_requires_token_and_derives_loopback_bind() {
        let home = Path::new("/home/operator");
        let env = lookup(&[("UNICRON_HOST_TOOLS_TCP", "host.docker.internal:8123")]);
        let error = resolve_plan_with(Path::new("/repo"), &env, Some(home), true)
            .expect_err("missing token must refuse");
        assert!(
            error.to_string().contains("UNICRON_HOST_TOOLS_TOKEN"),
            "{error}"
        );

        let env = lookup(&[
            ("UNICRON_HOST_TOOLS_TCP", "host.docker.internal:8123"),
            ("UNICRON_HOST_TOOLS_TOKEN", "abc"),
        ]);
        let plan = resolve_plan_with(Path::new("/repo"), &env, Some(home), true).expect("tcp plan");
        assert_eq!(
            plan.endpoint,
            BridgeEndpoint::Tcp {
                bind: "127.0.0.1:8123".to_string(),
                connect: "127.0.0.1:8123".to_string(),
            }
        );
        assert_eq!(plan.token.as_deref(), Some("abc"));
    }

    #[test]
    fn tcp_wildcard_bind_probes_loopback_and_custom_bind_wins() {
        let home = Path::new("/home/operator");
        let env = lookup(&[
            ("UNICRON_HOST_TOOLS_TCP", "host.docker.internal:7890"),
            ("UNICRON_HOST_TOOLS_TOKEN", "abc"),
            ("UNICRON_HOST_BRIDGE_TCP", "0.0.0.0:9999"),
        ]);
        let plan = resolve_plan_with(Path::new("/repo"), &env, Some(home), true).expect("tcp bind");
        assert_eq!(
            plan.endpoint,
            BridgeEndpoint::Tcp {
                bind: "0.0.0.0:9999".to_string(),
                connect: "127.0.0.1:9999".to_string(),
            }
        );
    }

    #[test]
    fn non_unix_without_tcp_refuses_unix_socket_mode() {
        let home = Path::new("/home/operator");
        let error = resolve_plan_with(Path::new("/repo"), &lookup(&[]), Some(home), false)
            .expect_err("windows requires TCP");
        assert!(
            error.to_string().contains("requires TCP")
                && error.to_string().contains("UNICRON_HOST_TOOLS_TCP")
                && error.to_string().contains("UNICRON_HOST_TOOLS_TOKEN"),
            "{error}"
        );
    }

    #[test]
    fn named_volume_projects_skips_host_map_with_warning() {
        let home = Path::new("/home/operator");
        let env = lookup(&[("UNICRON_PROJECTS_HOST_PATH", "projects")]);
        let plan =
            resolve_plan_with(Path::new("/repo"), &env, Some(home), true).expect("named volume");
        assert!(plan.maps.is_empty());
        assert_eq!(plan.warnings.len(), 1);
        assert!(plan.warnings[0].contains("named Docker volume"));
    }

    #[test]
    fn dotenv_values_feed_plan_and_docker_bin_override() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let bridge = dir.path().join("bridge");
        std::fs::write(
            dir.path().join(".env"),
            format!(
                "UNICRON_PROJECTS_HOST_PATH=self\nUNICRON_HOST_TOOLS_HOST_DIR={}\nUNICRON_DOCKER_BIN=/opt/docker\n",
                bridge.display()
            ),
        )
        .expect("write .env");
        let env_dir = dir.path();
        // Read the file through the same parser resolve_up_plan uses with an
        // injected cwd and home, keeping process-environment leakage out of
        // the assertion.
        let contents = std::fs::read_to_string(env_dir.join(".env")).expect(".env");
        let dotenv = load_dotenv(&contents);
        let lookup = |key: &str| dotenv.get(key).cloned();
        let plan = resolve_plan_with(env_dir, &lookup, Some(&home), true).expect("plan");
        assert_eq!(
            plan.maps,
            vec![format!("/projects={}", env_dir.join("self").display())]
        );
        assert_eq!(plan.host_dir, bridge);
        assert_eq!(plan.docker_bin, "/opt/docker");
    }

    #[test]
    fn parse_port_handles_ipv6_and_rejects_bad_addresses() {
        assert_eq!(parse_port("host.docker.internal:7890"), Some(7890));
        assert_eq!(parse_port("[::1]:7890"), Some(7890));
        assert_eq!(parse_port("host.docker.internal"), None);
        assert_eq!(parse_port("host.docker.internal:0"), None);
        assert!(default_tcp_bind("host.docker.internal").is_err());
    }
}
