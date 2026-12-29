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
use unicron_server::hosttools::{ENV_HOST_TOOLS_SOCKET, UnixHostToolBackend};
use unicron_server::hosttools::{
    ENV_HOST_TOOLS_TCP, ENV_HOST_TOOLS_TOKEN, HostProbe, HostToolBackend, TcpHostToolBackend,
};

const ENV_PROJECTS_ROOT: &str = "UNICRON_PROJECTS_ROOT";
const ENV_PROJECTS_HOST_PATH: &str = "UNICRON_PROJECTS_HOST_PATH";
const ENV_HOST_TOOLS_HOST_DIR: &str = "UNICRON_HOST_TOOLS_HOST_DIR";
#[cfg(unix)]
const ENV_HOST_TOOLS_HOST_SOCKET: &str = "UNICRON_HOST_TOOLS_HOST_SOCKET";
const ENV_HOST_BRIDGE_TCP: &str = "UNICRON_HOST_BRIDGE_TCP";
const ENV_DOCKER_BIN: &str = "UNICRON_DOCKER_BIN";

const DEFAULT_PROJECTS_ROOT: &str = "/projects";
const DEFAULT_PROJECTS_HOST_PATH: &str = "~/project";
const DEFAULT_HOST_TOOLS_DIR: &str = "~/.local/share/unicron-host-tools";
#[cfg(unix)]
const CONTAINER_SOCKET_MOUNT: &str = "/run/unicron-host-tools";
#[cfg(unix)]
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
    if let Some(position) = [" #", "\t#"]
        .iter()
        .filter_map(|marker| value.find(marker))
        .min()
    {
        value = &value[..position];
    }
    value.trim_end().to_string()
}

/// Resolve one Compose variable: a process-environment entry (even an empty
/// one) overrides `.env`, and an empty value means "use the default" just as
/// Compose's `${VAR:-default}` interpolation does. `None` is unset.
fn env_value(
    process: &impl Fn(&str) -> Option<String>,
    dotenv: &BTreeMap<String, String>,
    key: &str,
) -> Option<String> {
    let value = match process(key) {
        Some(value) => value,
        None => dotenv.get(key).cloned()?,
    };
    (!value.is_empty()).then_some(value)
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

fn parse_host_port(address: &str) -> Option<(&str, u16)> {
    let address = address.trim();
    let (host, port) = address.rsplit_once(':')?;
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    let port = port.trim().parse::<u16>().ok().filter(|port| *port > 0)?;
    Some((host, port))
}

fn parse_port(address: &str) -> Option<u16> {
    parse_host_port(address).map(|(_, port)| port)
}

fn trim_host_separators(raw: &str) -> &str {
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

fn normalize_map_entry(entry: &str) -> Option<(String, String)> {
    let (container, host) = entry.split_once('=')?;
    let container = container.trim_end_matches('/').to_string();
    let host = trim_host_separators(host);
    if container.is_empty() || host.is_empty() {
        return None;
    }
    Some((container, host.to_string()))
}

fn normalized_path_maps(maps: &[String]) -> Option<Vec<(String, String)>> {
    let mut normalized = maps
        .iter()
        .map(|entry| normalize_map_entry(entry))
        .collect::<Option<Vec<_>>>()?;
    normalized.sort();
    Some(normalized)
}

fn format_path_maps(maps: &[(String, String)]) -> String {
    if maps.is_empty() {
        return "(none)".to_string();
    }
    maps.iter()
        .map(|(container, host)| format!("{container}={host}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Refuse to reuse a reachable bridge whose configured path maps do not
/// match the Compose mapping, since host commands would resolve to the wrong
/// host directory. A bridge that does not report maps predates this check.
fn verify_bridge_path_maps(plan: &UpPlan, probe: &HostProbe) -> anyhow::Result<()> {
    let expected = normalized_path_maps(&plan.maps)
        .ok_or_else(|| anyhow!("resolved host path map is malformed"))?;
    let Some(actual_maps) = probe.path_maps.as_deref() else {
        bail!(
            "host tool bridge at {} does not report its configured path maps, so reuse cannot be verified (the running bridge may be an older build); restart it (stop the process at this endpoint; any PID in `{}` is a hint only), then run `unicron up` again",
            plan.endpoint.display(),
            plan.pid_path().display()
        );
    };
    let actual = normalized_path_maps(actual_maps).ok_or_else(|| {
        anyhow!(
            "host tool bridge at {} reported an invalid path map: {:?}",
            plan.endpoint.display(),
            actual_maps
        )
    })?;
    if actual != expected {
        bail!(
            "host tool bridge at {} is running with path maps {}, but this Compose configuration needs {}; restart the bridge (stop the process at this endpoint; any PID in `{}` is a hint only), then run `unicron up` again",
            plan.endpoint.display(),
            format_path_maps(&actual),
            format_path_maps(&expected),
            plan.pid_path().display()
        );
    }
    Ok(())
}

#[cfg(unix)]
fn socket_path_under_mount(host_dir: &Path, container_socket: &str) -> anyhow::Result<PathBuf> {
    let container_socket = container_socket.trim();
    let relative = Path::new(container_socket)
        .strip_prefix(CONTAINER_SOCKET_MOUNT)
        .map_err(|_| {
            anyhow!(
                "invalid {ENV_HOST_TOOLS_SOCKET} `{container_socket}`: the container socket must live under `{CONTAINER_SOCKET_MOUNT}` (the directory Compose mounts); set {ENV_HOST_TOOLS_HOST_SOCKET} to the exact host socket path if the socket lives elsewhere"
            )
        })?;
    let mut relative_path = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => relative_path.push(part),
            Component::CurDir => {}
            _ => {
                bail!(
                    "invalid {ENV_HOST_TOOLS_SOCKET} `{container_socket}`: path escapes `{CONTAINER_SOCKET_MOUNT}`"
                );
            }
        }
    }
    if relative_path.as_os_str().is_empty() {
        bail!(
            "invalid {ENV_HOST_TOOLS_SOCKET} `{container_socket}`: expected a socket file path under `{CONTAINER_SOCKET_MOUNT}`"
        );
    }
    Ok(host_dir.join(relative_path))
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
    let non_empty = |key: &str| lookup(key).filter(|value| !value.is_empty());
    let host_dir_raw =
        non_empty(ENV_HOST_TOOLS_HOST_DIR).unwrap_or_else(|| DEFAULT_HOST_TOOLS_DIR.to_string());
    let host_dir = expand_host_path(cwd, &host_dir_raw, home)
        .with_context(|| format!("resolving {ENV_HOST_TOOLS_HOST_DIR}"))?;
    let mut warnings = Vec::new();
    let projects_root =
        non_empty(ENV_PROJECTS_ROOT).unwrap_or_else(|| DEFAULT_PROJECTS_ROOT.to_string());
    let projects_root = projects_root.trim().trim_end_matches('/');
    if !projects_root.starts_with('/') || projects_root.is_empty() {
        bail!(
            "{ENV_PROJECTS_ROOT} `{projects_root}` must be an absolute in-container path (for example /projects)"
        );
    }
    let projects_host =
        non_empty(ENV_PROJECTS_HOST_PATH).unwrap_or_else(|| DEFAULT_PROJECTS_HOST_PATH.to_string());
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

    let token = non_empty(ENV_HOST_TOOLS_TOKEN);
    if let Some(value) = token.as_deref()
        && (value.trim().is_empty() || value.trim() != value)
    {
        // Never echo the token itself in the error.
        bail!(
            "{ENV_HOST_TOOLS_TOKEN} must be non-empty without leading or trailing whitespace; remove the surrounding spaces or quoting so the bridge and containers receive identical token bytes"
        );
    }
    let endpoint = if let Some(container_tcp_raw) = non_empty(ENV_HOST_TOOLS_TCP) {
        let container_tcp = container_tcp_raw.trim().to_string();
        let container_port = parse_port(&container_tcp).ok_or_else(|| {
            anyhow!(
                "invalid {ENV_HOST_TOOLS_TCP} `{container_tcp}`: expected host:port (for example host.docker.internal:7890)"
            )
        })?;
        if token.is_none() {
            bail!(
                "{ENV_HOST_TOOLS_TCP} selects TCP mode but {ENV_HOST_TOOLS_TOKEN} is unset; set a non-empty {ENV_HOST_TOOLS_TOKEN} in the environment or .env"
            );
        }
        let bind = match non_empty(ENV_HOST_BRIDGE_TCP) {
            Some(bind_raw) => {
                let bind = bind_raw.trim().to_string();
                let bind_port = parse_port(&bind).ok_or_else(|| {
                    anyhow!(
                        "invalid {ENV_HOST_BRIDGE_TCP} `{bind}`: expected host:port (for example 127.0.0.1:7890 or 0.0.0.0:7890)"
                    )
                })?;
                if bind_port != container_port {
                    bail!(
                        "{ENV_HOST_BRIDGE_TCP} `{bind}` uses port {bind_port}, but {ENV_HOST_TOOLS_TCP} `{container_tcp}` sends containers to port {container_port}; the host bridge bind port must match the container-facing port"
                    );
                }
                bind
            }
            None => default_tcp_bind(&container_tcp)?,
        };
        let connect = connect_address(&bind);
        BridgeEndpoint::Tcp { bind, connect }
    } else if unix {
        #[cfg(unix)]
        {
            let host_socket = match non_empty(ENV_HOST_TOOLS_HOST_SOCKET) {
                Some(raw) => expand_host_path(cwd, &raw, home)
                    .with_context(|| format!("resolving {ENV_HOST_TOOLS_HOST_SOCKET}"))?,
                None => {
                    let container_socket = non_empty(ENV_HOST_TOOLS_SOCKET)
                        .unwrap_or_else(|| DEFAULT_CONTAINER_SOCKET.to_string());
                    socket_path_under_mount(&host_dir, &container_socket)?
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
    let docker_bin = non_empty(ENV_DOCKER_BIN).unwrap_or_else(|| "docker".to_string());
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
    let process_env =
        |key: &str| std::env::var_os(key).map(|value| value.to_string_lossy().into_owned());
    let lookup = |key: &str| env_value(&process_env, &dotenv, key);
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

async fn probe_bridge(backend: &Arc<dyn HostToolBackend>) -> Option<HostProbe> {
    match tokio::time::timeout(PROBE_ATTEMPT_TIMEOUT, backend.probe(PROBE_TOOL)).await {
        Ok(Ok(probe)) => Some(probe),
        _ => None,
    }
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
    if let Some(probe) = probe_bridge(&backend).await {
        verify_bridge_path_maps(plan, &probe)?;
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
        if probe_bridge(&backend).await.is_some() {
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

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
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
             UNICRON_PROJECTS_HOST_PATH=/srv/foo # inline comment\n\
             UNICRON_TAB_COMMENT=secret\t# comment # more\n",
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
        assert_eq!(
            values.get("UNICRON_TAB_COMMENT").map(String::as_str),
            Some("secret"),
            "comment stripping must use the earliest whitespace-before-# marker"
        );
    }

    #[cfg(unix)]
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

    #[cfg(unix)]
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

    #[cfg(unix)]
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
    fn tcp_wildcard_bind_on_same_port_probes_loopback() {
        let home = Path::new("/home/operator");
        let env = lookup(&[
            ("UNICRON_HOST_TOOLS_TCP", "host.docker.internal:7890"),
            ("UNICRON_HOST_TOOLS_TOKEN", "abc"),
            ("UNICRON_HOST_BRIDGE_TCP", "0.0.0.0:7890"),
        ]);
        let plan = resolve_plan_with(Path::new("/repo"), &env, Some(home), true).expect("tcp bind");
        assert_eq!(
            plan.endpoint,
            BridgeEndpoint::Tcp {
                bind: "0.0.0.0:7890".to_string(),
                connect: "127.0.0.1:7890".to_string(),
            }
        );
    }

    #[test]
    fn tcp_bind_port_mismatch_is_refused() {
        let home = Path::new("/home/operator");
        let env = lookup(&[
            ("UNICRON_HOST_TOOLS_TCP", "host.docker.internal:7890"),
            ("UNICRON_HOST_TOOLS_TOKEN", "abc"),
            ("UNICRON_HOST_BRIDGE_TCP", "0.0.0.0:9999"),
        ]);
        let error = resolve_plan_with(Path::new("/repo"), &env, Some(home), true)
            .expect_err("bind port mismatch must refuse");
        let text = error.to_string();
        assert!(
            text.contains("7890") && text.contains("9999"),
            "error must name both ports: {text}"
        );
        assert!(text.contains("UNICRON_HOST_BRIDGE_TCP"), "{text}");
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
        let env = lookup(&[
            ("UNICRON_HOST_TOOLS_TCP", "host.docker.internal:7890"),
            ("UNICRON_HOST_TOOLS_TOKEN", "abc"),
            ("UNICRON_PROJECTS_HOST_PATH", "projects"),
        ]);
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
                "UNICRON_PROJECTS_HOST_PATH=self\nUNICRON_HOST_TOOLS_HOST_DIR={}\nUNICRON_DOCKER_BIN=/opt/docker\nUNICRON_HOST_TOOLS_TCP=host.docker.internal:7890\nUNICRON_HOST_TOOLS_TOKEN=abc\n",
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
        assert_eq!(parse_port(":7890"), None);
        assert!(default_tcp_bind("host.docker.internal").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn container_socket_subdirectories_are_preserved_under_the_host_dir() {
        let home = Path::new("/home/operator");
        let env = lookup(&[
            ("UNICRON_HOST_TOOLS_HOST_DIR", "/srv/host-tools"),
            (
                "UNICRON_HOST_TOOLS_SOCKET",
                "/run/unicron-host-tools/nested/deep/bridge.sock",
            ),
        ]);
        let plan = resolve_plan_with(Path::new("/repo"), &env, Some(home), true)
            .expect("nested socket supported");
        assert_eq!(
            plan.endpoint,
            BridgeEndpoint::Unix {
                socket: PathBuf::from("/srv/host-tools/nested/deep/bridge.sock")
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn container_socket_outside_or_escaping_the_mount_is_refused() {
        let home = Path::new("/home/operator");
        for socket in [
            "/tmp/unicron.sock",
            "/run/unicron-host-tools/../escape.sock",
            "/run/unicron-host-tools",
        ] {
            let env = lookup(&[
                ("UNICRON_HOST_TOOLS_HOST_DIR", "/srv/host-tools"),
                ("UNICRON_HOST_TOOLS_SOCKET", socket),
            ]);
            let error = resolve_plan_with(Path::new("/repo"), &env, Some(home), true)
                .expect_err("socket outside mount must refuse");
            assert!(
                error.to_string().contains("UNICRON_HOST_TOOLS_SOCKET"),
                "{socket}: {error}"
            );
        }
    }

    #[test]
    fn token_with_surrounding_whitespace_is_refused_without_echoing_it() {
        let home = Path::new("/home/operator");
        let env = lookup(&[
            ("UNICRON_HOST_TOOLS_TCP", "host.docker.internal:7890"),
            ("UNICRON_HOST_TOOLS_TOKEN", " secret "),
        ]);
        let error = resolve_plan_with(Path::new("/repo"), &env, Some(home), true)
            .expect_err("token with whitespace must refuse");
        let text = error.to_string();
        assert!(text.contains("UNICRON_HOST_TOOLS_TOKEN"), "{text}");
        assert!(
            !text.contains("secret"),
            "error must not echo token: {text}"
        );
    }

    #[test]
    fn empty_process_variable_overrides_dotenv_and_falls_back_to_default() {
        let dotenv =
            load_dotenv("UNICRON_HOST_TOOLS_TOKEN=from-file\nUNICRON_DOCKER_BIN=/from/file\n");
        let process = |key: &str| match key {
            "UNICRON_HOST_TOOLS_TOKEN" => Some(String::new()),
            "UNICRON_DOCKER_BIN" => None,
            _ => None,
        };
        assert_eq!(
            env_value(&process, &dotenv, "UNICRON_HOST_TOOLS_TOKEN"),
            None,
            "present-but-empty process value must not fall through to .env"
        );
        assert_eq!(
            env_value(&process, &dotenv, "UNICRON_DOCKER_BIN").as_deref(),
            Some("/from/file"),
            "absent process value still reads .env"
        );
        let process = |_: &str| Some("override".to_string());
        assert_eq!(
            env_value(&process, &dotenv, "UNICRON_HOST_TOOLS_TOKEN").as_deref(),
            Some("override")
        );
    }

    fn tcp_plan_with_map(map: &str) -> UpPlan {
        UpPlan {
            endpoint: BridgeEndpoint::Tcp {
                bind: "127.0.0.1:7890".to_string(),
                connect: "127.0.0.1:7890".to_string(),
            },
            maps: vec![map.to_string()],
            token: Some("secret".to_string()),
            host_dir: PathBuf::from("/tmp/unicron-host-tools"),
            docker_bin: "docker".to_string(),
            warnings: Vec::new(),
        }
    }

    fn probe_with_maps(path_maps: Option<Vec<String>>) -> HostProbe {
        HostProbe {
            tool: "tar".to_string(),
            available: true,
            path: Some("/usr/bin/tar".to_string()),
            plan: None,
            path_maps,
        }
    }

    #[test]
    fn reused_bridge_must_report_matching_path_maps() {
        let plan = tcp_plan_with_map("/projects=/srv/a");
        verify_bridge_path_maps(
            &plan,
            &probe_with_maps(Some(vec!["/projects=/srv/a".into()])),
        )
        .expect("matching maps are reusable");

        let mismatch = probe_with_maps(Some(vec!["/projects=/srv/b".to_string()]));
        let error =
            verify_bridge_path_maps(&plan, &mismatch).expect_err("different map must refuse reuse");
        let text = error.to_string();
        assert!(
            text.contains("/srv/a") && text.contains("/srv/b"),
            "error must name both maps: {text}"
        );
        assert!(text.contains("restart"), "{text}");

        let unknown = probe_with_maps(None);
        let error = verify_bridge_path_maps(&plan, &unknown)
            .expect_err("bridge without map report must refuse reuse");
        assert!(error.to_string().contains("restart"), "{error}");
    }
}
