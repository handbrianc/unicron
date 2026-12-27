//! Host tool bridge: probe, run, and approval-gated installation of Unix
//! tools on the machine hosting Unicron.
//!
//! The bridge speaks newline-delimited JSON over a private Unix socket
//! (one request per connection): [`run_host_bridge`] serves the protocol,
//! [`UnixHostToolBackend`] is the client over that socket, and
//! [`DirectHostToolBackend`] runs the same operator logic in-process for
//! deployments where the server already runs on the host. [`run_host_exec`]
//! is the agent-facing CLI used by the PATH shims.
//!
//! Request payloads may carry a sudo password for an installation. Passwords
//! are never logged, stored, or echoed: [`HostRequest`]'s manual `Debug`
//! redacts them, the bridge only passes them to `sudo -S` over stdin, and
//! captured install output is defensively scrubbed of the secret.

use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;

use unicron_core::HostToolInstallRequest;

/// Environment variable naming the host tool bridge socket.
pub const ENV_HOST_TOOLS_SOCKET: &str = "UNICRON_HOST_TOOLS_SOCKET";

/// Maximum characters retained from captured installation output.
const OUTPUT_LIMIT_CHARS: usize = 8000;

/// Timeout for the non-interactive `sudo -n true` passwordless probe.
const SUDO_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Package managers checked, in preference order, on the host PATH.
const PACKAGE_MANAGERS: [&str; 5] = ["apt-get", "dnf", "yum", "apk", "pacman"];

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

/// Backend the server uses for host tool probe/run/install operations.
pub trait HostToolBackend: Send + Sync {
    fn probe<'a>(&'a self, tool: &'a str) -> BoxFuture<'a, Result<HostProbe, String>>;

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
pub struct UnixHostToolBackend {
    socket: PathBuf,
}

impl UnixHostToolBackend {
    pub fn new(socket: PathBuf) -> Self {
        Self { socket }
    }

    async fn request(&self, request: &HostRequest) -> Result<HostResponse, String> {
        let socket_display = self.socket.display();
        let mut stream = UnixStream::connect(&self.socket).await.map_err(|error| {
            format!("failed to connect to host tool bridge socket `{socket_display}`: {error}")
        })?;
        let mut payload = serde_json::to_string(request).map_err(|error| {
            format!(
                "failed to encode host tool request for bridge socket `{socket_display}`: {error}"
            )
        })?;
        payload.push('\n');
        stream
            .write_all(payload.as_bytes())
            .await
            .map_err(|error| {
                format!(
                    "failed to write host tool request to bridge socket `{socket_display}`: {error}"
                )
            })?;
        stream.shutdown().await.map_err(|error| {
            format!(
                "failed to finish host tool request on bridge socket `{socket_display}`: {error}"
            )
        })?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let bytes = reader.read_line(&mut line).await.map_err(|error| {
            format!(
                "failed to read host tool response from bridge socket `{socket_display}`: {error}"
            )
        })?;
        if bytes == 0 || line.trim().is_empty() {
            return Err(format!(
                "host tool bridge socket `{socket_display}` closed without a response"
            ));
        }
        let response: HostResponse = serde_json::from_str(line.trim()).map_err(|error| {
            format!("invalid host tool response from bridge socket `{socket_display}`: {error}")
        })?;
        Ok(response)
    }
}

impl HostToolBackend for UnixHostToolBackend {
    fn probe<'a>(&'a self, tool: &'a str) -> BoxFuture<'a, Result<HostProbe, String>> {
        Box::pin(async move {
            let request = HostRequest::Probe {
                tool: tool.to_string(),
            };
            match self.request(&request).await? {
                HostResponse::Probe(probe) => Ok(probe),
                HostResponse::Error { message } => Err(message),
                other => Err(format!(
                    "unexpected host tool bridge response to probe: {other:?}"
                )),
            }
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
            match self.request(&request).await? {
                HostResponse::Run(result) => Ok(result),
                HostResponse::Error { message } => Err(message),
                other => Err(format!(
                    "unexpected host tool bridge response to run: {other:?}"
                )),
            }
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
            match self.request(&request).await? {
                HostResponse::Install(result) => Ok(result),
                HostResponse::Error { message } => Err(message),
                other => Err(format!(
                    "unexpected host tool bridge response to install: {other:?}"
                )),
            }
        })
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

    fn with_extra_path(mut self, extra_path: Vec<String>) -> Self {
        self.extra_path = extra_path;
        self
    }

    #[cfg(test)]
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
        if let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) {
            let local_bin = PathBuf::from(home).join(".local/bin");
            if !env_entries.iter().any(|entry| entry == &local_bin)
                && !entries.iter().any(|entry| entry == &local_bin)
            {
                entries.push(local_bin);
            }
        }
        entries.extend(env_entries);
        entries
    }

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
        if !cwd.is_absolute() {
            return Err(format!(
                "working directory `{}` must be an absolute path",
                cwd.display()
            ));
        }
        if self.maps.is_empty() {
            return Ok(cwd.to_path_buf());
        }
        let cwd_text = cwd.to_string_lossy();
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
            Ok(PathBuf::from(host_prefix).join(rest))
        }
    }

    async fn probe(&self, tool: &str) -> Result<HostProbe, String> {
        validate_tool_name(tool)?;
        if let Some(path) = self.resolve_executable(tool) {
            return Ok(HostProbe {
                tool: tool.to_string(),
                available: true,
                path: Some(path.to_string_lossy().into_owned()),
                plan: None,
            });
        }
        let plan = self.compute_plan(tool).await?;
        Ok(HostProbe {
            tool: tool.to_string(),
            available: false,
            path: None,
            plan: Some(plan),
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
        let path_value = path_entries
            .iter()
            .map(|entry| entry.to_string_lossy())
            .collect::<Vec<_>>()
            .join(":");
        let mut command = Command::new(&executable);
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
        let uid = host_uid();
        let sudo_required = uid != 0;
        let sudo_path = if sudo_required {
            self.resolve_executable("sudo")
        } else {
            None
        };
        let passwordless = if !sudo_required {
            true
        } else if let Some(sudo) = sudo_path.as_deref() {
            sudo_passwordless(sudo).await
        } else {
            false
        };

        let Some((manager_name, _manager_path)) = self.detect_package_manager() else {
            let packages = curated_packages("none", tool);
            for package in &packages {
                validate_package_name(package)?;
            }
            return Ok(HostToolInstallRequest {
                tool: tool.to_string(),
                package_manager: "none".to_string(),
                packages,
                install_command: String::new(),
                requires_approval: true,
                sudo_required,
                reason: Some(
                    "no supported package manager (apt-get, dnf, yum, apk, pacman) was found on \
                     the host PATH; install the tool manually or install a supported manager"
                        .to_string(),
                ),
            });
        };

        let packages = curated_packages(manager_name, tool);
        for package in &packages {
            validate_package_name(package)?;
        }
        let argv = manager_argv(manager_name, &packages);
        let install_command = display_install_command(sudo_required, manager_name, &argv);
        let mut requires_approval = !passwordless;
        let mut reason = None;
        if sudo_required && sudo_path.is_none() {
            requires_approval = true;
            reason = Some(
                "sudo was not found on the host PATH; install the package manually or run the \
                 host bridge as root"
                    .to_string(),
            );
        }
        Ok(HostToolInstallRequest {
            tool: tool.to_string(),
            package_manager: manager_name.to_string(),
            packages,
            install_command,
            requires_approval,
            sudo_required,
            reason,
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
        let uid = host_uid();
        let secret = password.filter(|value| !value.is_empty());
        let command_display = display_install_command(uid != 0, manager_name, &argv);

        let (status, stdout, stderr) = if uid == 0 {
            run_capture(&manager_path, &argv, None, manager_name).await?
        } else {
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
        };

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

/// Run the host tool bridge on `socket`, serving requests until the accept
/// loop fails.
///
/// `maps` translates container project-path prefixes to host prefixes, and
/// `extra_path` is an optional colon-separated list of additional PATH entries
/// prepended (in order) to the host PATH.
pub async fn run_host_bridge(
    socket: PathBuf,
    maps: Vec<(String, String)>,
    extra_path: Option<String>,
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
    #[cfg(unix)]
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

    let extra_entries = extra_path
        .map(|value| {
            value
                .split(':')
                .filter(|entry| !entry.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let operator = LocalHostOperator::new()
        .with_maps(maps)
        .with_extra_path(extra_entries);
    let operator = std::sync::Arc::new(operator);

    loop {
        let (stream, _address) = listener.accept().await.map_err(|error| {
            format!(
                "host tool bridge accept failed on socket `{}`: {error}",
                socket.display()
            )
        })?;
        let operator = std::sync::Arc::clone(&operator);
        tokio::spawn(async move {
            if let Err(error) = handle_bridge_connection(stream, &operator).await {
                // Connection errors contain only transport/protocol details;
                // request payloads (which may carry a password) are never
                // logged.
                eprintln!("unicron host bridge: connection error: {error}");
            }
        });
    }
}

async fn handle_bridge_connection(
    stream: UnixStream,
    operator: &LocalHostOperator,
) -> Result<(), String> {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    let bytes = reader
        .read_line(&mut line)
        .await
        .map_err(|error| format!("failed to read host tool request: {error}"))?;
    if bytes == 0 {
        return Ok(());
    }
    let response = match serde_json::from_str::<HostRequest>(line.trim()) {
        Ok(request) => dispatch_host_request(operator, request).await,
        Err(error) => HostResponse::Error {
            message: format!("invalid host tool request: {error}"),
        },
    };
    let mut encoded = serde_json::to_string(&response)
        .map_err(|error| format!("failed to encode host tool response: {error}"))?;
    encoded.push('\n');
    writer
        .write_all(encoded.as_bytes())
        .await
        .map_err(|error| format!("failed to write host tool response: {error}"))?;
    writer
        .flush()
        .await
        .map_err(|error| format!("failed to flush host tool response: {error}"))?;
    Ok(())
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

/// Execute a host tool through the configured bridge socket, returning the
/// process exit code (or 125/127 on bridge/missing-tool failures).
pub async fn run_host_exec(tool: String, args: Vec<String>) -> i32 {
    let socket = match std::env::var(ENV_HOST_TOOLS_SOCKET) {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value),
        _ => {
            eprintln!(
                "unicron host-exec: {ENV_HOST_TOOLS_SOCKET} is not set; start `unicron \
                 host-bridge` on the host or configure the host bridge socket"
            );
            return 125;
        }
    };
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => {
            eprintln!("unicron host-exec: failed to determine current directory: {error}");
            return 125;
        }
    };
    let backend = UnixHostToolBackend::new(socket);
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
        _ => tool,
    };
    vec![package.to_string()]
}

/// Build the package manager argv (without the manager executable itself).
fn manager_argv(manager: &str, packages: &[String]) -> Vec<String> {
    let mut argv: Vec<String> = match manager {
        "apt-get" => vec!["install", "-y", "--no-install-recommends"],
        "dnf" | "yum" => vec!["install", "-y"],
        "apk" => vec!["add", "--no-cache"],
        "pacman" => vec!["-S", "--noconfirm"],
        _ => Vec::new(),
    }
    .into_iter()
    .map(str::to_string)
    .collect();
    argv.extend(packages.iter().cloned());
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
    let mut command = Command::new(program);
    command
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if manager == "apt-get" {
        command.env("DEBIAN_FRONTEND", "noninteractive");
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
            let json = serde_json::to_string(request).unwrap();
            let decoded: HostRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(&decoded, request);
        }
        assert!(
            serde_json::to_string(&requests[0])
                .unwrap()
                .contains("\"op\":\"probe\"")
        );
        assert!(
            serde_json::to_string(&requests[1])
                .unwrap()
                .contains("\"op\":\"run\"")
        );

        let responses = vec![
            HostResponse::Probe(HostProbe {
                tool: "zip".to_string(),
                available: false,
                path: None,
                plan: Some(plan.clone()),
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
}
