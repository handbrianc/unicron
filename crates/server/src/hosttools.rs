//! Host tool bridge: probe, run, and approval-gated installation of host tools
//! on Linux, macOS, and Windows machines hosting Unicron.
//!
//! The bridge speaks newline-delimited JSON wrapped in an authenticated
//! envelope (one request per connection) over an authenticated TCP listener on
//! all platforms, or over a private Unix socket on Unix hosts:
//! [`run_host_bridge_tcp`] serves TCP, [`run_host_bridge`] serves the Unix
//! socket, [`TcpHostToolBackend`] and [`UnixHostToolBackend`] are their
//! clients, and [`DirectHostToolBackend`] runs the same operator logic
//! in-process for deployments where the server already runs on the host.
//! [`run_host_exec`] is the agent-facing CLI used by the PATH shims.
//!
//! Request payloads may carry a sudo password for an installation and the
//! bridge envelope carries the shared token. Passwords and tokens are never
//! logged, stored, or echoed: [`HostRequest`]'s manual `Debug` redacts
//! passwords, the envelope's `Debug` redacts the token, the bridge only passes
//! sudo passwords to `sudo -S` over stdin, and captured install output is
//! defensively scrubbed of the secret.

#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;

use unicron_core::HostToolInstallRequest;

/// Environment variable naming the host tool bridge socket.
pub const ENV_HOST_TOOLS_SOCKET: &str = "UNICRON_HOST_TOOLS_SOCKET";

/// Environment variable naming the host tool bridge TCP address.
pub const ENV_HOST_TOOLS_TCP: &str = "UNICRON_HOST_TOOLS_TCP";

/// Environment variable carrying the shared host tool bridge token.
pub const ENV_HOST_TOOLS_TOKEN: &str = "UNICRON_HOST_TOOLS_TOKEN";

/// Maximum characters retained from captured installation output.
const OUTPUT_LIMIT_CHARS: usize = 8000;

/// Timeout for TCP connections to the host tool bridge.
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Timeout for the non-interactive `sudo -n true` passwordless probe.
#[cfg(unix)]
const SUDO_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Package managers checked, in preference order, on the host PATH.
#[cfg(target_os = "macos")]
const PACKAGE_MANAGERS: [&str; 2] = ["brew", "port"];
#[cfg(windows)]
const PACKAGE_MANAGERS: [&str; 3] = ["scoop", "winget", "choco"];
#[cfg(all(unix, not(target_os = "macos")))]
const PACKAGE_MANAGERS: [&str; 5] = ["apt-get", "dnf", "yum", "apk", "pacman"];
#[cfg(all(not(unix), not(windows)))]
const PACKAGE_MANAGERS: [&str; 10] = [
    "brew", "port", "apt-get", "dnf", "yum", "apk", "pacman", "winget", "choco", "scoop",
];

/// One request sent to the host bridge.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HostRequest {
    Probe {
        tool: String,
    },
    Run {
        tool: String,
        args: Vec<String>,
        cwd: String,
    },
    Install {
        tool: String,
        password: Option<String>,
    },
}

impl std::fmt::Debug for HostRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostRequest::Probe { tool } => f.debug_struct("Probe").field("tool", tool).finish(),
            HostRequest::Run { tool, args, cwd } => f
                .debug_struct("Run")
                .field("tool", tool)
                .field("args", args)
                .field("cwd", cwd)
                .finish(),
            HostRequest::Install { tool, password } => {
                let redacted = password.as_ref().map(|_| "[redacted]");
                f.debug_struct("Install")
                    .field("tool", tool)
                    .field("password", &redacted)
                    .finish()
            }
        }
    }
}

/// Wire envelope wrapping an optional shared token around one request.
#[derive(Clone, Serialize, Deserialize)]
struct HostEnvelope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    request: HostRequest,
}

impl std::fmt::Debug for HostEnvelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted = self.token.as_ref().map(|_| "[redacted]");
        f.debug_struct("HostEnvelope")
            .field("token", &redacted)
            .field("request", &self.request)
            .finish()
    }
}

/// Response returned by the host bridge for one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostResponse {
    Probe(HostProbe),
    Run(HostRunResult),
    Install(HostInstallResult),
    Error { message: String },
}

/// Result of probing a tool on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostProbe {
    pub tool: String,
    pub available: bool,
    pub path: Option<String>,
    pub plan: Option<HostToolInstallRequest>,
    /// Container-to-host path maps configured on the bridge, in
    /// `CONTAINER=HOST` form. `None` when a bridge predates this field, so
    /// clients can tell "not reported" from "no maps configured".
    #[serde(default)]
    pub path_maps: Option<Vec<String>>,
}

/// Result of running a tool on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostRunResult {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub missing: bool,
    pub plan: Option<HostToolInstallRequest>,
}

/// Result of attempting an approval-gated host installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInstallResult {
    pub tool: String,
    pub success: bool,
    pub output: String,
    pub message: String,
    pub available: bool,
    pub plan: Option<HostToolInstallRequest>,
    pub credentials_required: bool,
}

/// Why an endpoint probe failed, so lifecycle callers such as `unicron up`
/// can distinguish a missing/stale endpoint from a live bridge refusing
/// authentication or returning a protocol error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostBridgeProbeErrorKind {
    /// Connection was refused or the socket path was missing: no live
    /// listener was found and starting a bridge is safe.
    EndpointAbsent,
    /// A live endpoint answered with an authentication or protocol error;
    /// replacing it blindly could break existing clients.
    BridgeRejected,
    /// The probe timed out or failed without confirming absence.
    Unknown,
}

/// Detailed probe failure carrying whether the endpoint is safe to replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostBridgeProbeError {
    pub kind: HostBridgeProbeErrorKind,
    pub message: String,
}

impl std::fmt::Display for HostBridgeProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HostBridgeProbeError {}

/// Backend the server uses for host tool probe/run/install operations.
pub trait HostToolBackend: Send + Sync {
    fn probe<'a>(&'a self, tool: &'a str) -> BoxFuture<'a, Result<HostProbe, String>>;

    /// Probe with a classified failure so lifecycle code only replaces an
    /// endpoint confirmed absent, never a live bridge rejecting requests.
    fn probe_detailed<'a>(
        &'a self,
        tool: &'a str,
    ) -> BoxFuture<'a, Result<HostProbe, HostBridgeProbeError>> {
        Box::pin(async move {
            self.probe(tool)
                .await
                .map_err(|message| HostBridgeProbeError {
                    kind: HostBridgeProbeErrorKind::Unknown,
                    message,
                })
        })
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        args: Vec<String>,
        cwd: std::path::PathBuf,
    ) -> BoxFuture<'a, Result<HostRunResult, String>>;

    fn install<'a>(
        &'a self,
        tool: &'a str,
        password: Option<&'a str>,
    ) -> BoxFuture<'a, Result<HostInstallResult, String>>;
}

/// Host tool backend that talks to [`run_host_bridge`] over a Unix socket.
#[cfg(unix)]
pub struct UnixHostToolBackend {
    socket: PathBuf,
    token: Option<String>,
}

#[cfg(unix)]
impl UnixHostToolBackend {
    pub fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            token: None,
        }
    }

    pub fn with_token(mut self, token: Option<String>) -> Self {
        self.token = token;
        self
    }

    async fn request_detailed(
        &self,
        request: &HostRequest,
    ) -> Result<HostResponse, HostBridgeProbeError> {
        let socket_display = self.socket.display();
        let stream = UnixStream::connect(&self.socket).await.map_err(|error| {
            let kind = match error.kind() {
                std::io::ErrorKind::NotFound => HostBridgeProbeErrorKind::EndpointAbsent,
                std::io::ErrorKind::ConnectionRefused => {
                    // ECONNREFUSED also happens for a non-socket file at the
                    // path; only a real (stale) Unix socket may be replaced,
                    // since bridge startup unlinks the endpoint path.
                    match std::fs::symlink_metadata(&self.socket) {
                        Ok(metadata) if metadata.file_type().is_socket() => {
                            HostBridgeProbeErrorKind::EndpointAbsent
                        }
                        _ => HostBridgeProbeErrorKind::Unknown,
                    }
                }
                _ => HostBridgeProbeErrorKind::Unknown,
            };
            HostBridgeProbeError {
                kind,
                message: format!(
                    "failed to connect to host tool bridge socket `{socket_display}`: {error}"
                ),
            }
        })?;
        exchange_with_bridge(stream, self.token.clone(), request)
            .await
            .map_err(|error| HostBridgeProbeError {
                kind: HostBridgeProbeErrorKind::BridgeRejected,
                message: format!("host tool bridge socket `{socket_display}` failed: {error}"),
            })
    }
}

#[cfg(unix)]
impl HostToolBackend for UnixHostToolBackend {
    fn probe<'a>(&'a self, tool: &'a str) -> BoxFuture<'a, Result<HostProbe, String>> {
        Box::pin(async move {
            self.probe_detailed(tool)
                .await
                .map_err(|error| error.message)
        })
    }

    fn probe_detailed<'a>(
        &'a self,
        tool: &'a str,
    ) -> BoxFuture<'a, Result<HostProbe, HostBridgeProbeError>> {
        Box::pin(async move {
            let request = HostRequest::Probe {
                tool: tool.to_string(),
            };
            let response = self.request_detailed(&request).await?;
            expect_probe_response(Ok(response)).map_err(|message| HostBridgeProbeError {
                kind: HostBridgeProbeErrorKind::BridgeRejected,
                message,
            })
        })
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        args: Vec<String>,
        cwd: PathBuf,
    ) -> BoxFuture<'a, Result<HostRunResult, String>> {
        Box::pin(async move {
            let request = HostRequest::Run {
                tool: tool.to_string(),
                args,
                cwd: cwd.to_string_lossy().into_owned(),
            };
            let response = self
                .request_detailed(&request)
                .await
                .map_err(|error| error.message);
            expect_run_response(response)
        })
    }

    fn install<'a>(
        &'a self,
        tool: &'a str,
        password: Option<&'a str>,
    ) -> BoxFuture<'a, Result<HostInstallResult, String>> {
        Box::pin(async move {
            let request = HostRequest::Install {
                tool: tool.to_string(),
                password: password.map(str::to_string),
            };
            let response = self
                .request_detailed(&request)
                .await
                .map_err(|error| error.message);
            expect_install_response(response)
        })
    }
}

/// Host tool backend that talks to [`run_host_bridge_tcp`] over TCP.
pub struct TcpHostToolBackend {
    address: String,
    token: Option<String>,
}

impl TcpHostToolBackend {
    pub fn new(address: String, token: Option<String>) -> Self {
        Self { address, token }
    }

    async fn request_detailed(
        &self,
        request: &HostRequest,
    ) -> Result<HostResponse, HostBridgeProbeError> {
        let address = &self.address;
        let stream =
            match tokio::time::timeout(TCP_CONNECT_TIMEOUT, TcpStream::connect(address)).await {
                Ok(Ok(stream)) => stream,
                Ok(Err(error)) => {
                    let kind = match error.kind() {
                        std::io::ErrorKind::ConnectionRefused => {
                            HostBridgeProbeErrorKind::EndpointAbsent
                        }
                        _ => HostBridgeProbeErrorKind::Unknown,
                    };
                    return Err(HostBridgeProbeError {
                        kind,
                        message: format!(
                            "failed to connect to host tool TCP bridge at `{address}`: {error}"
                        ),
                    });
                }
                Err(_) => {
                    return Err(HostBridgeProbeError {
                        kind: HostBridgeProbeErrorKind::Unknown,
                        message: format!(
                            "timed out after {}s connecting to host tool TCP bridge at `{address}`",
                            TCP_CONNECT_TIMEOUT.as_secs()
                        ),
                    });
                }
            };
        exchange_with_bridge(stream, self.token.clone(), request)
            .await
            .map_err(|error| HostBridgeProbeError {
                kind: HostBridgeProbeErrorKind::BridgeRejected,
                message: format!("host tool TCP bridge at `{address}` failed: {error}"),
            })
    }
}

impl HostToolBackend for TcpHostToolBackend {
    fn probe<'a>(&'a self, tool: &'a str) -> BoxFuture<'a, Result<HostProbe, String>> {
        Box::pin(async move {
            self.probe_detailed(tool)
                .await
                .map_err(|error| error.message)
        })
    }

    fn probe_detailed<'a>(
        &'a self,
        tool: &'a str,
    ) -> BoxFuture<'a, Result<HostProbe, HostBridgeProbeError>> {
        Box::pin(async move {
            let request = HostRequest::Probe {
                tool: tool.to_string(),
            };
            let response = self.request_detailed(&request).await?;
            expect_probe_response(Ok(response)).map_err(|message| HostBridgeProbeError {
                kind: HostBridgeProbeErrorKind::BridgeRejected,
                message,
            })
        })
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        args: Vec<String>,
        cwd: PathBuf,
    ) -> BoxFuture<'a, Result<HostRunResult, String>> {
        Box::pin(async move {
            let request = HostRequest::Run {
                tool: tool.to_string(),
                args,
                cwd: cwd.to_string_lossy().into_owned(),
            };
            let response = self
                .request_detailed(&request)
                .await
                .map_err(|error| error.message);
            expect_run_response(response)
        })
    }

    fn install<'a>(
        &'a self,
        tool: &'a str,
        password: Option<&'a str>,
    ) -> BoxFuture<'a, Result<HostInstallResult, String>> {
        Box::pin(async move {
            let request = HostRequest::Install {
                tool: tool.to_string(),
                password: password.map(str::to_string),
            };
            let response = self
                .request_detailed(&request)
                .await
                .map_err(|error| error.message);
            expect_install_response(response)
        })
    }
}

async fn exchange_with_bridge<S>(
    mut stream: S,
    token: Option<String>,
    request: &HostRequest,
) -> Result<HostResponse, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let envelope = HostEnvelope {
        token,
        request: request.clone(),
    };
    let mut payload = serde_json::to_string(&envelope)
        .map_err(|error| format!("failed to encode host tool request: {error}"))?;
    payload.push('\n');
    stream
        .write_all(payload.as_bytes())
        .await
        .map_err(|error| format!("failed to write host tool request: {error}"))?;
    stream
        .shutdown()
        .await
        .map_err(|error| format!("failed to finish host tool request: {error}"))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let bytes = reader
        .read_line(&mut line)
        .await
        .map_err(|error| format!("failed to read host tool response: {error}"))?;
    if bytes == 0 || line.trim().is_empty() {
        return Err("host tool bridge closed without a response".to_string());
    }
    serde_json::from_str(line.trim())
        .map_err(|error| format!("invalid host tool response: {error}"))
}

fn expect_probe_response(response: Result<HostResponse, String>) -> Result<HostProbe, String> {
    match response? {
        HostResponse::Probe(probe) => Ok(probe),
        HostResponse::Error { message } => Err(message),
        other => Err(format!(
            "unexpected host tool bridge response to probe: {other:?}"
        )),
    }
}

fn expect_run_response(response: Result<HostResponse, String>) -> Result<HostRunResult, String> {
    match response? {
        HostResponse::Run(result) => Ok(result),
        HostResponse::Error { message } => Err(message),
        other => Err(format!(
            "unexpected host tool bridge response to run: {other:?}"
        )),
    }
}

fn expect_install_response(
    response: Result<HostResponse, String>,
) -> Result<HostInstallResult, String> {
    match response? {
        HostResponse::Install(result) => Ok(result),
        HostResponse::Error { message } => Err(message),
        other => Err(format!(
            "unexpected host tool bridge response to install: {other:?}"
        )),
    }
}

/// Select the host tool backend configured through the process environment.
///
/// TCP (`UNICRON_HOST_TOOLS_TCP`) takes priority over the Unix socket
/// (`UNICRON_HOST_TOOLS_SOCKET` on Unix builds). `UNICRON_HOST_TOOLS_TOKEN`,
/// when non-empty, authenticates the selected backend.
pub fn backend_from_env() -> Option<Arc<dyn HostToolBackend>> {
    let tcp = std::env::var(ENV_HOST_TOOLS_TCP).ok();
    let socket = std::env::var(ENV_HOST_TOOLS_SOCKET).ok();
    let token = std::env::var(ENV_HOST_TOOLS_TOKEN).ok();
    backend_from_values(tcp.as_deref(), socket.as_deref(), token.as_deref())
}

/// Human-readable endpoint selected by [`backend_from_env`], or `None` when
/// no external bridge is configured. Used by startup diagnostics so timeout
/// and authentication failures still name the configured endpoint.
pub fn configured_bridge_endpoint_from_env() -> Option<String> {
    let tcp = std::env::var(ENV_HOST_TOOLS_TCP).ok();
    let socket = std::env::var(ENV_HOST_TOOLS_SOCKET).ok();
    match backend_config_from_values(tcp.as_deref(), socket.as_deref(), None) {
        BackendConfig::Tcp { address, .. } => Some(format!("tcp://{address}")),
        #[cfg(unix)]
        BackendConfig::Unix { socket, .. } => Some(format!("unix socket `{}`", socket.display())),
        BackendConfig::None => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum BackendConfig {
    Tcp {
        address: String,
        token: Option<String>,
    },
    #[cfg(unix)]
    Unix {
        socket: PathBuf,
        token: Option<String>,
    },
    None,
}

fn backend_config_from_values(
    tcp: Option<&str>,
    socket: Option<&str>,
    token: Option<&str>,
) -> BackendConfig {
    let token = token.filter(|value| !value.is_empty()).map(str::to_string);
    if let Some(address) = tcp.map(str::trim).filter(|value| !value.is_empty()) {
        return BackendConfig::Tcp {
            address: address.to_string(),
            token: token.clone(),
        };
    }
    #[cfg(unix)]
    if let Some(socket_path) = socket.map(str::trim).filter(|value| !value.is_empty()) {
        return BackendConfig::Unix {
            socket: PathBuf::from(socket_path),
            token,
        };
    }
    #[cfg(not(unix))]
    let _ = (socket, token);
    BackendConfig::None
}

fn backend_from_values(
    tcp: Option<&str>,
    socket: Option<&str>,
    token: Option<&str>,
) -> Option<Arc<dyn HostToolBackend>> {
    match backend_config_from_values(tcp, socket, token) {
        BackendConfig::Tcp { address, token } => {
            Some(Arc::new(TcpHostToolBackend::new(address, token)))
        }
        #[cfg(unix)]
        BackendConfig::Unix { socket, token } => {
            Some(Arc::new(UnixHostToolBackend::new(socket).with_token(token)))
        }
        BackendConfig::None => None,
    }
}

/// In-process host tool backend for deployments running directly on the host.
pub struct DirectHostToolBackend {
    operator: LocalHostOperator,
}

impl DirectHostToolBackend {
    pub fn new() -> Self {
        Self {
            operator: LocalHostOperator::new(),
        }
    }
}

impl Default for DirectHostToolBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl HostToolBackend for DirectHostToolBackend {
    fn probe<'a>(&'a self, tool: &'a str) -> BoxFuture<'a, Result<HostProbe, String>> {
        let operator = &self.operator;
        Box::pin(async move { operator.probe(tool).await })
    }

    fn run<'a>(
        &'a self,
        tool: &'a str,
        args: Vec<String>,
        cwd: PathBuf,
    ) -> BoxFuture<'a, Result<HostRunResult, String>> {
        let operator = &self.operator;
        Box::pin(async move { operator.run(tool, args, cwd).await })
    }

    fn install<'a>(
        &'a self,
        tool: &'a str,
        password: Option<&'a str>,
    ) -> BoxFuture<'a, Result<HostInstallResult, String>> {
        let operator = &self.operator;
        Box::pin(async move { operator.install(tool, password).await })
    }
}

/// The local operator shared by [`DirectHostToolBackend`] and the bridge.
#[derive(Debug, Clone, Default)]
struct LocalHostOperator {
    extra_path: Vec<String>,
    maps: Vec<(String, String)>,
    /// Test-only override for the resolved host PATH entries.
    path_override: Option<Vec<String>>,
}

impl LocalHostOperator {
    fn new() -> Self {
        Self::default()
    }

    fn with_maps(mut self, maps: Vec<(String, String)>) -> Self {
        self.maps = maps;
        self
    }

    fn path_maps_wire(&self) -> Option<Vec<String>> {
        Some(
            self.maps
                .iter()
                .map(|(container, host)| format!("{container}={host}"))
                .collect(),
        )
    }

    fn with_extra_path(mut self, extra_path: Vec<String>) -> Self {
        self.extra_path = extra_path;
        self
    }

    #[cfg(all(test, unix))]
    fn with_path_override(mut self, entries: Vec<String>) -> Self {
        self.path_override = Some(entries);
        self
    }

    fn host_path_entries(&self) -> Vec<PathBuf> {
        if let Some(entries) = &self.path_override {
            return entries.iter().map(PathBuf::from).collect();
        }
        let mut entries: Vec<PathBuf> = self
            .extra_path
            .iter()
            .filter(|entry| !entry.is_empty())
            .map(PathBuf::from)
            .collect();
        let env_entries: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|value| {
                std::env::split_paths(&value)
                    .filter(|entry| !entry.as_os_str().is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let mut defaults: Vec<PathBuf> = Vec::new();

        #[cfg(target_os = "macos")]
        {
            for directory in [
                "/opt/homebrew/bin",
                "/opt/homebrew/sbin",
                "/usr/local/bin",
                "/opt/local/bin",
                "/opt/local/sbin",
            ] {
                defaults.push(PathBuf::from(directory));
            }
        }

        #[cfg(windows)]
        {
            if let Some(home) = home_dir() {
                defaults.push(home.join("scoop").join("shims"));
            }
            if let Some(local_app_data) =
                std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty())
            {
                defaults.push(
                    PathBuf::from(local_app_data)
                        .join("Microsoft")
                        .join("WindowsApps"),
                );
            }
            if let Some(program_data) =
                std::env::var_os("ProgramData").filter(|value| !value.is_empty())
            {
                defaults.push(PathBuf::from(program_data).join("chocolatey").join("bin"));
            }
        }

        #[cfg(not(windows))]
        if let Some(home) = home_dir() {
            defaults.push(home.join(".local/bin"));
        }

        for directory in defaults {
            if !env_entries.iter().any(|entry| entry == &directory)
                && !entries.iter().any(|entry| entry == &directory)
            {
                entries.push(directory);
            }
        }
        entries.extend(env_entries);
        entries
    }

    #[cfg(windows)]
    fn resolve_executable(&self, name: &str) -> Option<PathBuf> {
        let pathext = std::env::var("PATHEXT").ok();
        let candidates = executable_candidate_names(name, pathext.as_deref());
        for directory in self.host_path_entries() {
            for candidate in &candidates {
                let path = directory.join(candidate);
                if is_executable_file(&path) {
                    return Some(path);
                }
            }
        }
        None
    }

    #[cfg(not(windows))]
    fn resolve_executable(&self, name: &str) -> Option<PathBuf> {
        for directory in self.host_path_entries() {
            let candidate = directory.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
        None
    }

    fn detect_package_manager(&self) -> Option<(&'static str, PathBuf)> {
        for manager in PACKAGE_MANAGERS {
            if let Some(path) = self.resolve_executable(manager) {
                return Some((manager, path));
            }
        }
        None
    }

    fn translate_cwd(&self, cwd: &Path) -> Result<PathBuf, String> {
        let cwd_text = cwd.to_string_lossy();
        let posix_absolute = cfg!(windows) && cwd_text.starts_with('/');
        if !cwd.is_absolute() && !posix_absolute {
            return Err(format!(
                "working directory `{}` must be an absolute path",
                cwd.display()
            ));
        }
        if self.maps.is_empty() {
            return Ok(cwd.to_path_buf());
        }
        let mut best: Option<(usize, &str, &str)> = None;
        for (container, host) in &self.maps {
            if let Some(rest) = match_mapped_prefix(&cwd_text, container) {
                let length = container.trim_end_matches('/').len();
                if best.is_none_or(|(best_length, _, _)| length > best_length) {
                    best = Some((length, host, rest));
                }
            }
        }
        let Some((_, host_prefix, rest)) = best else {
            return Err(format!(
                "working directory `{}` does not match any configured host path map",
                cwd.display()
            ));
        };
        if rest.is_empty() {
            Ok(PathBuf::from(host_prefix))
        } else {
            Ok(PathBuf::from(host_prefix).join(host_rest_path(rest)))
        }
    }

    async fn probe(&self, tool: &str) -> Result<HostProbe, String> {
        validate_tool_name(tool)?;
        let path_maps = self.path_maps_wire();
        if let Some(path) = self.resolve_executable(tool) {
            return Ok(HostProbe {
                tool: tool.to_string(),
                available: true,
                path: Some(path.to_string_lossy().into_owned()),
                plan: None,
                path_maps,
            });
        }
        let plan = self.compute_plan(tool).await?;
        Ok(HostProbe {
            tool: tool.to_string(),
            available: false,
            path: None,
            plan: Some(plan),
            path_maps,
        })
    }

    async fn run(
        &self,
        tool: &str,
        args: Vec<String>,
        cwd: PathBuf,
    ) -> Result<HostRunResult, String> {
        validate_tool_name(tool)?;
        let host_cwd = self.translate_cwd(&cwd)?;
        let Some(executable) = self.resolve_executable(tool) else {
            let plan = self.compute_plan(tool).await?;
            return Ok(HostRunResult {
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                missing: true,
                plan: Some(plan),
            });
        };
        let path_entries = self.host_path_entries();
        let path_value = std::env::join_paths(path_entries.iter())
            .map_err(|error| format!("failed to build host PATH for `{tool}`: {error}"))?;
        let mut command = host_command(&executable);
        command
            .args(&args)
            .current_dir(&host_cwd)
            .stdin(std::process::Stdio::null())
            .env("PATH", path_value);
        let output = command.output().await.map_err(|error| {
            format!(
                "failed to execute host tool `{tool}` at `{}`: {error}",
                executable.display()
            )
        })?;
        Ok(HostRunResult {
            exit_code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            missing: false,
            plan: None,
        })
    }

    async fn compute_plan(&self, tool: &str) -> Result<HostToolInstallRequest, String> {
        let Some((manager_name, _manager_path)) = self.detect_package_manager() else {
            let packages = curated_packages("none", tool);
            for package in &packages {
                validate_package_name(package)?;
            }
            let elevation = manager_elevation(self, "none").await;
            let supported = PACKAGE_MANAGERS.join(", ");
            return Ok(HostToolInstallRequest {
                tool: tool.to_string(),
                package_manager: "none".to_string(),
                packages,
                install_command: String::new(),
                requires_approval: true,
                sudo_required: elevation.sudo_required,
                reason: Some(format!(
                    "no supported package manager ({supported}) was found on the host PATH; \
                     install the tool manually or install a supported manager"
                )),
            });
        };

        let packages = curated_packages(manager_name, tool);
        for package in &packages {
            validate_package_name(package)?;
        }
        let argv = manager_argv(manager_name, &packages);
        let elevation = manager_elevation(self, manager_name).await;
        let install_command = display_install_command(elevation.sudo_required, manager_name, &argv);
        Ok(HostToolInstallRequest {
            tool: tool.to_string(),
            package_manager: manager_name.to_string(),
            packages,
            install_command,
            requires_approval: elevation.requires_approval,
            sudo_required: elevation.sudo_required,
            reason: elevation.reason,
        })
    }

    async fn install(
        &self,
        tool: &str,
        password: Option<&str>,
    ) -> Result<HostInstallResult, String> {
        validate_tool_name(tool)?;
        let probe = self.probe(tool).await?;
        if probe.available {
            return Ok(HostInstallResult {
                tool: tool.to_string(),
                success: true,
                output: String::new(),
                message: format!("host tool `{tool}` is already installed"),
                available: true,
                plan: None,
                credentials_required: false,
            });
        }
        let plan = probe
            .plan
            .ok_or_else(|| format!("no host install plan is available for `{tool}`"))?;
        let Some((manager_name, manager_path)) = self.detect_package_manager() else {
            return Err(format!(
                "cannot install host tool `{tool}`: no supported package manager was found on \
                 the host PATH"
            ));
        };
        if plan.package_manager != manager_name {
            return Err(format!(
                "host package manager changed while planning installation of `{tool}`"
            ));
        }
        let packages = plan.packages.clone();
        for package in &packages {
            validate_package_name(package)?;
        }
        let argv = manager_argv(manager_name, &packages);
        let elevation = manager_elevation(self, manager_name).await;
        let secret = password.filter(|value| !value.is_empty());
        let command_display = display_install_command(elevation.sudo_required, manager_name, &argv);

        #[cfg(unix)]
        let (status, stdout, stderr) = if elevation.sudo_required {
            let Some(sudo_path) = self.resolve_executable("sudo") else {
                let message = format!(
                    "sudo was not found on the host PATH; cannot install host tool `{tool}`; \
                     install `{}` manually on the host",
                    packages.join(" ")
                );
                return Ok(HostInstallResult {
                    tool: tool.to_string(),
                    success: false,
                    output: String::new(),
                    message,
                    available: false,
                    plan: Some(plan),
                    credentials_required: false,
                });
            };
            if let Some(secret) = secret {
                let mut sudo_args = vec![
                    "-S".to_string(),
                    "-p".to_string(),
                    String::new(),
                    "--".to_string(),
                    manager_path.to_string_lossy().into_owned(),
                ];
                sudo_args.extend(argv.iter().cloned());
                let mut password_bytes = Vec::with_capacity(secret.len() + 1);
                password_bytes.extend_from_slice(secret.as_bytes());
                password_bytes.push(b'\n');
                run_capture(&sudo_path, &sudo_args, Some(password_bytes), manager_name).await?
            } else if sudo_passwordless(&sudo_path).await {
                let mut sudo_args = vec![
                    "-n".to_string(),
                    "--".to_string(),
                    manager_path.to_string_lossy().into_owned(),
                ];
                sudo_args.extend(argv.iter().cloned());
                run_capture(&sudo_path, &sudo_args, None, manager_name).await?
            } else {
                return Ok(HostInstallResult {
                    tool: tool.to_string(),
                    success: false,
                    output: String::new(),
                    message: format!("sudo credentials are required to install host tool `{tool}`"),
                    available: false,
                    plan: Some(plan),
                    credentials_required: true,
                });
            }
        } else {
            run_capture(&manager_path, &argv, None, manager_name).await?
        };

        #[cfg(not(unix))]
        let (status, stdout, stderr) =
            run_capture(&manager_path, &argv, None, manager_name).await?;

        let reprobe = self.probe(tool).await?;
        let available = reprobe.available;
        let success = status.success() && available;
        let output = bound_captured(&stdout, &stderr, secret);
        let mut message = if success {
            format!("installed host tool `{tool}` using `{command_display}`")
        } else if status.success() {
            format!(
                "package installation for `{tool}` succeeded via `{command_display}`, but \
                 `{tool}` is still not available on the host PATH"
            )
        } else {
            let status_text = match status.code() {
                Some(code) => format!("exit code {code}"),
                None => "terminated by signal".to_string(),
            };
            format!(
                "failed to install host tool `{tool}` using `{command_display}` ({status_text})"
            )
        };
        if let Some(secret) = secret {
            message = redact_secret(&message, secret);
        }
        let result_plan = if success {
            None
        } else {
            reprobe.plan.or(Some(plan))
        };
        Ok(HostInstallResult {
            tool: tool.to_string(),
            success,
            output,
            message,
            available,
            plan: result_plan,
            credentials_required: false,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ManagerElevation {
    sudo_required: bool,
    requires_approval: bool,
    reason: Option<String>,
}

#[cfg(unix)]
async fn manager_elevation(operator: &LocalHostOperator, manager: &str) -> ManagerElevation {
    if manager == "brew" {
        if host_uid() == 0 {
            ManagerElevation {
                sudo_required: false,
                requires_approval: true,
                reason: Some(
                    "Homebrew must not run as root; run the host bridge as a regular user"
                        .to_string(),
                ),
            }
        } else {
            ManagerElevation {
                sudo_required: false,
                requires_approval: false,
                reason: None,
            }
        }
    } else if host_uid() == 0 {
        ManagerElevation {
            sudo_required: false,
            requires_approval: false,
            reason: None,
        }
    } else {
        match operator.resolve_executable("sudo") {
            Some(sudo) if sudo_passwordless(&sudo).await => ManagerElevation {
                sudo_required: true,
                requires_approval: false,
                reason: None,
            },
            Some(_) => ManagerElevation {
                sudo_required: true,
                requires_approval: true,
                reason: None,
            },
            None => ManagerElevation {
                sudo_required: true,
                requires_approval: true,
                reason: Some(
                    "sudo was not found on the host PATH; install the package manually or run \
                     the host bridge as root"
                        .to_string(),
                ),
            },
        }
    }
}

#[cfg(not(unix))]
async fn manager_elevation(_operator: &LocalHostOperator, manager: &str) -> ManagerElevation {
    let (requires_approval, reason) = match manager {
        "scoop" => (false, None),
        "winget" => (
            true,
            Some(
                "Windows installs via winget may require elevation; approve installation to run \
                 it on the host"
                    .to_string(),
            ),
        ),
        "choco" => (
            true,
            Some(
                "Chocolatey installs usually require administrator elevation; approve \
                 installation to run it on the host"
                    .to_string(),
            ),
        ),
        other => (
            true,
            Some(format!(
                "installing via `{other}` may require elevation; approve installation to run it \
                 on the host"
            )),
        ),
    };
    ManagerElevation {
        sudo_required: false,
        requires_approval,
        reason,
    }
}

/// Run the host tool bridge on `socket`, serving requests until the accept
/// loop fails. A configured `token` authenticates every request.
///
/// `maps` translates container project-path prefixes to host prefixes, and
/// `extra_path` is an optional platform-separated list of additional PATH
/// entries prepended (in order) to the host PATH.
#[cfg(unix)]
pub async fn run_host_bridge(
    socket: PathBuf,
    maps: Vec<(String, String)>,
    extra_path: Option<String>,
    token: Option<String>,
) -> Result<(), String> {
    if let Some(parent) = socket.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "failed to create host tool bridge socket directory `{}`: {error}",
                parent.display()
            )
        })?;
    }
    match std::fs::remove_file(&socket) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "failed to remove stale host tool socket `{}`: {error}",
                socket.display()
            ));
        }
    }
    let listener = UnixListener::bind(&socket).map_err(|error| {
        format!(
            "failed to bind host tool bridge socket `{}`: {error}",
            socket.display()
        )
    })?;
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(&socket, permissions).map_err(|error| {
            format!(
                "failed to set permissions on host tool bridge socket `{}`: {error}",
                socket.display()
            )
        })?;
    }

    let operator = bridge_operator(maps, extra_path);
    loop {
        let (stream, _address) = listener.accept().await.map_err(|error| {
            format!(
                "host tool bridge accept failed on socket `{}`: {error}",
                socket.display()
            )
        })?;
        let operator = Arc::clone(&operator);
        let token = token.clone();
        tokio::spawn(async move {
            if let Err(error) = handle_bridge_connection(stream, &operator, token.as_deref()).await
            {
                // Connection errors contain only transport/protocol details;
                // request payloads (which may carry a password) and tokens
                // are never logged.
                eprintln!("unicron host bridge: connection error: {error}");
            }
        });
    }
}

/// Run the host tool bridge on an authenticated TCP listener.
///
/// Refuses to start without a non-empty `token`, binds `address`, and serves
/// the same newline-delimited JSON protocol as [`run_host_bridge`].
pub async fn run_host_bridge_tcp(
    address: String,
    token: String,
    maps: Vec<(String, String)>,
    extra_path: Option<String>,
) -> Result<(), String> {
    if token.trim().is_empty() {
        return Err(format!(
            "host tool TCP bridge requires a non-empty {ENV_HOST_TOOLS_TOKEN} token"
        ));
    }
    let listener = TcpListener::bind(&address)
        .await
        .map_err(|error| format!("failed to bind host tool TCP bridge at `{address}`: {error}"))?;
    let operator = bridge_operator(maps, extra_path);
    serve_tcp_listener(listener, operator, Some(token)).await
}

/// Serve the bridge protocol on an already-bound TCP listener.
async fn serve_tcp_listener(
    listener: TcpListener,
    operator: Arc<LocalHostOperator>,
    token: Option<String>,
) -> Result<(), String> {
    let local_address = listener
        .local_addr()
        .map(|address| address.to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());
    loop {
        let (stream, peer) = listener.accept().await.map_err(|error| {
            format!("host tool TCP bridge accept failed at `{local_address}`: {error}")
        })?;
        let operator = Arc::clone(&operator);
        let token = token.clone();
        tokio::spawn(async move {
            if let Err(error) = handle_bridge_connection(stream, &operator, token.as_deref()).await
            {
                // Connection errors contain only transport/protocol details;
                // request payloads and tokens are never logged.
                eprintln!("unicron host bridge: connection error from {peer}: {error}");
            }
        });
    }
}

fn bridge_operator(
    maps: Vec<(String, String)>,
    extra_path: Option<String>,
) -> Arc<LocalHostOperator> {
    let extra_entries = extra_path
        .map(|value| {
            std::env::split_paths(&value)
                .filter(|entry| !entry.as_os_str().is_empty())
                .map(|entry| entry.to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    Arc::new(
        LocalHostOperator::new()
            .with_maps(maps)
            .with_extra_path(extra_entries),
    )
}

async fn handle_bridge_connection<S>(
    mut stream: S,
    operator: &LocalHostOperator,
    token: Option<&str>,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let mut line = String::new();
    {
        let mut reader = BufReader::new(&mut stream);
        let bytes = reader
            .read_line(&mut line)
            .await
            .map_err(|error| format!("failed to read host tool request: {error}"))?;
        if bytes == 0 {
            return Ok(());
        }
    }
    let response = match serde_json::from_str::<HostEnvelope>(line.trim()) {
        Ok(envelope) => {
            if token_matches(token, envelope.token.as_deref()) {
                dispatch_host_request(operator, envelope.request).await
            } else {
                HostResponse::Error {
                    message: "host tool bridge request unauthorized: missing or invalid token"
                        .to_string(),
                }
            }
        }
        Err(error) => HostResponse::Error {
            message: format!("invalid host tool request: {error}"),
        },
    };
    let mut encoded = serde_json::to_string(&response)
        .map_err(|error| format!("failed to encode host tool response: {error}"))?;
    encoded.push('\n');
    stream
        .write_all(encoded.as_bytes())
        .await
        .map_err(|error| format!("failed to write host tool response: {error}"))?;
    stream
        .flush()
        .await
        .map_err(|error| format!("failed to flush host tool response: {error}"))?;
    Ok(())
}

fn token_matches(configured: Option<&str>, provided: Option<&str>) -> bool {
    match configured {
        None => true,
        Some(expected) => provided
            .is_some_and(|provided| constant_time_eq(expected.as_bytes(), provided.as_bytes())),
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left_byte, right_byte) in left.iter().zip(right.iter()) {
        diff |= left_byte ^ right_byte;
    }
    diff == 0
}

async fn dispatch_host_request(operator: &LocalHostOperator, request: HostRequest) -> HostResponse {
    match request {
        HostRequest::Probe { tool } => match operator.probe(&tool).await {
            Ok(probe) => HostResponse::Probe(probe),
            Err(message) => HostResponse::Error { message },
        },
        HostRequest::Run { tool, args, cwd } => {
            match operator.run(&tool, args, PathBuf::from(cwd)).await {
                Ok(result) => HostResponse::Run(result),
                Err(message) => HostResponse::Error { message },
            }
        }
        HostRequest::Install { tool, password } => {
            match operator.install(&tool, password.as_deref()).await {
                Ok(result) => HostResponse::Install(result),
                Err(message) => HostResponse::Error { message },
            }
        }
    }
}

/// Execute a host tool through the configured bridge transport, returning the
/// process exit code (or 125/127 on bridge/missing-tool failures).
pub async fn run_host_exec(tool: String, args: Vec<String>) -> i32 {
    let Some(backend) = backend_from_env() else {
        let mut message = format!(
            "unicron host-exec: no host tool bridge configured; set {ENV_HOST_TOOLS_TCP} (with \
             {ENV_HOST_TOOLS_TOKEN})"
        );
        #[cfg(unix)]
        message.push_str(&format!(" or {ENV_HOST_TOOLS_SOCKET}"));
        message.push_str("; start `unicron host-bridge` on the host");
        eprintln!("{message}");
        return 125;
    };
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => {
            eprintln!("unicron host-exec: failed to determine current directory: {error}");
            return 125;
        }
    };
    match backend.run(&tool, args, cwd).await {
        Ok(result) => {
            if result.missing {
                eprintln!("unicron host-exec: `{tool}` was not found on the host running Unicron.");
                eprintln!("UNICRON_HOST_TOOL_MISSING: {tool}");
                if let Some(plan) = &result.plan {
                    if !plan.install_command.is_empty() {
                        eprintln!("host install command: {}", plan.install_command);
                    }
                    if !plan.packages.is_empty() {
                        eprintln!("host packages: {}", plan.packages.join(" "));
                    }
                    if let Some(reason) = &plan.reason {
                        eprintln!("host install note: {reason}");
                    }
                }
                eprintln!(
                    "report `unicron-verdict: host-tool-missing: {tool}` so Unicron can request \
                     host installation approval"
                );
                return 127;
            }
            print!("{}", result.stdout);
            eprint!("{}", result.stderr);
            {
                use std::io::Write as _;
                let _ = std::io::stdout().flush();
                let _ = std::io::stderr().flush();
            }
            result.exit_code.unwrap_or(1)
        }
        Err(error) => {
            eprintln!("unicron host-exec: {error}");
            125
        }
    }
}

/// Validate a host tool identifier: an ASCII alphanumeric start followed by
/// alphanumerics and `._+-`; no path separators or whitespace.
fn is_valid_tool_name(tool: &str) -> bool {
    identifier_is_valid(tool)
}

fn validate_tool_name(tool: &str) -> Result<(), String> {
    if is_valid_tool_name(tool) {
        Ok(())
    } else {
        Err(format!(
            "invalid host tool name `{tool}`: expected [A-Za-z0-9][A-Za-z0-9._+-]* without path \
             separators or whitespace"
        ))
    }
}

/// Validate a package identifier: `[A-Za-z0-9][A-Za-z0-9.+_-]*`.
fn validate_package_name(package: &str) -> Result<(), String> {
    if identifier_is_valid(package) {
        Ok(())
    } else {
        Err(format!(
            "invalid host package name `{package}`: expected [A-Za-z0-9][A-Za-z0-9.+_-]*"
        ))
    }
}

fn identifier_is_valid(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '+' | '-')
    })
}

/// Curated tool-to-package mapping for the detected package manager, with the
/// validated tool name as fallback.
fn curated_packages(manager: &str, tool: &str) -> Vec<String> {
    let package = match manager {
        "apt-get" => match tool {
            "tar" => "tar",
            "zip" => "zip",
            "unzip" => "unzip",
            "gzip" => "gzip",
            "jar" | "javac" => "default-jdk-headless",
            "java" => "default-jre-headless",
            "mvn" => "maven",
            _ => tool,
        },
        "dnf" | "yum" => match tool {
            "jar" | "javac" => "java-21-openjdk-devel",
            "java" => "java-21-openjdk-headless",
            "mvn" => "maven",
            _ => tool,
        },
        "apk" => match tool {
            "jar" | "javac" => "openjdk21-jdk",
            "java" => "openjdk21-jre-headless",
            "mvn" => "maven",
            _ => tool,
        },
        "pacman" => match tool {
            "jar" | "javac" => "jdk-openjdk",
            "java" => "jre-openjdk-headless",
            "mvn" => "maven",
            _ => tool,
        },
        "brew" => match tool {
            "tar" => "gnu-tar",
            "zip" => "zip",
            "unzip" => "unzip",
            "gzip" => "gzip",
            "jar" | "javac" | "java" => "openjdk",
            "mvn" => "maven",
            _ => tool,
        },
        "port" => match tool {
            "tar" => "gnutar",
            "zip" => "zip",
            "unzip" => "unzip",
            "gzip" => "gzip",
            "jar" | "javac" | "java" => "openjdk21",
            "mvn" => "maven",
            _ => tool,
        },
        "winget" => match tool {
            "tar" => "GnuWin32.Tar",
            "zip" => "GnuWin32.Zip",
            "unzip" => "GnuWin32.Unzip",
            "gzip" => "GnuWin32.Gzip",
            "jar" | "javac" | "java" => "Microsoft.OpenJDK.21",
            "mvn" => "Apache.Maven",
            _ => tool,
        },
        "choco" | "scoop" => match tool {
            "tar" => "tar",
            "zip" => "zip",
            "unzip" => "unzip",
            "gzip" => "gzip",
            "jar" | "javac" | "java" => "openjdk",
            "mvn" => "maven",
            _ => tool,
        },
        _ => tool,
    };
    vec![package.to_string()]
}

/// Build the package manager argv (without the manager executable itself).
fn manager_argv(manager: &str, packages: &[String]) -> Vec<String> {
    let leading: Vec<&str> = match manager {
        "apt-get" => vec!["install", "-y", "--no-install-recommends"],
        "dnf" | "yum" => vec!["install", "-y"],
        "apk" => vec!["add", "--no-cache"],
        "pacman" => vec!["-S", "--noconfirm"],
        "brew" => vec!["install"],
        "port" => vec!["-N", "install"],
        "scoop" => vec!["install"],
        "choco" => vec!["install", "-y"],
        "winget" => vec!["install", "--id"],
        _ => Vec::new(),
    };
    let mut argv: Vec<String> = leading.into_iter().map(str::to_string).collect();
    if manager == "winget" {
        if let Some(first) = packages.first() {
            argv.push(first.clone());
            argv.extend(
                [
                    "--exact",
                    "--accept-package-agreements",
                    "--accept-source-agreements",
                    "--disable-interactivity",
                ]
                .into_iter()
                .map(str::to_string),
            );
        }
    } else {
        argv.extend(packages.iter().cloned());
    }
    argv
}

fn display_install_command(sudo_required: bool, manager: &str, argv: &[String]) -> String {
    let command = if argv.is_empty() {
        manager.to_string()
    } else {
        format!("{manager} {}", argv.join(" "))
    };
    if sudo_required {
        format!("sudo {command}")
    } else {
        command
    }
}

/// Match `path` against a container prefix on a path boundary, returning the
/// remaining suffix (empty when the path equals the prefix).
fn match_mapped_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return path.strip_prefix('/');
    }
    if path == prefix {
        return Some("");
    }
    path.strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('/'))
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

fn host_rest_path(rest: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let mut path = PathBuf::new();
        for component in rest.split('/').filter(|component| !component.is_empty()) {
            path.push(component);
        }
        path
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(rest)
    }
}

/// Split `PATHEXT` into normalized executable suffixes, skipping duplicates
/// case-insensitively. Defaults to the standard Windows suffixes when unset.
#[cfg(any(windows, test))]
fn executable_suffixes(pathext: Option<&str>) -> Vec<String> {
    const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";
    let raw = pathext.unwrap_or(DEFAULT_PATHEXT);
    let mut suffixes: Vec<String> = Vec::new();
    for part in raw.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let suffix = if part.starts_with('.') {
            part.to_string()
        } else {
            format!(".{part}")
        };
        if !suffixes
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&suffix))
        {
            suffixes.push(suffix);
        }
    }
    suffixes
}

/// Candidate executable file names in Windows lookup order: the exact name
/// first when it already has a known executable suffix, then the name with
/// each `PATHEXT` suffix appended.
#[cfg(any(windows, test))]
fn executable_candidate_names(name: &str, pathext: Option<&str>) -> Vec<String> {
    let suffixes = executable_suffixes(pathext);
    let mut candidates: Vec<String> = Vec::new();
    let has_known_extension = suffixes.iter().any(|suffix| {
        name.len() > suffix.len()
            && name
                .get(name.len() - suffix.len()..)
                .is_some_and(|extension| extension.eq_ignore_ascii_case(suffix))
    });
    if has_known_extension {
        candidates.push(name.to_string());
    }
    for suffix in suffixes {
        let candidate = format!("{name}{suffix}");
        if !candidates
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&candidate))
        {
            candidates.push(candidate);
        }
    }
    candidates
}

/// Build a command for a host executable or package manager. On Windows,
/// `.cmd` and `.bat` scripts are launched through `cmd.exe /C`.
fn host_command(program: &Path) -> Command {
    #[cfg(windows)]
    {
        let extension = program
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat") {
            let mut command = Command::new("cmd.exe");
            command.arg("/C").arg(program);
            return command;
        }
    }
    Command::new(program)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Effective uid of the host process: `/proc/self/status`'s `Uid:` line,
/// falling back to `id -u`. A non-zero conservative fallback keeps approval
/// gates engaged if neither source is readable.
#[cfg(unix)]
fn host_uid() -> u32 {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:")
                && let Some(field) = rest.split_whitespace().next()
                && let Ok(uid) = field.parse::<u32>()
            {
                return uid;
            }
        }
    }
    if let Ok(output) = std::process::Command::new("id").arg("-u").output()
        && let Ok(text) = String::from_utf8(output.stdout)
        && let Ok(uid) = text.trim().parse::<u32>()
    {
        return uid;
    }
    u32::MAX
}

#[cfg(unix)]
async fn sudo_passwordless(sudo: &Path) -> bool {
    let mut command = Command::new(sudo);
    command
        .args(["-n", "true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    matches!(
        tokio::time::timeout(SUDO_PROBE_TIMEOUT, command.status()).await,
        Ok(Ok(status)) if status.success()
    )
}

/// Execute a command capturing stdout/stderr, optionally piping `stdin_bytes`
/// (the sudo password) and closing stdin afterwards.
async fn run_capture(
    program: &Path,
    args: &[String],
    stdin_bytes: Option<Vec<u8>>,
    manager: &str,
) -> Result<(ExitStatus, Vec<u8>, Vec<u8>), String> {
    let mut command = host_command(program);
    command
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env("NO_COLOR", "1");
    if manager == "apt-get" {
        command.env("DEBIAN_FRONTEND", "noninteractive");
    }
    if manager == "brew" {
        command
            .env("HOMEBREW_NO_AUTO_UPDATE", "1")
            .env("HOMEBREW_NO_INSTALL_CLEANUP", "1")
            .env("NONINTERACTIVE", "1");
    }
    let output = if let Some(mut bytes) = stdin_bytes {
        command.stdin(std::process::Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("failed to launch `{}`: {error}", program.display()))?;
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt as _;
            let _ = stdin.write_all(&bytes).await;
            let _ = stdin.shutdown().await;
            drop(stdin);
        }
        bytes.fill(0);
        child
            .wait_with_output()
            .await
            .map_err(|error| format!("failed waiting for `{}`: {error}", program.display()))?
    } else {
        command.stdin(std::process::Stdio::null());
        command
            .output()
            .await
            .map_err(|error| format!("failed to launch `{}`: {error}", program.display()))?
    };
    Ok((output.status, output.stdout, output.stderr))
}

fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    text.replace(secret, "[redacted]")
}

fn combine_output(stdout: &[u8], stderr: &[u8]) -> String {
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout.into_owned(),
        (true, false) => stderr.into_owned(),
        (false, false) => {
            let mut combined = stdout.into_owned();
            if !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&stderr);
            combined
        }
    }
}

fn bound_output(text: String) -> String {
    if text.chars().count() <= OUTPUT_LIMIT_CHARS {
        return text;
    }
    let truncated: String = text.chars().take(OUTPUT_LIMIT_CHARS).collect();
    format!("{truncated}\n...[output truncated at {OUTPUT_LIMIT_CHARS} chars]")
}

fn bound_captured(stdout: &[u8], stderr: &[u8], secret: Option<&str>) -> String {
    let combined = combine_output(stdout, stderr);
    let redacted = match secret {
        Some(secret) if !secret.is_empty() => redact_secret(&combined, secret),
        _ => combined,
    };
    bound_output(redacted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_are_validated() {
        for valid in [
            "tar",
            "zip",
            "python3.11",
            "g++",
            "gcc-13",
            "my_tool",
            "a.b+c-d",
            "x",
        ] {
            assert!(is_valid_tool_name(valid), "expected `{valid}` valid");
        }
        for invalid in [
            "", " zip", "foo bar", "/bin/sh", "bin/sh", "bin\\sh", "../zip", "-zip", ".zip",
            "zip\n", "zi p",
        ] {
            assert!(!is_valid_tool_name(invalid), "expected `{invalid}` invalid");
        }
    }

    #[test]
    fn apt_package_mapping_matches_curated_table() {
        assert_eq!(curated_packages("apt-get", "tar"), vec!["tar"]);
        assert_eq!(curated_packages("apt-get", "zip"), vec!["zip"]);
        assert_eq!(curated_packages("apt-get", "unzip"), vec!["unzip"]);
        assert_eq!(curated_packages("apt-get", "gzip"), vec!["gzip"]);
        assert_eq!(
            curated_packages("apt-get", "jar"),
            vec!["default-jdk-headless"]
        );
        assert_eq!(
            curated_packages("apt-get", "javac"),
            vec!["default-jdk-headless"]
        );
        assert_eq!(
            curated_packages("apt-get", "java"),
            vec!["default-jre-headless"]
        );
        assert_eq!(curated_packages("apt-get", "mvn"), vec!["maven"]);
        assert_eq!(curated_packages("apt-get", "ripgrep"), vec!["ripgrep"]);
        assert_eq!(
            curated_packages("dnf", "jar"),
            vec!["java-21-openjdk-devel"]
        );
        assert_eq!(
            curated_packages("apk", "java"),
            vec!["openjdk21-jre-headless"]
        );
        assert_eq!(curated_packages("pacman", "javac"), vec!["jdk-openjdk"]);
    }

    #[test]
    fn curated_mappings_cover_macos_and_windows_managers() {
        assert_eq!(curated_packages("brew", "tar"), vec!["gnu-tar"]);
        assert_eq!(curated_packages("brew", "zip"), vec!["zip"]);
        assert_eq!(curated_packages("brew", "unzip"), vec!["unzip"]);
        assert_eq!(curated_packages("brew", "gzip"), vec!["gzip"]);
        assert_eq!(curated_packages("brew", "java"), vec!["openjdk"]);
        assert_eq!(curated_packages("brew", "mvn"), vec!["maven"]);
        assert_eq!(curated_packages("brew", "ripgrep"), vec!["ripgrep"]);

        assert_eq!(curated_packages("port", "tar"), vec!["gnutar"]);
        assert_eq!(curated_packages("port", "javac"), vec!["openjdk21"]);
        assert_eq!(curated_packages("port", "mvn"), vec!["maven"]);

        assert_eq!(curated_packages("winget", "tar"), vec!["GnuWin32.Tar"]);
        assert_eq!(curated_packages("winget", "zip"), vec!["GnuWin32.Zip"]);
        assert_eq!(curated_packages("winget", "unzip"), vec!["GnuWin32.Unzip"]);
        assert_eq!(curated_packages("winget", "gzip"), vec!["GnuWin32.Gzip"]);
        assert_eq!(
            curated_packages("winget", "jar"),
            vec!["Microsoft.OpenJDK.21"]
        );
        assert_eq!(curated_packages("winget", "mvn"), vec!["Apache.Maven"]);
        assert_eq!(curated_packages("winget", "rg"), vec!["rg"]);

        assert_eq!(curated_packages("choco", "java"), vec!["openjdk"]);
        assert_eq!(curated_packages("scoop", "mvn"), vec!["maven"]);
        assert_eq!(curated_packages("scoop", "zip"), vec!["zip"]);
    }

    #[test]
    fn manager_argv_matches_package_managers() {
        let packages = vec!["zip".to_string()];
        assert_eq!(
            manager_argv("apt-get", &packages),
            vec!["install", "-y", "--no-install-recommends", "zip"]
        );
        assert_eq!(manager_argv("dnf", &packages), vec!["install", "-y", "zip"]);
        assert_eq!(manager_argv("yum", &packages), vec!["install", "-y", "zip"]);
        assert_eq!(
            manager_argv("apk", &packages),
            vec!["add", "--no-cache", "zip"]
        );
        assert_eq!(
            manager_argv("pacman", &packages),
            vec!["-S", "--noconfirm", "zip"]
        );
        assert_eq!(manager_argv("brew", &packages), vec!["install", "zip"]);
        assert_eq!(
            manager_argv("port", &packages),
            vec!["-N", "install", "zip"]
        );
        assert_eq!(manager_argv("scoop", &packages), vec!["install", "zip"]);
        assert_eq!(
            manager_argv("choco", &packages),
            vec!["install", "-y", "zip"]
        );
        let winget = manager_argv("winget", &packages);
        assert_eq!(
            winget,
            vec![
                "install",
                "--id",
                "zip",
                "--exact",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--disable-interactivity",
            ]
        );
        let many = vec!["Apache.Maven".to_string(), "Extra.Package".to_string()];
        let winget_many = manager_argv("winget", &many);
        assert!(winget_many.contains(&"Apache.Maven".to_string()));
        assert!(!winget_many.contains(&"Extra.Package".to_string()));
    }

    #[test]
    fn display_install_command_prefixes_sudo_only_when_required() {
        let packages = vec!["Apache.Maven".to_string()];
        let argv = manager_argv("winget", &packages);
        let command = display_install_command(false, "winget", &argv);
        assert!(!command.starts_with("sudo "), "{command}");
        assert!(
            command.starts_with("winget install --id Apache.Maven"),
            "{command}"
        );

        let brew_argv = manager_argv("brew", &packages);
        let brew_command = display_install_command(false, "brew", &brew_argv);
        assert!(!brew_command.starts_with("sudo "), "{brew_command}");

        let sudo_command = display_install_command(
            true,
            "port",
            &["-N".to_string(), "install".to_string(), "zip".to_string()],
        );
        assert_eq!(sudo_command, "sudo port -N install zip");
    }

    #[test]
    fn token_matching_is_constant_time_and_enforced() {
        assert!(constant_time_eq(b"shared", b"shared"));
        assert!(!constant_time_eq(b"shared", b"secreT"));
        assert!(!constant_time_eq(b"shared", b"share"));
        assert!(token_matches(None, None));
        assert!(token_matches(None, Some("anything")));
        assert!(token_matches(Some("shared"), Some("shared")));
        assert!(!token_matches(Some("shared"), Some("wrong")));
        assert!(!token_matches(Some("shared"), None));
        assert!(!token_matches(Some("shared"), Some("")));
    }

    #[test]
    fn backend_selection_prioritizes_tcp_over_socket() {
        let token = Some("secret");
        assert_eq!(
            backend_config_from_values(
                Some(" host.docker.internal:7000 "),
                Some("/tmp/host.sock"),
                token
            ),
            BackendConfig::Tcp {
                address: "host.docker.internal:7000".to_string(),
                token: Some("secret".to_string()),
            }
        );
        #[cfg(unix)]
        assert_eq!(
            backend_config_from_values(Some("  "), Some("/tmp/host.sock"), token),
            BackendConfig::Unix {
                socket: PathBuf::from("/tmp/host.sock"),
                token: Some("secret".to_string()),
            }
        );
        #[cfg(not(unix))]
        assert_eq!(
            backend_config_from_values(Some("  "), Some("/tmp/host.sock"), token),
            BackendConfig::None
        );
        assert_eq!(
            backend_config_from_values(Some(""), Some(""), Some("")),
            BackendConfig::None
        );
        #[cfg(unix)]
        assert_eq!(
            backend_config_from_values(None, Some("/tmp/host.sock"), None),
            BackendConfig::Unix {
                socket: PathBuf::from("/tmp/host.sock"),
                token: None,
            }
        );
    }

    #[test]
    fn executable_candidate_names_follow_pathext() {
        let names = executable_candidate_names("java", None);
        assert_eq!(names, vec!["java.COM", "java.EXE", "java.BAT", "java.CMD"]);
        let names = executable_candidate_names("java.exe", Some(".EXE;.CMD"));
        assert_eq!(names, vec!["java.exe", "java.exe.EXE", "java.exe.CMD"]);
        let names = executable_candidate_names("mvn", Some(".cmd;.bat;.CMD;"));
        assert_eq!(names, vec!["mvn.cmd", "mvn.bat"]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_map_translates_posix_container_cwd() {
        let operator = LocalHostOperator::new().with_maps(vec![(
            "/projects".to_string(),
            r"C:\Users\operator\project".to_string(),
        )]);
        assert_eq!(
            operator
                .translate_cwd(Path::new("/projects/HelloWorld"))
                .unwrap(),
            PathBuf::from(r"C:\Users\operator\project").join("HelloWorld")
        );
    }

    #[test]
    fn debug_redacts_install_password() {
        let request = HostRequest::Install {
            tool: "zip".to_string(),
            password: Some("hunter2".to_string()),
        };
        let debug = format!("{request:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("Some(\"[redacted]\")"), "{debug}");
        assert!(debug.contains("zip"), "{debug}");

        let no_password = HostRequest::Install {
            tool: "zip".to_string(),
            password: None,
        };
        assert!(format!("{no_password:?}").contains("password: None"));
    }

    #[test]
    fn protocol_request_and_response_roundtrip() {
        let plan = HostToolInstallRequest {
            tool: "zip".to_string(),
            package_manager: "apt-get".to_string(),
            packages: vec!["zip".to_string()],
            install_command: "sudo apt-get install -y --no-install-recommends zip".to_string(),
            requires_approval: true,
            sudo_required: true,
            reason: None,
        };
        let requests = vec![
            HostRequest::Probe {
                tool: "sh".to_string(),
            },
            HostRequest::Run {
                tool: "sh".to_string(),
                args: vec!["-c".to_string(), "exit 0".to_string()],
                cwd: "/tmp".to_string(),
            },
            HostRequest::Install {
                tool: "zip".to_string(),
                password: Some("secret".to_string()),
            },
            HostRequest::Install {
                tool: "zip".to_string(),
                password: None,
            },
        ];
        for request in &requests {
            let envelope = HostEnvelope {
                token: None,
                request: request.clone(),
            };
            let json = serde_json::to_string(&envelope).unwrap();
            assert!(!json.contains("\"token\""), "{json}");
            let decoded: HostEnvelope = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded.request, *request);
            assert!(decoded.token.is_none());
        }
        let probe_json = serde_json::to_string(&HostEnvelope {
            token: None,
            request: requests[0].clone(),
        })
        .unwrap();
        assert!(probe_json.contains("\"op\":\"probe\""), "{probe_json}");
        assert!(probe_json.contains("\"request\""), "{probe_json}");
        let run_json = serde_json::to_string(&HostEnvelope {
            token: None,
            request: requests[1].clone(),
        })
        .unwrap();
        assert!(run_json.contains("\"op\":\"run\""), "{run_json}");

        let with_token = HostEnvelope {
            token: Some("shared-secret".to_string()),
            request: requests[0].clone(),
        };
        let token_json = serde_json::to_string(&with_token).unwrap();
        assert!(
            token_json.contains("\"token\":\"shared-secret\""),
            "{token_json}"
        );
        let decoded: HostEnvelope = serde_json::from_str(&token_json).unwrap();
        assert_eq!(decoded.request, requests[0]);
        assert_eq!(decoded.token.as_deref(), Some("shared-secret"));
        let debug = format!("{with_token:?}");
        assert!(!debug.contains("shared-secret"), "{debug}");
        assert!(debug.contains("[redacted]"), "{debug}");
        assert!(debug.contains("Probe"), "{debug}");

        let responses = vec![
            HostResponse::Probe(HostProbe {
                tool: "zip".to_string(),
                available: false,
                path: None,
                plan: Some(plan.clone()),
                path_maps: Some(vec!["/projects=/srv/projects".to_string()]),
            }),
            HostResponse::Run(HostRunResult {
                exit_code: Some(7),
                stdout: "out".to_string(),
                stderr: "err".to_string(),
                missing: false,
                plan: None,
            }),
            HostResponse::Install(HostInstallResult {
                tool: "zip".to_string(),
                success: true,
                output: "done".to_string(),
                message: "installed".to_string(),
                available: true,
                plan: None,
                credentials_required: false,
            }),
            HostResponse::Error {
                message: "bad".to_string(),
            },
        ];
        for response in &responses {
            let json = serde_json::to_string(response).unwrap();
            let decoded: HostResponse = serde_json::from_str(&json).unwrap();
            assert_eq!(&decoded, response);
        }
        assert!(
            serde_json::to_string(&responses[3])
                .unwrap()
                .contains("\"kind\":\"error\"")
        );
    }

    #[test]
    fn output_truncation_is_bounded_and_marked() {
        let text = "x".repeat(OUTPUT_LIMIT_CHARS + 500);
        let bounded = bound_output(text);
        assert!(bounded.contains("[output truncated at 8000 chars]"));
        assert!(bounded.chars().count() < OUTPUT_LIMIT_CHARS + 100);
        assert_eq!(bound_output("short".to_string()), "short");
    }

    #[cfg(unix)]
    fn write_executable(directory: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.join(name);
        std::fs::write(&path, body).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        path
    }

    #[cfg(unix)]
    fn fake_sudo_passwordless() -> &'static str {
        "#!/bin/sh\n\
         if [ \"$1\" = \"-n\" ] && [ \"$2\" = \"true\" ]; then exit 0; fi\n\
         if [ \"$1\" = \"-n\" ]; then shift; fi\n\
         if [ \"$1\" = \"--\" ]; then shift; fi\n\
         exec \"$@\"\n"
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_resolves_on_host_path_and_reports_install_plan() {
        let dir = tempfile::tempdir().unwrap();
        write_executable(dir.path(), "present-tool", "#!/bin/sh\nexit 0\n");
        let operator = LocalHostOperator::new()
            .with_path_override(vec![dir.path().to_string_lossy().into_owned()]);

        let found = operator.probe("present-tool").await.unwrap();
        assert!(found.available);
        assert_eq!(found.tool, "present-tool");
        assert_eq!(
            found.path,
            Some(
                dir.path()
                    .join("present-tool")
                    .to_string_lossy()
                    .into_owned()
            )
        );
        assert!(found.plan.is_none());

        let missing = operator.probe("missing-tool").await.unwrap();
        assert!(!missing.available);
        assert!(missing.path.is_none());
        let plan = missing.plan.expect("missing tool plan");
        assert_eq!(plan.tool, "missing-tool");
        assert_eq!(plan.package_manager, "none");
        assert!(plan.requires_approval);
        assert!(plan.reason.is_some());

        let error = operator.probe("../sh").await.unwrap_err();
        assert!(error.contains("invalid host tool name"), "{error}");
        let error = operator
            .run("bin/sh", Vec::new(), dir.path().to_path_buf())
            .await
            .unwrap_err();
        assert!(error.contains("invalid host tool name"), "{error}");
        let error = operator.install("../zip", None).await.unwrap_err();
        assert!(error.contains("invalid host tool name"), "{error}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn plan_uses_deterministic_apt_get_stub() {
        let dir = tempfile::tempdir().unwrap();
        write_executable(dir.path(), "apt-get", "#!/bin/sh\nexit 0\n");
        let operator = LocalHostOperator::new()
            .with_path_override(vec![dir.path().to_string_lossy().into_owned()]);

        let probe = operator.probe("zip").await.unwrap();
        assert!(!probe.available);
        let plan = probe.plan.expect("plan");
        assert_eq!(plan.tool, "zip");
        assert_eq!(plan.package_manager, "apt-get");
        assert_eq!(plan.packages, vec!["zip".to_string()]);
        assert_eq!(plan.sudo_required, host_uid() != 0);
        let expected_argv = "apt-get install -y --no-install-recommends zip";
        if plan.sudo_required {
            assert_eq!(plan.install_command, format!("sudo {expected_argv}"));
            assert!(plan.requires_approval);
            assert!(plan.reason.is_some());
        } else {
            assert_eq!(plan.install_command, expected_argv);
            assert!(!plan.requires_approval);
            assert!(plan.reason.is_none());
        }

        let jar_plan = operator.probe("jar").await.unwrap().plan.expect("plan");
        assert_eq!(jar_plan.packages, vec!["default-jdk-headless".to_string()]);
        let java_plan = operator.probe("java").await.unwrap().plan.expect("plan");
        assert_eq!(java_plan.packages, vec!["default-jre-headless".to_string()]);

        // Passwordless fake sudo removes the approval requirement for non-root.
        write_executable(dir.path(), "sudo", fake_sudo_passwordless());
        let zip_plan = operator.probe("zip").await.unwrap().plan.expect("plan");
        assert!(!zip_plan.requires_approval);
        assert!(zip_plan.reason.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn passwordless_install_runs_manager_and_reprobes() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("install.log");
        let zip_path = dir.path().join("zip");
        let apt_script = format!(
            "#!/bin/sh\n\
             printf '%s' \"$*\" > '{}'\n\
             cat > '{}' <<'EOF'\n\
             #!/bin/sh\n\
             echo zip-from-host-stub\n\
             EOF\n\
             chmod 755 '{}'\n\
             echo \"Setting up zip ...\"\n\
             exit 0\n",
            log.display(),
            zip_path.display(),
            zip_path.display()
        );
        write_executable(dir.path(), "apt-get", &apt_script);
        write_executable(dir.path(), "sudo", fake_sudo_passwordless());
        let operator = LocalHostOperator::new()
            .with_path_override(vec![dir.path().to_string_lossy().into_owned()]);

        let result = operator.install("zip", None).await.unwrap();
        assert!(
            result.success,
            "{} output={}",
            result.message, result.output
        );
        assert!(result.available);
        assert!(!result.credentials_required);
        assert!(result.plan.is_none());
        assert!(
            result.message.contains("installed host tool `zip`"),
            "{}",
            result.message
        );
        assert!(result.output.contains("Setting up zip"));
        let logged = std::fs::read_to_string(&log).unwrap();
        assert_eq!(logged.trim(), "install -y --no-install-recommends zip");

        let probe = operator.probe("zip").await.unwrap();
        assert!(probe.available);
        assert!(probe.plan.is_none());

        let again = operator.install("zip", None).await.unwrap();
        assert!(again.success);
        assert!(again.available);
        assert!(
            again.message.contains("already installed"),
            "{}",
            again.message
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn install_with_password_pipes_stdin_and_redacts_output() {
        let dir = tempfile::tempdir().unwrap();
        let args_log = dir.path().join("sudo-args.log");
        write_executable(dir.path(), "apt-get", "#!/bin/sh\nexit 0\n");
        let sudo_script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"-S\" ]; then\n\
               i=0\n\
               for arg in \"$@\"; do\n\
                 printf 'arg%s=%s\\n' \"$i\" \"$arg\"\n\
                 i=$((i+1))\n\
               done > '{}'\n\
               IFS= read -r pw\n\
               printf 'sudo received: %s\\n' \"$pw\"\n\
               printf 'auth failed for %s\\n' \"$pw\" >&2\n\
               exit 1\n\
             fi\n\
             exit 1\n",
            args_log.display()
        );
        write_executable(dir.path(), "sudo", &sudo_script);
        let operator = LocalHostOperator::new()
            .with_path_override(vec![dir.path().to_string_lossy().into_owned()]);
        let secret = "s3cr3t-pass-42";

        let result = operator.install("zip", Some(secret)).await.unwrap();
        assert!(!result.success);
        assert!(!result.available);
        assert!(!result.credentials_required);
        assert!(!result.output.contains(secret), "{}", result.output);
        assert!(result.output.contains("[redacted]"), "{}", result.output);
        assert!(!result.message.contains(secret), "{}", result.message);
        assert!(
            result.message.contains("failed to install host tool `zip`"),
            "{}",
            result.message
        );
        assert!(result.plan.is_some());

        let logged = std::fs::read_to_string(&args_log).unwrap();
        assert!(logged.contains("arg0=-S\n"), "{logged}");
        assert!(logged.contains("arg1=-p\n"), "{logged}");
        assert!(logged.contains("arg2=\n"), "{logged}");
        assert!(logged.contains("arg3=--\n"), "{logged}");
        let manager_arg = logged
            .lines()
            .find(|line| line.starts_with("arg4="))
            .unwrap_or_else(|| panic!("manager arg missing: {logged}"));
        assert!(manager_arg.ends_with("apt-get"), "{manager_arg}");
        assert!(logged.contains("arg5=install\n"), "{logged}");
        assert!(logged.contains("arg6=-y\n"), "{logged}");
        assert!(
            logged.contains("arg7=--no-install-recommends\n"),
            "{logged}"
        );
        assert!(logged.contains("arg8=zip\n"), "{logged}");

        if host_uid() != 0 {
            let no_password = operator.install("zip", None).await.unwrap();
            assert!(!no_password.success);
            assert!(no_password.credentials_required);
            assert!(no_password.plan.is_some());
            assert!(
                no_password
                    .message
                    .contains("sudo credentials are required to install host tool `zip`"),
                "{}",
                no_password.message
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_uses_mapped_cwd_and_reports_missing_tool() {
        let host_dir = tempfile::tempdir().unwrap();
        let subdir = host_dir.path().join("subdir");
        std::fs::create_dir_all(&subdir).unwrap();
        let maps = vec![
            (
                "/container".to_string(),
                host_dir
                    .path()
                    .parent()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "/container/project".to_string(),
                host_dir.path().to_string_lossy().into_owned(),
            ),
        ];
        let operator = LocalHostOperator::new().with_maps(maps.clone());

        let result = operator
            .run(
                "sh",
                vec![
                    "-c".to_string(),
                    "printf data > marker.txt; printf out; printf err >&2; exit 7".to_string(),
                ],
                PathBuf::from("/container/project/subdir"),
            )
            .await
            .unwrap();
        assert_eq!(result.exit_code, Some(7));
        assert_eq!(result.stdout, "out");
        assert_eq!(result.stderr, "err");
        assert!(!result.missing);
        assert!(result.plan.is_none());
        assert_eq!(
            std::fs::read_to_string(subdir.join("marker.txt")).unwrap(),
            "data"
        );

        let missing = operator
            .run(
                "unicron-definitely-missing-tool-xyz",
                Vec::new(),
                PathBuf::from("/container/project"),
            )
            .await
            .unwrap();
        assert!(missing.missing);
        assert_eq!(missing.exit_code, None);
        assert!(missing.plan.is_some());

        let error = operator
            .run("sh", Vec::new(), PathBuf::from("/elsewhere"))
            .await
            .unwrap_err();
        assert!(error.contains("/elsewhere"), "{error}");
        assert!(error.contains("map"), "{error}");

        let error = operator
            .run("sh", Vec::new(), PathBuf::from("relative"))
            .await
            .unwrap_err();
        assert!(error.contains("absolute"), "{error}");

        // Longest matching prefix on a path boundary.
        assert_eq!(
            operator
                .translate_cwd(Path::new("/container/project/subdir"))
                .unwrap(),
            subdir
        );
        assert_eq!(
            operator
                .translate_cwd(Path::new("/container/project"))
                .unwrap(),
            host_dir.path()
        );
        assert_eq!(
            operator
                .translate_cwd(Path::new("/container/project-other"))
                .unwrap(),
            PathBuf::from(maps[0].1.clone()).join("project-other")
        );
        assert!(operator.translate_cwd(Path::new("/elsewhere")).is_err());

        // Empty maps use the absolute cwd directly.
        let direct = LocalHostOperator::new();
        assert_eq!(
            direct.translate_cwd(host_dir.path()).unwrap(),
            host_dir.path()
        );
        let direct_result = direct
            .run(
                "sh",
                vec![
                    "-c".to_string(),
                    "printf direct > direct.txt; exit 0".to_string(),
                ],
                host_dir.path().to_path_buf(),
            )
            .await
            .unwrap();
        assert_eq!(direct_result.exit_code, Some(0));
        assert_eq!(
            std::fs::read_to_string(host_dir.path().join("direct.txt")).unwrap(),
            "direct"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn direct_backend_probes_and_runs_sh() {
        let backend = DirectHostToolBackend::new();
        let probe = backend.probe("sh").await.unwrap();
        assert!(probe.available);
        assert!(probe.path.is_some());
        let dir = tempfile::tempdir().unwrap();
        let run = backend
            .run(
                "sh",
                vec!["-c".to_string(), "exit 0".to_string()],
                dir.path().to_path_buf(),
            )
            .await
            .unwrap();
        assert_eq!(run.exit_code, Some(0));
        assert!(!run.missing);
        let invalid = DirectHostToolBackend::default()
            .probe("../bad")
            .await
            .unwrap_err();
        assert!(invalid.contains("invalid host tool name"), "{invalid}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bridge_roundtrips_probe_run_and_passwordless_install() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("run").join("host.sock");
        // Pre-create a stale file to exercise stale-socket removal and parent
        // directory creation.
        std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
        std::fs::write(&socket, "stale").unwrap();

        let extra = dir.path().join("bin");
        std::fs::create_dir_all(&extra).unwrap();
        let log = extra.join("install.log");
        let tool_name = "unicron-bridge-missing-tool";
        let tool_path = extra.join(tool_name);
        let apt_script = format!(
            "#!/bin/sh\n\
             printf '%s' \"$*\" > '{}'\n\
             cat > '{}' <<'EOF'\n\
             #!/bin/sh\n\
             echo tool-from-bridge-stub\n\
             EOF\n\
             chmod 755 '{}'\n\
             exit 0\n",
            log.display(),
            tool_path.display(),
            tool_path.display()
        );
        write_executable(&extra, "apt-get", &apt_script);
        write_executable(&extra, "sudo", fake_sudo_passwordless());
        let extra_string = extra.to_string_lossy().into_owned();

        let bridge = tokio::spawn(run_host_bridge(
            socket.clone(),
            Vec::new(),
            Some(extra_string.clone()),
            None,
        ));
        let backend = UnixHostToolBackend::new(socket.clone());
        let mut ready = None;
        for _ in 0..200 {
            match backend.probe("sh").await {
                Ok(probe) => {
                    ready = Some(probe);
                    break;
                }
                Err(_) => {
                    if bridge.is_finished() {
                        panic!("host bridge stopped before accepting connections");
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
        let probe = ready.expect("host bridge became ready");
        assert!(probe.available);
        assert_eq!(probe.tool, "sh");

        let permissions = std::fs::metadata(&socket).unwrap().permissions();
        assert_eq!(permissions.mode() & 0o777, 0o600);

        let missing = backend.probe(tool_name).await.unwrap();
        assert!(!missing.available);
        let plan = missing.plan.expect("bridge plan");
        assert_eq!(plan.package_manager, "apt-get");
        assert_eq!(plan.packages, vec![tool_name.to_string()]);

        let run_dir = tempfile::tempdir().unwrap();
        let run = backend
            .run(
                "sh",
                vec![
                    "-c".to_string(),
                    "printf bridge-out; printf bridge-err >&2; exit 3".to_string(),
                ],
                run_dir.path().to_path_buf(),
            )
            .await
            .unwrap();
        assert_eq!(run.exit_code, Some(3));
        assert_eq!(run.stdout, "bridge-out");
        assert_eq!(run.stderr, "bridge-err");
        assert!(!run.missing);

        let missing_run = backend
            .run(
                "unicron-definitely-missing-tool-xyz",
                Vec::new(),
                run_dir.path().to_path_buf(),
            )
            .await
            .unwrap();
        assert!(missing_run.missing);
        assert_eq!(missing_run.exit_code, None);
        assert!(missing_run.plan.is_some());

        let installed = backend.install(tool_name, None).await.unwrap();
        assert!(
            installed.success,
            "{} output={}",
            installed.message, installed.output
        );
        assert!(installed.available);
        assert!(installed.plan.is_none());
        assert!(!installed.credentials_required);
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().trim(),
            format!("install -y --no-install-recommends {tool_name}")
        );
        let after = backend.probe(tool_name).await.unwrap();
        assert!(after.available);
        assert!(
            after
                .path
                .as_deref()
                .unwrap_or_default()
                .starts_with(&extra_string)
        );

        let error = backend.probe("../bin/sh").await.unwrap_err();
        assert!(error.contains("invalid host tool name"), "{error}");

        bridge.abort();
        let _ = bridge.await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_bridge_with_token_refuses_missing_and_wrong_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("host.sock");
        let bridge = tokio::spawn(run_host_bridge(
            socket.clone(),
            Vec::new(),
            None,
            Some("unix-shared-secret".to_string()),
        ));
        let authed = UnixHostToolBackend::new(socket.clone())
            .with_token(Some("unix-shared-secret".to_string()));
        let mut ready = None;
        for _ in 0..200 {
            match authed.probe("sh").await {
                Ok(probe) => {
                    ready = Some(probe);
                    break;
                }
                Err(_) => {
                    if bridge.is_finished() {
                        panic!("host bridge stopped before accepting connections");
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
        assert!(ready.expect("host bridge became ready").available);

        let missing = UnixHostToolBackend::new(socket.clone());
        let error = missing.probe("sh").await.unwrap_err();
        assert!(error.contains("unauthorized"), "{error}");
        assert!(!error.contains("unix-shared-secret"), "{error}");
        let rejected = missing.probe_detailed("sh").await.unwrap_err();
        assert_eq!(rejected.kind, HostBridgeProbeErrorKind::BridgeRejected);

        let wrong = UnixHostToolBackend::new(socket).with_token(Some("wrong".to_string()));
        let error = wrong.probe("sh").await.unwrap_err();
        assert!(error.contains("unauthorized"), "{error}");
        let rejected = wrong.probe_detailed("sh").await.unwrap_err();
        assert_eq!(rejected.kind, HostBridgeProbeErrorKind::BridgeRejected);

        let absent = UnixHostToolBackend::new(dir.path().join("missing.sock")).with_token(None);
        let absent_error = absent.probe_detailed("sh").await.unwrap_err();
        assert_eq!(
            absent_error.kind,
            HostBridgeProbeErrorKind::EndpointAbsent,
            "{absent_error}"
        );

        let stale_socket = dir.path().join("stale.sock");
        let listener = UnixListener::bind(&stale_socket).unwrap();
        drop(listener);
        let stale = UnixHostToolBackend::new(stale_socket);
        let stale_error = stale.probe_detailed("sh").await.unwrap_err();
        assert_eq!(
            stale_error.kind,
            HostBridgeProbeErrorKind::EndpointAbsent,
            "{stale_error}"
        );

        let regular_file = dir.path().join("not-a-socket");
        std::fs::write(&regular_file, b"keep-me").unwrap();
        let regular = UnixHostToolBackend::new(regular_file.clone());
        let regular_error = regular.probe_detailed("sh").await.unwrap_err();
        assert_eq!(
            regular_error.kind,
            HostBridgeProbeErrorKind::Unknown,
            "{regular_error}"
        );
        assert_eq!(std::fs::read(&regular_file).unwrap(), b"keep-me");

        bridge.abort();
        let _ = bridge.await;
    }

    #[tokio::test]
    async fn tcp_bridge_rejects_empty_token_before_binding() {
        let error = run_host_bridge_tcp(
            "127.0.0.1:99999".to_string(),
            "   ".to_string(),
            Vec::new(),
            None,
        )
        .await
        .unwrap_err();
        assert!(error.contains("requires a non-empty"), "{error}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tcp_bridge_requires_token_and_refuses_unauthorized_requests() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("marker.txt");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let operator = Arc::new(LocalHostOperator::new());
        let token = "tcp-shared-secret".to_string();
        let server_token = token.clone();
        let bridge = tokio::spawn(async move {
            serve_tcp_listener(listener, operator, Some(server_token)).await
        });
        tokio::task::yield_now().await;

        let authed = TcpHostToolBackend::new(address.clone(), Some(token.clone()));
        let probe = authed.probe("sh").await.unwrap();
        assert!(probe.available);
        let run = authed
            .run(
                "sh",
                vec!["-c".to_string(), "exit 4".to_string()],
                dir.path().to_path_buf(),
            )
            .await
            .unwrap();
        assert_eq!(run.exit_code, Some(4));
        assert!(!run.missing);

        let marker_command = format!("printf x > '{}'", marker.display());
        let no_token = TcpHostToolBackend::new(address.clone(), None);
        let error = no_token
            .run(
                "sh",
                vec!["-c".to_string(), marker_command.clone()],
                dir.path().to_path_buf(),
            )
            .await
            .unwrap_err();
        assert!(error.contains("unauthorized"), "{error}");
        assert!(!error.contains(&token), "{error}");
        assert!(!marker.exists());

        let wrong = TcpHostToolBackend::new(address.clone(), Some("wrong-token".to_string()));
        let error = wrong.probe("sh").await.unwrap_err();
        assert!(error.contains("unauthorized"), "{error}");
        assert!(!error.contains(&token), "{error}");
        let rejected = wrong.probe_detailed("sh").await.unwrap_err();
        assert_eq!(rejected.kind, HostBridgeProbeErrorKind::BridgeRejected);
        let error = wrong
            .run(
                "sh",
                vec!["-c".to_string(), marker_command],
                dir.path().to_path_buf(),
            )
            .await
            .unwrap_err();
        assert!(error.contains("unauthorized"), "{error}");
        assert!(!error.contains("wrong-token"), "{error}");
        assert!(!marker.exists());

        bridge.abort();
        let _ = bridge.await;

        let closed = TcpHostToolBackend::new(address.clone(), Some(token));
        let error = closed.probe("sh").await.unwrap_err();
        assert!(error.contains("TCP"), "{error}");
        assert!(error.contains(&address), "{error}");
        let absent = closed.probe_detailed("sh").await.unwrap_err();
        assert_eq!(
            absent.kind,
            HostBridgeProbeErrorKind::EndpointAbsent,
            "{absent}"
        );
    }
}
