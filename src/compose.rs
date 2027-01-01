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
    ENV_HOST_TOOLS_TCP, ENV_HOST_TOOLS_TOKEN, HostBridgeProbeErrorKind, HostProbe, HostToolBackend,
    TcpHostToolBackend,
};

const ENV_PROJECTS_ROOT: &str = "UNICRON_PROJECTS_ROOT";
const ENV_PROJECTS_HOST_PATH: &str = "UNICRON_PROJECTS_HOST_PATH";
const ENV_UNICRON_UID: &str = "UNICRON_UID";
const ENV_UNICRON_GID: &str = "UNICRON_GID";
const ENV_HOST_TOOLS_HOST_DIR: &str = "UNICRON_HOST_TOOLS_HOST_DIR";
#[cfg(unix)]
const ENV_HOST_TOOLS_HOST_SOCKET: &str = "UNICRON_HOST_TOOLS_HOST_SOCKET";
const ENV_HOST_BRIDGE_TCP: &str = "UNICRON_HOST_BRIDGE_TCP";
const ENV_DOCKER_BIN: &str = "UNICRON_DOCKER_BIN";

const DEFAULT_PROJECTS_ROOT: &str = "/projects";
const DEFAULT_PROJECTS_HOST_PATH: &str = "~/projects";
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
    /// Host bind source for the projects mount; `None` when the named volume
    /// `projects` is selected.
    projects_host: Option<PathBuf>,
    /// Resolved host runtime identity (`UNICRON_UID`, `UNICRON_GID`) on Unix,
    /// applied to a newly created host projects directory and passed to Compose.
    runtime_identity: Option<(u32, u32)>,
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProbeOutcome {
    Reachable(HostProbe),
    EndpointAbsent,
    Failed(String),
}

/// Parse the working directory `.env` file with the subset of Compose dotenv
/// syntax the bridge settings need: comments, optional `export`, quoted
/// values, and Compose-style variable interpolation in unquoted and
/// double-quoted values (single-quoted values stay literal).
#[cfg(test)]
fn load_dotenv(contents: &str) -> anyhow::Result<BTreeMap<String, String>> {
    let process_env =
        |key: &str| std::env::var_os(key).map(|value| value.to_string_lossy().into_owned());
    load_dotenv_with(contents, &process_env)
}

fn load_dotenv_with(
    contents: &str,
    process_env: &impl Fn(&str) -> Option<String>,
) -> anyhow::Result<BTreeMap<String, String>> {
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
        let parsed = {
            let lookup = |lookup_key: &str| {
                process_env(lookup_key).or_else(|| values.get(lookup_key).cloned())
            };
            parse_dotenv_value(raw_value.trim_start(), &lookup)
                .with_context(|| format!("invalid interpolation for {key}"))?
        };
        values.insert(key.to_string(), parsed);
    }
    Ok(values)
}

const ESCAPED_DOLLAR: char = '\u{1}';

fn parse_dotenv_value(
    raw: &str,
    lookup: &impl Fn(&str) -> Option<String>,
) -> anyhow::Result<String> {
    let raw = raw.trim_end();
    if let Some(rest) = raw.strip_prefix('\'') {
        let mut value = String::new();
        let mut chars = rest.chars();
        while let Some(character) = chars.next() {
            match character {
                '\'' => break,
                '\\' => match chars.next() {
                    Some('\'') => value.push('\''),
                    Some(other) => {
                        value.push('\\');
                        value.push(other);
                    }
                    None => value.push('\\'),
                },
                other => value.push(other),
            }
        }
        return Ok(value);
    }
    if let Some(rest) = raw.strip_prefix('"') {
        let mut literal = String::new();
        let mut chars = rest.chars();
        while let Some(character) = chars.next() {
            match character {
                '"' => break,
                '\\' => match chars.next() {
                    Some('n') => literal.push('\n'),
                    Some('r') => literal.push('\r'),
                    Some('t') => literal.push('\t'),
                    Some('\\') => literal.push('\\'),
                    Some('"') => literal.push('"'),
                    Some('$') => literal.push(ESCAPED_DOLLAR),
                    Some(other) => {
                        literal.push('\\');
                        literal.push(other);
                    }
                    None => literal.push('\\'),
                },
                other => literal.push(other),
            }
        }
        let value = interpolate_dotenv(&literal, lookup)?;
        return Ok(value.replace(ESCAPED_DOLLAR, "$"));
    }
    let mut value = raw;
    if let Some(position) = [" #", "\t#"]
        .iter()
        .filter_map(|marker| value.find(marker))
        .min()
    {
        value = &value[..position];
    }
    let value = interpolate_dotenv(value.trim_end(), lookup)?;
    Ok(value.replace(ESCAPED_DOLLAR, "$"))
}

fn interpolate_dotenv(
    value: &str,
    lookup: &impl Fn(&str) -> Option<String>,
) -> anyhow::Result<String> {
    let mut output = String::new();
    let mut chars = value.chars().peekable();
    while let Some(character) = chars.next() {
        if character != '$' {
            output.push(character);
            continue;
        }
        match chars.peek().copied() {
            Some('$') => {
                chars.next();
                output.push('$');
            }
            Some('{') => {
                chars.next();
                let expression = read_braced_expression(&mut chars)
                    .ok_or_else(|| anyhow!("unterminated variable reference in .env value"))?;
                output.push_str(&evaluate_interpolation(&expression, lookup)?);
            }
            Some(next) if is_variable_start(next) => {
                let mut name = String::new();
                name.push(next);
                chars.next();
                while let Some(next) = chars.peek().copied() {
                    if is_variable_continue(next) {
                        name.push(next);
                        chars.next();
                    } else {
                        break;
                    }
                }
                output.push_str(&lookup(&name).unwrap_or_default());
            }
            _ => output.push('$'),
        }
    }
    Ok(output)
}

fn read_braced_expression(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    let mut expression = String::new();
    let mut depth = 1usize;
    for character in chars {
        match character {
            '{' => {
                depth += 1;
                expression.push(character);
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(expression);
                }
                expression.push(character);
            }
            _ => expression.push(character),
        }
    }
    None
}

fn is_variable_start(character: char) -> bool {
    character == '_' || character.is_ascii_alphabetic()
}

fn is_variable_continue(character: char) -> bool {
    character == '_' || character.is_ascii_alphanumeric()
}

fn evaluate_interpolation(
    expression: &str,
    lookup: &impl Fn(&str) -> Option<String>,
) -> anyhow::Result<String> {
    let mut name = String::new();
    let mut chars = expression.chars();
    if let Some(first) = chars.next()
        && is_variable_start(first)
    {
        name.push(first);
        loop {
            let mut peek = chars.clone();
            let Some(next) = peek.next() else { break };
            if is_variable_continue(next) {
                name.push(next);
                chars = peek;
            } else {
                break;
            }
        }
    }
    if name.is_empty() {
        anyhow::bail!("invalid variable reference in .env value");
    }
    let rest = &expression[name.len()..];
    let value = lookup(&name);
    if rest.is_empty() {
        return Ok(value.unwrap_or_default());
    }
    if let Some(argument) = rest.strip_prefix(":-") {
        return match value.filter(|value| !value.is_empty()) {
            Some(value) => Ok(value),
            None => interpolate_dotenv(argument, lookup),
        };
    }
    if let Some(argument) = rest.strip_prefix('-') {
        return match value {
            Some(value) => Ok(value),
            None => interpolate_dotenv(argument, lookup),
        };
    }
    if let Some(argument) = rest.strip_prefix(":+") {
        return match value.filter(|value| !value.is_empty()) {
            Some(_) => interpolate_dotenv(argument, lookup),
            None => Ok(String::new()),
        };
    }
    if let Some(argument) = rest.strip_prefix('+') {
        return match value {
            Some(_) => interpolate_dotenv(argument, lookup),
            None => Ok(String::new()),
        };
    }
    if rest.starts_with(":?") {
        return match value.filter(|value| !value.is_empty()) {
            Some(value) => Ok(value),
            None => anyhow::bail!("required variable `{name}` is unset or empty in .env"),
        };
    }
    if rest.starts_with('?') {
        return match value {
            Some(value) => Ok(value),
            None => anyhow::bail!("required variable `{name}` is unset in .env"),
        };
    }
    anyhow::bail!("invalid variable operator for variable `{name}` in .env value");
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

fn parse_runtime_id(key: &str, value: Option<&str>, default: u32) -> anyhow::Result<u32> {
    let Some(value) = value else {
        return Ok(default);
    };
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        bail!("invalid {key} `{value}`: expected a non-negative integer user/group ID");
    }
    let parsed = value
        .parse::<u32>()
        .with_context(|| format!("invalid {key} `{value}`: user/group ID is out of range"))?;
    if parsed == u32::MAX {
        bail!(
            "invalid {key} `{value}`: 4294967295 is reserved and cannot be assigned as a user/group ID"
        );
    }
    Ok(parsed)
}

#[cfg(unix)]
fn current_nonzero_identity() -> (u32, u32) {
    // SAFETY: geteuid/getegid are always successful and thread-safe.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    let uid = if uid == 0 { 1000 } else { uid };
    let gid = if gid == 0 { uid } else { gid };
    (uid, gid)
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
    #[cfg(unix)]
    let runtime_identity = {
        let (default_uid, default_gid) = current_nonzero_identity();
        let uid = parse_runtime_id(
            ENV_UNICRON_UID,
            non_empty(ENV_UNICRON_UID).as_deref(),
            default_uid,
        )?;
        let gid = parse_runtime_id(
            ENV_UNICRON_GID,
            non_empty(ENV_UNICRON_GID).as_deref(),
            default_gid,
        )?;
        Some((uid, gid))
    };
    #[cfg(not(unix))]
    let runtime_identity = None;
    let (maps, projects_host_path) = if projects_host.trim() == "projects" {
        warnings.push(format!(
            "{ENV_PROJECTS_HOST_PATH}=projects uses a named Docker volume; the host tool bridge gets no host path map, so host tools cannot access project files"
        ));
        (Vec::new(), None)
    } else {
        let host_path = expand_host_path(cwd, &projects_host, home)
            .with_context(|| format!("resolving {ENV_PROJECTS_HOST_PATH}"))?;
        (
            vec![format!("{}={}", projects_root, host_path.display())],
            Some(host_path),
        )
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
        projects_host: projects_host_path,
        runtime_identity,
    })
}

#[cfg(unix)]
fn effective_runtime_identity(
    process_env: &impl Fn(&str) -> Option<String>,
    dotenv: &BTreeMap<String, String>,
) -> anyhow::Result<(u32, u32)> {
    let non_empty = |key: &str| env_value(process_env, dotenv, key);
    let (default_uid, default_gid) = current_nonzero_identity();
    let uid = parse_runtime_id(
        ENV_UNICRON_UID,
        non_empty(ENV_UNICRON_UID).as_deref(),
        default_uid,
    )?;
    let gid = parse_runtime_id(
        ENV_UNICRON_GID,
        non_empty(ENV_UNICRON_GID).as_deref(),
        default_gid,
    )?;
    Ok((uid, gid))
}

fn resolve_up_plan_with<F>(
    cwd: &Path,
    process_env: &F,
    home: Option<&Path>,
    unix: bool,
) -> anyhow::Result<UpPlan>
where
    F: Fn(&str) -> Option<String>,
{
    let dotenv_path = cwd.join(".env");
    let contents = match std::fs::read_to_string(&dotenv_path) {
        Ok(contents) => Some(contents),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("reading {}", dotenv_path.display()));
        }
    };
    let dotenv = match contents.as_deref() {
        Some(contents) => load_dotenv_with(contents, process_env)
            .with_context(|| format!("parsing {}", dotenv_path.display()))?,
        None => BTreeMap::new(),
    };
    // `unicron up` exports the resolved runtime identity to Compose, so any
    // `.env` interpolation that reads `UNICRON_UID`/`UNICRON_GID` must resolve
    // with that same effective identity. Keep the initially resolved identity
    // authoritative for both re-parsing dotenv values and final plan
    // resolution so the wrapper's projects mount/bridge plan and the Compose
    // subprocess agree on interpolated paths.
    #[cfg(unix)]
    let runtime_identity = effective_runtime_identity(process_env, &dotenv)?;
    #[cfg(unix)]
    let dotenv = match contents.as_deref() {
        Some(contents) => {
            let (uid, gid) = runtime_identity;
            let effective_env = |key: &str| match key {
                ENV_UNICRON_UID => Some(uid.to_string()),
                ENV_UNICRON_GID => Some(gid.to_string()),
                _ => process_env(key),
            };
            load_dotenv_with(contents, &effective_env)
                .with_context(|| format!("parsing {}", dotenv_path.display()))?
        }
        None => dotenv,
    };
    #[cfg(unix)]
    let lookup = |key: &str| match key {
        ENV_UNICRON_UID => Some(runtime_identity.0.to_string()),
        ENV_UNICRON_GID => Some(runtime_identity.1.to_string()),
        _ => env_value(process_env, &dotenv, key),
    };
    #[cfg(not(unix))]
    let lookup = |key: &str| env_value(process_env, &dotenv, key);
    resolve_plan_with(cwd, &lookup, home, unix)
}

fn resolve_up_plan(cwd: &Path) -> anyhow::Result<UpPlan> {
    let process_env =
        |key: &str| std::env::var_os(key).map(|value| value.to_string_lossy().into_owned());
    let home = home_dir();
    resolve_up_plan_with(cwd, &process_env, home.as_deref(), cfg!(unix))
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

async fn probe_bridge(backend: &Arc<dyn HostToolBackend>) -> ProbeOutcome {
    match tokio::time::timeout(PROBE_ATTEMPT_TIMEOUT, backend.probe_detailed(PROBE_TOOL)).await {
        Ok(Ok(probe)) => ProbeOutcome::Reachable(probe),
        Ok(Err(error)) => match error.kind {
            HostBridgeProbeErrorKind::EndpointAbsent => ProbeOutcome::EndpointAbsent,
            HostBridgeProbeErrorKind::BridgeRejected | HostBridgeProbeErrorKind::Unknown => {
                ProbeOutcome::Failed(error.message)
            }
        },
        Err(_) => ProbeOutcome::Failed(format!(
            "probe timed out after {}s",
            PROBE_ATTEMPT_TIMEOUT.as_secs()
        )),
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

fn probe_failed_error(plan: &UpPlan, error: &str) -> anyhow::Error {
    anyhow!(
        "host tool bridge at {} rejected the probe or is unresponsive ({error}); refusing to replace a live or unresponsive endpoint — fix its token or transport, then run `unicron up` again",
        plan.endpoint.display()
    )
}

async fn ensure_host_bridge(plan: &UpPlan) -> anyhow::Result<BridgeStart> {
    let backend = backend_for(plan);
    match probe_bridge(&backend).await {
        ProbeOutcome::Reachable(probe) => {
            verify_bridge_path_maps(plan, &probe)?;
            return Ok(BridgeStart::Reused);
        }
        ProbeOutcome::EndpointAbsent => {}
        ProbeOutcome::Failed(error) => return Err(probe_failed_error(plan, &error)),
    }
    std::fs::create_dir_all(&plan.host_dir).with_context(|| {
        format!(
            "failed to create host tool bridge directory `{}`",
            plan.host_dir.display()
        )
    })?;
    // Serialize startup per endpoint across processes; re-probe under the
    // lock so a concurrent wrapper that just started a bridge is reused.
    let lock_path = plan.host_dir.join("bridge.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| {
            format!(
                "opening host tool bridge startup lock `{}`",
                lock_path.display()
            )
        })?;
    lock_file.lock().with_context(|| {
        format!(
            "acquiring host tool bridge startup lock `{}`",
            lock_path.display()
        )
    })?;
    let _lock = lock_file;
    match probe_bridge(&backend).await {
        ProbeOutcome::Reachable(probe) => {
            verify_bridge_path_maps(plan, &probe)?;
            return Ok(BridgeStart::Reused);
        }
        ProbeOutcome::EndpointAbsent => {}
        ProbeOutcome::Failed(error) => return Err(probe_failed_error(plan, &error)),
    }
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
    // The bridge never needs human-only credentials; keep them out of its
    // environment (and `/proc/<pid>/environ`) from the moment it starts.
    for variable in unicron_config::opencode::HUMAN_CREDENTIAL_ENV_VARS {
        command.env_remove(variable);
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
        match probe_bridge(&backend).await {
            ProbeOutcome::Reachable(probe) => {
                if let Err(error) = verify_bridge_path_maps(plan, &probe) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
                if child
                    .try_wait()
                    .context("checking host tool bridge process")?
                    .is_some()
                {
                    // Our child lost a bind race to an existing compatible
                    // endpoint; report the endpoint as reused, not as started.
                    return Ok(BridgeStart::Reused);
                }
                return Ok(BridgeStart::Started { pid });
            }
            ProbeOutcome::EndpointAbsent => {}
            ProbeOutcome::Failed(error) => {
                let _ = child.kill();
                let _ = child.wait();
                bail!(
                    "host tool bridge at {} answered with an incompatible endpoint ({error}); see {}",
                    plan.endpoint.display(),
                    log_path.display()
                );
            }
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
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirectoryIdentity {
    dev: u64,
    ino: u64,
}

#[cfg(unix)]
fn directory_identity(path: &Path, action: &str) -> anyhow::Result<DirectoryIdentity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("{action} host projects directory `{}`", path.display()))?;
    if !metadata.is_dir() {
        bail!(
            "host projects path `{}` changed from a directory while {action}",
            path.display()
        );
    }
    Ok(DirectoryIdentity {
        dev: metadata.dev(),
        ino: metadata.ino(),
    })
}

#[cfg(unix)]
fn path_has_identity(path: &Path, identity: DirectoryIdentity) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_dir() && metadata.dev() == identity.dev && metadata.ino() == identity.ino
    })
}

#[cfg(unix)]
fn set_directory_owner(
    path: &Path,
    identity: DirectoryIdentity,
    uid: u32,
    gid: u32,
) -> anyhow::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    let path_bytes = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        anyhow!(
            "host projects path contains a NUL byte: `{}`",
            path.display()
        )
    })?;
    // SAFETY: `path_bytes` is a valid NUL-terminated path; O_NOFOLLOW and
    // O_DIRECTORY open only the directory that was just created.
    let fd = unsafe {
        libc::open(
            path_bytes.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let error = std::io::Error::last_os_error();
        bail!(
            "failed to open newly created host projects directory `{}` before setting ownership ({error}); refusing to change or remove a directory this startup did not create",
            path.display()
        );
    }
    // SAFETY: `fd` was just returned by `open` and is exclusively owned here.
    let file = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: zeroed `stat` storage is valid for `fstat` to initialize.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `file` holds an open descriptor and `stat` is valid writable memory.
    if unsafe { libc::fstat(file.as_raw_fd(), &mut stat) } != 0 {
        let error = std::io::Error::last_os_error();
        bail!(
            "failed to inspect newly created host projects directory `{}` before setting ownership ({error})",
            path.display()
        );
    }
    if stat.st_dev as u64 != identity.dev || stat.st_ino as u64 != identity.ino {
        bail!(
            "newly created host projects directory `{}` was replaced before ownership could be set; refusing to change or remove a directory this startup did not create",
            path.display()
        );
    }
    if stat.st_uid == uid && stat.st_gid == gid {
        return Ok(());
    }
    // SAFETY: `file` is open on the verified directory; `fchown` changes only
    // that directory inode, not a concurrently replaced path.
    if unsafe { libc::fchown(file.as_raw_fd(), uid, gid) } != 0 {
        let error = std::io::Error::last_os_error();
        bail!(
            "failed to set ownership of newly created host projects directory `{}` to {uid}:{gid} ({error}); set UNICRON_UID/UNICRON_GID to the host account invoking `unicron up` or create the directory with matching ownership",
            path.display()
        );
    }
    Ok(())
}

fn ensure_projects_host_dir(plan: &UpPlan) -> anyhow::Result<()> {
    let Some(path) = plan.projects_host.as_deref() else {
        return Ok(());
    };
    match std::fs::metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                return Ok(());
            }
            bail!(
                "projects host path `{}` exists but is not a directory",
                path.display()
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| {
                format!("inspecting host projects directory `{}`", path.display())
            });
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create parent directory `{}` for host projects directory `{}`",
                parent.display(),
                path.display()
            )
        })?;
    }
    match std::fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            // Another process created the path after our initial check: treat
            // it as existing and never chown or remove it.
            let metadata = std::fs::metadata(path).with_context(|| {
                format!("inspecting host projects directory `{}`", path.display())
            })?;
            if metadata.is_dir() {
                return Ok(());
            }
            bail!(
                "projects host path `{}` exists but is not a directory",
                path.display()
            );
        }
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "failed to create host projects directory `{}`",
                    path.display()
                )
            });
        }
    }
    #[cfg(unix)]
    {
        let identity = directory_identity(path, "verifying newly created")?;
        if let Some((uid, gid)) = plan.runtime_identity
            && let Err(error) = set_directory_owner(path, identity, uid, gid)
        {
            // Roll back only the fresh empty directory this startup created so
            // a corrected retry sees it as missing and applies the intended
            // ownership. If another process replaced the path, leave it alone.
            if path_has_identity(path, identity) {
                let _ = std::fs::remove_dir(path);
            }
            return Err(error);
        }
    }
    Ok(())
}

pub(crate) async fn compose_up(args: Vec<String>) -> anyhow::Result<i32> {
    let cwd = std::env::current_dir().context("failed to determine current directory")?;
    let plan = resolve_up_plan(&cwd)?;
    for warning in &plan.warnings {
        eprintln!("unicron up: warning: {warning}");
    }
    ensure_projects_host_dir(&plan)?;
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
    let mut command = Command::new(&plan.docker_bin);
    command.arg("compose").arg("up").args(&args);
    // Ensure Compose runs the app as the same resolved host identity that owns
    // a newly created host projects directory when UID/GID configuration is
    // unset or empty; explicit configuration resolves to the same values.
    #[cfg(unix)]
    if let Some((uid, gid)) = plan.runtime_identity {
        command.env(ENV_UNICRON_UID, uid.to_string());
        command.env(ENV_UNICRON_GID, gid.to_string());
    }
    let status = command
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
        )
        .expect("dotenv parse");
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

    #[test]
    fn dotenv_interpolates_like_compose_but_keeps_single_quotes_literal() {
        let process = |key: &str| match key {
            "COMPOSE_SECRET" => Some("from-process".to_string()),
            _ => None,
        };
        let values = load_dotenv_with(
            "BRIDGE_SECRET=file-secret\n\
             UNICRON_HOST_TOOLS_TOKEN=${BRIDGE_SECRET}\n\
             DOUBLE=\"prefix-${BRIDGE_SECRET}-${MISSING:-fallback}\"\n\
             SINGLE='${BRIDGE_SECRET}'\n\
             SINGLE_ESCAPED='abc\\'def'\n\
             SIMPLE=$BRIDGE_SECRET\n\
             ESCAPED=\"\\${BRIDGE_SECRET}\"\n\
             PRECEDENCE=${COMPOSE_SECRET}\n\
             DEFAULT_EMPTY=${EMPTY_VAR:-dflt}\n\
             EMPTY_IN_DOTENV=\n\
             DEFAULT_EMPTY_FROM_DOTENV=${EMPTY_IN_DOTENV:-dflt}\n\
             ALT=${BRIDGE_SECRET:+alternate}\n",
            &process,
        )
        .expect("interpolated dotenv");
        assert_eq!(values["UNICRON_HOST_TOOLS_TOKEN"], "file-secret");
        assert_eq!(values["DOUBLE"], "prefix-file-secret-fallback");
        assert_eq!(values["SINGLE"], "${BRIDGE_SECRET}");
        assert_eq!(values["SINGLE_ESCAPED"], "abc'def");
        assert_eq!(values["SIMPLE"], "file-secret");
        assert_eq!(values["ESCAPED"], "${BRIDGE_SECRET}");
        assert_eq!(values["PRECEDENCE"], "from-process");
        assert_eq!(values["DEFAULT_EMPTY"], "dflt");
        assert_eq!(values["DEFAULT_EMPTY_FROM_DOTENV"], "dflt");
        assert_eq!(values["ALT"], "alternate");
    }

    #[test]
    fn dotenv_required_interpolation_failure_is_reported() {
        let error = load_dotenv_with("TOKEN=${MISSING:?set MISSING}\n", &|_| None)
            .expect_err("required missing interpolation must fail");
        let text = format!("{error:#}");
        assert!(text.contains("TOKEN"), "{text}");
        assert!(text.contains("MISSING"), "{text}");
        assert!(!text.contains("set MISSING"), "{text}");
    }

    #[test]
    fn dotenv_errors_do_not_echo_secret_values_or_expressions() {
        for line in [
            "UNICRON_HOST_TOOLS_TOKEN=private-secret${MISSING\n",
            "UNICRON_HOST_TOOLS_TOKEN=${MISSING:?private-secret}\n",
            "UNICRON_HOST_TOOLS_TOKEN=${BAD!private-secret}\n",
        ] {
            let error = load_dotenv_with(line, &|_| None)
                .expect_err("malformed dotenv interpolation must fail");
            let text = format!("{error:#}");
            assert!(text.contains("UNICRON_HOST_TOOLS_TOKEN"), "{text}");
            assert!(
                !text.contains("private-secret"),
                "error must redact the dotenv value: {text}"
            );
        }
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
            vec!["/projects=/home/operator/projects".to_string()]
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

    #[cfg(unix)]
    #[test]
    fn dotenv_paths_interpolate_with_the_effective_identity_passed_to_compose() {
        let dir = tempfile::tempdir().expect("tempdir");
        let expected_path = dir.path().join("projects-1001");
        std::fs::write(
            dir.path().join(".env"),
            format!(
                "UNICRON_PROJECTS_HOST_PATH={}/projects-${{UNICRON_UID:-1000}}\n\
                 UNICRON_UID=1001\n\
                 UNICRON_GID=1001\n",
                dir.path().display()
            ),
        )
        .expect("write .env");

        let plan = resolve_up_plan_with(dir.path(), &|_| None, Some(dir.path()), true)
            .expect("plan resolved under effective identity");
        assert_eq!(plan.runtime_identity, Some((1001, 1001)));
        assert_eq!(plan.projects_host, Some(expected_path.clone()));
        assert_eq!(
            plan.maps,
            vec![format!("/projects={}", expected_path.display())]
        );

        // Cross-ID interpolation keeps the initially resolved identity
        // authoritative even when a later `.env` line would resolve an ID
        // differently under the exported process environment.
        let cross = tempfile::tempdir().expect("tempdir");
        let cross_path = cross.path().join("projects-1000");
        std::fs::write(
            cross.path().join(".env"),
            format!(
                "UNICRON_GID=${{UNICRON_UID:-1000}}\n\
                 UNICRON_UID=1001\n\
                 UNICRON_PROJECTS_HOST_PATH={}/projects-${{UNICRON_GID}}\n",
                cross.path().display()
            ),
        )
        .expect("write cross-id .env");
        let plan = resolve_up_plan_with(cross.path(), &|_| None, Some(cross.path()), true)
            .expect("cross-id plan resolved under effective identity");
        assert_eq!(plan.runtime_identity, Some((1001, 1000)));
        assert_eq!(plan.projects_host, Some(cross_path.clone()));
        assert_eq!(
            plan.maps,
            vec![format!("/projects={}", cross_path.display())]
        );
    }

    #[cfg(unix)]
    #[test]
    fn host_projects_dir_and_runtime_identity_resolve_from_env_or_current_account() {
        let home = Path::new("/home/operator");
        let env = lookup(&[
            ("UNICRON_PROJECTS_HOST_PATH", "/srv/projects"),
            (ENV_UNICRON_UID, "23456"),
            (ENV_UNICRON_GID, "34567"),
        ]);
        let plan = resolve_plan_with(Path::new("/repo"), &env, Some(home), true)
            .expect("configured host projects dir");
        assert_eq!(plan.projects_host, Some(PathBuf::from("/srv/projects")));
        assert_eq!(plan.runtime_identity, Some((23456, 34567)));

        let env = lookup(&[("UNICRON_PROJECTS_HOST_PATH", "/srv/projects")]);
        let plan = resolve_plan_with(Path::new("/repo"), &env, Some(home), true)
            .expect("default identity from current account");
        assert_eq!(plan.runtime_identity, Some(current_nonzero_identity()));

        let env = lookup(&[
            ("UNICRON_HOST_TOOLS_TCP", "host.docker.internal:7890"),
            ("UNICRON_HOST_TOOLS_TOKEN", "abc"),
            ("UNICRON_PROJECTS_HOST_PATH", "projects"),
        ]);
        let plan =
            resolve_plan_with(Path::new("/repo"), &env, Some(home), true).expect("named volume");
        assert_eq!(plan.projects_host, None);
        assert_eq!(plan.runtime_identity, Some(current_nonzero_identity()));

        let env = lookup(&[
            ("UNICRON_PROJECTS_HOST_PATH", "/srv/projects"),
            (ENV_UNICRON_UID, "not-a-number"),
        ]);
        let error = resolve_plan_with(Path::new("/repo"), &env, Some(home), true)
            .expect_err("invalid runtime UID must refuse");
        assert!(error.to_string().contains(ENV_UNICRON_UID), "{error}");

        for key in [ENV_UNICRON_UID, ENV_UNICRON_GID] {
            let env = lookup(&[
                ("UNICRON_PROJECTS_HOST_PATH", "/srv/projects"),
                (key, "4294967295"),
            ]);
            let error = resolve_plan_with(Path::new("/repo"), &env, Some(home), true)
                .expect_err("reserved maximum ID must refuse");
            assert!(error.to_string().contains(key), "{key}: {error}");
            assert!(error.to_string().contains("reserved"), "{key}: {error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn ensure_projects_host_dir_creates_missing_and_preserves_existing() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let is_root = unsafe { libc::geteuid() } == 0;
        let target_owner = if is_root {
            (23456, 34567)
        } else {
            current_nonzero_identity()
        };
        let missing = dir.path().join("nested").join("projects");
        let plan = UpPlan {
            projects_host: Some(missing.clone()),
            runtime_identity: Some(target_owner),
            ..tcp_plan_with_map("/projects=/tmp/projects")
        };
        ensure_projects_host_dir(&plan).expect("create missing host projects directory");
        let metadata = std::fs::metadata(&missing).expect("metadata");
        assert!(metadata.is_dir());
        assert_eq!((metadata.uid(), metadata.gid()), target_owner);

        // An existing directory and its contents keep their original ownership.
        let existing = dir.path().join("existing-projects");
        std::fs::create_dir_all(&existing).expect("existing dir");
        std::fs::write(existing.join("keep.txt"), "keep").expect("sentinel");
        let before = std::fs::metadata(&existing).expect("existing metadata");
        let before_owner = (before.uid(), before.gid());
        let existing_plan = UpPlan {
            projects_host: Some(existing.clone()),
            runtime_identity: Some(target_owner),
            ..tcp_plan_with_map("/projects=/tmp/projects")
        };
        ensure_projects_host_dir(&existing_plan).expect("existing directory untouched");
        let after = std::fs::metadata(&existing).expect("existing metadata");
        assert_eq!((after.uid(), after.gid()), before_owner);
        assert_eq!(
            std::fs::read_to_string(existing.join("keep.txt")).expect("sentinel"),
            "keep"
        );

        // A non-directory path is refused rather than treated as a directory.
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, "x").expect("file");
        let file_plan = UpPlan {
            projects_host: Some(file),
            runtime_identity: Some(target_owner),
            ..tcp_plan_with_map("/projects=/tmp/projects")
        };
        let error =
            ensure_projects_host_dir(&file_plan).expect_err("non-directory must be refused");
        assert!(error.to_string().contains("not a directory"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn ownership_change_refuses_a_replaced_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("projects");
        std::fs::create_dir(&path).expect("original directory");
        let original_identity = directory_identity(&path, "testing").expect("identity");

        // Keep the replacement alive before removing the original so the two
        // directories cannot share an inode.
        let replacement = dir.path().join("replacement");
        std::fs::create_dir(&replacement).expect("replacement directory");
        std::fs::remove_dir(&path).expect("remove original");
        std::fs::rename(&replacement, &path).expect("move replacement into place");

        let (uid, gid) = current_nonzero_identity();
        let error = set_directory_owner(&path, original_identity, uid, gid)
            .expect_err("replaced directory must not be chowned");
        assert!(error.to_string().contains("replaced"), "{error}");
    }

    #[test]
    fn dotenv_values_feed_plan_and_docker_bin_override() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let bridge = dir.path().join("bridge");
        std::fs::write(
            dir.path().join(".env"),
            format!(
                "BRIDGE_SECRET=compose-secret\nUNICRON_PROJECTS_HOST_PATH=self\nUNICRON_HOST_TOOLS_HOST_DIR={}\nUNICRON_DOCKER_BIN=/opt/docker\nUNICRON_HOST_TOOLS_TCP=host.docker.internal:7890\nUNICRON_HOST_TOOLS_TOKEN=${{BRIDGE_SECRET}}\n",
                bridge.display()
            ),
        )
        .expect("write .env");
        let env_dir = dir.path();
        // Read the file through the same parser resolve_up_plan uses with an
        // injected cwd and home, keeping process-environment leakage out of
        // the assertion.
        let contents = std::fs::read_to_string(env_dir.join(".env")).expect(".env");
        let dotenv = load_dotenv_with(&contents, &|_| None).expect("dotenv parse");
        let lookup = |key: &str| dotenv.get(key).cloned();
        let plan = resolve_plan_with(env_dir, &lookup, Some(&home), true).expect("plan");
        assert_eq!(
            plan.maps,
            vec![format!("/projects={}", env_dir.join("self").display())]
        );
        assert_eq!(plan.host_dir, bridge);
        assert_eq!(plan.docker_bin, "/opt/docker");
        assert_eq!(plan.token.as_deref(), Some("compose-secret"));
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
    fn status_code_preserves_exit_codes_and_signals() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status_code(ExitStatus::from_raw(7 << 8)), 7);
        assert_eq!(status_code(ExitStatus::from_raw(15)), 143);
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
            load_dotenv("UNICRON_HOST_TOOLS_TOKEN=from-file\nUNICRON_DOCKER_BIN=/from/file\n")
                .expect("dotenv parse");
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
            projects_host: None,
            runtime_identity: None,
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
