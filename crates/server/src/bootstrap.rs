//! Factory project bootstrap: before any ticket work runs, a project has the
//! sixteen role agent definitions, git, an initialized OpenSpec workspace, a
//! CodeGraph index and MCP configuration, the `oh-my-opencode-slim` plugin
//! registered in its OpenCode config, and a project-specific `AGENTS.md`
//! written by OpenCode's `/init` command.
//!
//! [`project_is_bootstrapped`] detects the seven markers, and
//! [`SystemProjectBootstrapper::ensure`] backfills only what is missing, in
//! dependency order:
//!
//! 1. Install missing role agent definitions in `.opencode/agents/<role>.md`
//!    (existing hand-tuned definitions are preserved)
//! 2. `git init -b main` (`.git` on the `main` branch), then install the
//!    project-memory git exclusion in the repository's real `info/exclude`
//!    (`/.unicron/memory/`), unconditionally on fresh and existing projects
//! 3. `openspec init --tools opencode --no-animation --force .`
//!    (`openspec/config.yaml`)
//! 4. OpenCode session + `/init` command (`AGENTS.md`)
//! 5. `codegraph init --yes` (`.codegraph`) — built before any OpenCode config
//!    change that would make OpenCode spawn the CodeGraph MCP server and open
//!    the fresh database while the initial index is still being written
//! 6. `codegraph install --yes --target opencode --location local`
//!    (CodeGraph MCP entry in `opencode.json`/`opencode.jsonc`)
//! 7. Register `oh-my-opencode-slim` in the project's OpenCode config
//!    (`plugins` or deprecated `plugin` array); OpenCode installs the package
//!    from npm into its cache when the project location loads
//!
//! The trait exists so the server can inject a deterministic test double;
//! production wires [`SystemProjectBootstrapper`] with the authenticated
//! OpenCode client and the configured default model.

use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use unicron_config::{ROLES, install_agent_definitions};
use unicron_opencode_client::{CreateSessionRequest, ModelRef, OpenCodeClient, RunCommandRequest};

/// Prefix of the sibling marker file that records a pending project creation;
/// the marker name appends the project name.
pub const PENDING_PROJECT_MARKER_PREFIX: &str = ".unicron-creation-pending-";
const PENDING_INDEX_COMPLETE: &str = "codegraph-index-complete";
/// Marker file OpenCode `/init` creates in a bootstrapped project.
pub const PROJECT_AGENTS_FILE: &str = "AGENTS.md";
/// OpenCode plugin package registered in every factory project.
pub const OH_MY_OPENCODE_SLIM_PLUGIN: &str = "oh-my-opencode-slim";
const OPENCODE_CONFIG_PATHS: [&str; 4] = [
    "opencode.json",
    "opencode.jsonc",
    ".opencode/opencode.json",
    ".opencode/opencode.jsonc",
];
/// The CodeGraph block appended to a project's `AGENTS.md` by `codegraph
/// install`.
pub const CODEGRAPH_AGENTS_MARKER: &str = "<!-- CODEGRAPH_START -->";
/// Default timeout for each bootstrap tool command and the OpenCode `/init`
/// turn.
pub const DEFAULT_BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(300);
/// Poll interval for the OpenCode `/init` run's idle marker.
const OPENCODE_POLL_INTERVAL: Duration = Duration::from_millis(150);
const OPENCODE_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
/// Cap on captured command output included in an error message.
const OUTPUT_EXCERPT_LIMIT: usize = 2000;

/// One bootstrap action, in dependency order. `BootstrapReport.performed`
/// records the actions this run actually executed; already-present markers
/// are skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BootstrapStep {
    RoleAgents,
    GitInit,
    OpenspecInit,
    OpencodeInit,
    CodegraphIndex,
    CodegraphSetup,
    OhMyOpencodeSlim,
}

impl BootstrapStep {
    /// Human-readable step name used in error messages and logs.
    pub fn label(self) -> &'static str {
        match self {
            Self::RoleAgents => "role agent definitions",
            Self::GitInit => "git init",
            Self::OpenspecInit => "openspec init",
            Self::OpencodeInit => "opencode /init",
            Self::CodegraphSetup => "codegraph install",
            Self::OhMyOpencodeSlim => "oh-my-opencode-slim plugin",
            Self::CodegraphIndex => "codegraph init",
        }
    }
}

impl fmt::Display for BootstrapStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Result of ensuring a project: the steps performed in this run (empty when
/// every marker was already present).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BootstrapReport {
    pub performed: Vec<BootstrapStep>,
}

impl BootstrapReport {
    pub fn changed(&self) -> bool {
        !self.performed.is_empty()
    }
}

/// A failed bootstrap step, naming the step and why it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapError {
    pub step: BootstrapStep,
    pub message: String,
}

impl BootstrapError {
    pub fn new(step: BootstrapStep, message: impl Into<String>) -> Self {
        Self {
            step,
            message: message.into(),
        }
    }
}

impl fmt::Display for BootstrapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.step, self.message)
    }
}

impl std::error::Error for BootstrapError {}

/// Object-safe project bootstrapper injected into the server.
pub trait ProjectBootstrapper: Send + Sync {
    fn ensure<'a>(
        &'a self,
        project: &'a Path,
    ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>>;
}

/// Production bootstrapper: invokes the installed toolchain (`git`, `openspec`,
/// `codegraph`) and OpenCode's authenticated `/api/session` + command API.
#[derive(Clone)]
pub struct SystemProjectBootstrapper {
    client: OpenCodeClient,
    model: ModelRef,
    command_timeout: Duration,
    opencode_timeout: Duration,
    git_bin: String,
    openspec_bin: String,
    codegraph_bin: String,
}

impl SystemProjectBootstrapper {
    /// Build with the default tool names (`git`, `openspec`, `codegraph` on
    /// PATH) and timeout. `client` must already carry OpenCode auth.
    pub fn new(client: OpenCodeClient, model: ModelRef) -> Self {
        Self {
            client,
            model,
            command_timeout: DEFAULT_BOOTSTRAP_TIMEOUT,
            opencode_timeout: DEFAULT_BOOTSTRAP_TIMEOUT,
            git_bin: "git".to_string(),
            openspec_bin: "openspec".to_string(),
            codegraph_bin: "codegraph".to_string(),
        }
    }

    /// Build from configuration, using the instance default model for the
    /// OpenCode `/init` session.
    pub fn from_config(
        config: &unicron_config::Config,
        client: OpenCodeClient,
    ) -> Result<Self, String> {
        let model = parse_model_ref(config.default_model())?;
        Ok(Self::new(client, model))
    }

    /// Override the tool and OpenCode timeouts (used by tests).
    #[doc(hidden)]
    pub fn with_timeouts(mut self, command: Duration, opencode: Duration) -> Self {
        self.command_timeout = command;
        self.opencode_timeout = opencode;
        self
    }

    /// Override the tool binaries (used by tests and custom installs).
    #[doc(hidden)]
    pub fn with_binaries(
        mut self,
        git: impl Into<String>,
        openspec: impl Into<String>,
        codegraph: impl Into<String>,
    ) -> Self {
        self.git_bin = git.into();
        self.openspec_bin = openspec.into();
        self.codegraph_bin = codegraph.into();
        self
    }

    async fn run_tool(
        &self,
        step: BootstrapStep,
        program: &str,
        args: &[&str],
        project: &Path,
    ) -> Result<(), BootstrapError> {
        let mut command = tokio::process::Command::new(program);
        command.current_dir(project).args(args).kill_on_drop(true);
        for variable in unicron_config::opencode::HUMAN_CREDENTIAL_ENV_VARS {
            command.env_remove(variable);
        }
        let display = format!("`{program} {}`", args.join(" "));
        let output = match tokio::time::timeout(self.command_timeout, command.output()).await {
            Err(_) => {
                return Err(BootstrapError::new(
                    step,
                    format!(
                        "{display} timed out after {}s",
                        self.command_timeout.as_secs()
                    ),
                ));
            }
            Ok(Err(error)) => {
                return Err(BootstrapError::new(
                    step,
                    format!("failed to start {display}: {error}"),
                ));
            }
            Ok(Ok(output)) => output,
        };
        if output.status.success() {
            return Ok(());
        }
        let mut detail = String::new();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = stderr.trim();
        let stdout = stdout.trim();
        if !stderr.is_empty() {
            detail.push_str(stderr);
        }
        if !stdout.is_empty() {
            if !detail.is_empty() {
                detail.push_str("; ");
            }
            detail.push_str(stdout);
        }
        if detail.is_empty() {
            detail.push_str("no output");
        }
        Err(BootstrapError::new(
            step,
            format!(
                "{display} exited with {}: {}",
                output.status,
                truncate_excerpt(&detail)
            ),
        ))
    }

    async fn run_opencode_init(&self, project: &Path) -> Result<(), BootstrapError> {
        run_opencode_init_session(
            &self.client,
            &self.model,
            project,
            self.opencode_timeout,
            "bootstrap",
        )
        .await
        .map_err(|message| BootstrapError::new(BootstrapStep::OpencodeInit, message))
    }
}

/// Run an OpenCode `/init` command in a fresh session located at `project`,
/// wait for the delivered run to report idle, verify the project `AGENTS.md`
/// exists, and clean the session up with a bounded delete. Shared by project
/// bootstrap and the post-Done project lifecycle.
pub(crate) async fn run_opencode_init_session(
    client: &OpenCodeClient,
    model: &ModelRef,
    project: &Path,
    timeout: Duration,
    session_label: &str,
) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let request = CreateSessionRequest::new(format!(
        "unicron {session_label} /init for {}",
        project.display()
    ))
    .with_model(model.clone())
    .with_location(project.to_string_lossy().into_owned());
    let session = match tokio::time::timeout_at(deadline, client.create_session(&request)).await {
        Err(_) => {
            return Err(format!(
                "creating the OpenCode {session_label} session timed out after {}s",
                timeout.as_secs()
            ));
        }
        Ok(Err(error)) => {
            return Err(format!(
                "creating the OpenCode {session_label} session failed: {error}"
            ));
        }
        Ok(Ok(session)) => session,
    };
    let session_id = session.id.clone();

    let result = drive_opencode_init(
        client,
        timeout,
        &session_id,
        project,
        deadline,
        session_label,
    )
    .await;
    match tokio::time::timeout(
        timeout.min(OPENCODE_CLEANUP_TIMEOUT),
        client.delete_session(&session_id),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::debug!(
                session = %session_id,
                "deleting the OpenCode {session_label} session failed: {error}"
            );
        }
        Err(_) => tracing::debug!(
            session = %session_id,
            "deleting the OpenCode {session_label} session timed out"
        ),
    }
    result
}

async fn drive_opencode_init(
    client: &OpenCodeClient,
    timeout: Duration,
    session_id: &str,
    project: &Path,
    deadline: tokio::time::Instant,
    session_label: &str,
) -> Result<(), String> {
    let baseline_idle =
        match tokio::time::timeout_at(deadline, client.get_session(session_id)).await {
            Err(_) => {
                return Err(format!(
                    "probing the OpenCode {session_label} session before /init timed out"
                ));
            }
            Ok(Err(error)) => {
                return Err(format!(
                    "probing the OpenCode {session_label} session failed: {error}"
                ));
            }
            Ok(Ok(info)) => info.time.idle,
        };

    match tokio::time::timeout_at(
        deadline,
        client.run_command(session_id, &RunCommandRequest::new("init", "")),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            return Err(format!("running OpenCode `/init` failed: {error}"));
        }
        Err(_) => {
            return Err("running OpenCode `/init` timed out".to_string());
        }
    }

    loop {
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "OpenCode `/init` did not finish within {}s",
                timeout.as_secs()
            ));
        }
        let probe = tokio::time::timeout_at(deadline, client.get_session(session_id)).await;
        match probe {
            Ok(Ok(info)) => {
                if idle_advanced(info.time.idle, baseline_idle) {
                    match info.outcome.as_deref() {
                        Some("failed") | Some("interrupted") => {
                            return Err(format!(
                                "OpenCode `/init` ended with outcome `{}`",
                                info.outcome.as_deref().unwrap_or_default()
                            ));
                        }
                        _ => {}
                    }
                    if has_agents_marker(project) {
                        return Ok(());
                    }
                    return Err(format!(
                        "OpenCode `/init` finished but did not create `{}` in the project",
                        PROJECT_AGENTS_FILE
                    ));
                }
            }
            Ok(Err(error)) => {
                tracing::debug!(session = %session_id, "OpenCode {session_label} poll failed: {error}");
            }
            Err(_) => {
                // Deadline elapsed; the next iteration reports the timeout.
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        tokio::time::sleep(OPENCODE_POLL_INTERVAL.min(remaining)).await;
    }
}

impl ProjectBootstrapper for SystemProjectBootstrapper {
    fn ensure<'a>(
        &'a self,
        project: &'a Path,
    ) -> BoxFuture<'a, Result<BootstrapReport, BootstrapError>> {
        Box::pin(async move {
            if !tokio::fs::metadata(project)
                .await
                .is_ok_and(|metadata| metadata.is_dir())
            {
                return Err(BootstrapError::new(
                    BootstrapStep::GitInit,
                    format!(
                        "project directory `{}` is not an accessible directory",
                        project.display()
                    ),
                ));
            }
            let mut report = BootstrapReport::default();

            if !has_role_agents_marker(project) {
                install_agent_definitions(project, false).map_err(|error| {
                    BootstrapError::new(BootstrapStep::RoleAgents, error.to_string())
                })?;
                if !has_role_agents_marker(project) {
                    return Err(BootstrapError::new(
                        BootstrapStep::RoleAgents,
                        "installing role agent definitions did not create all sixteen \
                         `.opencode/agents/<role>.md` files",
                    ));
                }
                report.performed.push(BootstrapStep::RoleAgents);
            }

            if !has_git_marker(project) {
                self.run_tool(
                    BootstrapStep::GitInit,
                    &self.git_bin,
                    &["init", "-b", "main"],
                    project,
                )
                .await?;
                if !has_git_marker(project) {
                    return Err(BootstrapError::new(
                        BootstrapStep::GitInit,
                        "`git init` did not create a `.git` marker",
                    ));
                }
                report.performed.push(BootstrapStep::GitInit);
            }

            // Project memory lives under `.unicron/memory/` and must never be
            // committed: ensure the real git `info/exclude` entry on every
            // bootstrap/backfill (a no-op without `.git`).
            unicron_config::ensure_project_memory_git_exclude(project)
                .map_err(|error| BootstrapError::new(BootstrapStep::GitInit, error))?;

            if !has_openspec_marker(project) {
                self.run_tool(
                    BootstrapStep::OpenspecInit,
                    &self.openspec_bin,
                    &[
                        "init",
                        "--tools",
                        "opencode",
                        "--no-animation",
                        "--force",
                        ".",
                    ],
                    project,
                )
                .await?;
                if !has_openspec_marker(project) {
                    return Err(BootstrapError::new(
                        BootstrapStep::OpenspecInit,
                        "`openspec init` did not create `openspec/config.yaml`",
                    ));
                }
                report.performed.push(BootstrapStep::OpenspecInit);
            }

            if !has_agents_marker(project) {
                self.run_opencode_init(project).await?;
                if !has_agents_marker(project) {
                    return Err(BootstrapError::new(
                        BootstrapStep::OpencodeInit,
                        format!("OpenCode `/init` did not create `{}`", PROJECT_AGENTS_FILE),
                    ));
                }
                report.performed.push(BootstrapStep::OpencodeInit);
            }

            // Build the index before exposing CodeGraph in the project's
            // OpenCode config: OpenCode watches that config and starts the
            // CodeGraph MCP server as soon as the entry appears, which opens
            // the fresh database while `codegraph init` is still writing it.
            let pending_marker = project_pending_marker(project);
            if !has_codegraph_index_marker(project)
                || pending_marker
                    .as_ref()
                    .is_some_and(|marker| !pending_index_complete(marker))
            {
                if let Some(marker) = &pending_marker {
                    tokio::fs::write(marker, "").await.map_err(|error| {
                        BootstrapError::new(BootstrapStep::CodegraphIndex, error.to_string())
                    })?;
                }
                self.run_tool(
                    BootstrapStep::CodegraphIndex,
                    &self.codegraph_bin,
                    &["init", "--yes"],
                    project,
                )
                .await?;
                if !has_codegraph_index_marker(project) {
                    return Err(BootstrapError::new(
                        BootstrapStep::CodegraphIndex,
                        "`codegraph init` did not create `.codegraph/`",
                    ));
                }
                if let Some(marker) = pending_marker {
                    tokio::fs::write(marker, PENDING_INDEX_COMPLETE)
                        .await
                        .map_err(|error| {
                            BootstrapError::new(BootstrapStep::CodegraphIndex, error.to_string())
                        })?;
                }
                report.performed.push(BootstrapStep::CodegraphIndex);
            }

            if !has_codegraph_mcp_marker(project) || !has_codegraph_agents_block(project) {
                self.run_tool(
                    BootstrapStep::CodegraphSetup,
                    &self.codegraph_bin,
                    &[
                        "install",
                        "--yes",
                        "--target",
                        "opencode",
                        "--location",
                        "local",
                    ],
                    project,
                )
                .await?;
                let mcp_present = has_codegraph_mcp_marker(project);
                let block_present = has_codegraph_agents_block(project);
                if !mcp_present || !block_present {
                    return Err(BootstrapError::new(
                        BootstrapStep::CodegraphSetup,
                        "`codegraph install` did not add the CodeGraph MCP configuration and AGENTS.md block",
                    ));
                }
                report.performed.push(BootstrapStep::CodegraphSetup);
            }

            if !has_oh_my_opencode_slim_marker(project) {
                ensure_oh_my_opencode_slim_config(project)?;
                if !has_oh_my_opencode_slim_marker(project) {
                    return Err(BootstrapError::new(
                        BootstrapStep::OhMyOpencodeSlim,
                        format!(
                            "adding the `{OH_MY_OPENCODE_SLIM_PLUGIN}` plugin did not update the project's OpenCode config"
                        ),
                    ));
                }
                report.performed.push(BootstrapStep::OhMyOpencodeSlim);
            }

            Ok(report)
        })
    }
}

/// Whether a project already carries every bootstrap marker.
pub fn project_is_bootstrapped(project: &Path) -> bool {
    has_role_agents_marker(project)
        && has_git_marker(project)
        && has_openspec_marker(project)
        && has_agents_marker(project)
        && has_codegraph_mcp_marker(project)
        && has_oh_my_opencode_slim_marker(project)
        && has_codegraph_index_marker(project)
        && has_codegraph_agents_block(project)
}

/// Name of the sibling pending marker file for a project.
pub fn pending_project_marker_name(name: &str) -> String {
    format!("{PENDING_PROJECT_MARKER_PREFIX}{name}")
}

/// Find a pending project marker under `projects_root` and return the project
/// name with its current bootstrap step code. Only a regular marker file
/// (via `symlink_metadata`, not a directory or symlink) counts. When more than
/// one interrupted marker is left behind, the most recently written one is
/// reported (tie-broken by name).
pub fn pending_project_creation(projects_root: &Path) -> Option<(String, &'static str)> {
    let entries = std::fs::read_dir(projects_root).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, String)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file_name = entry.file_name();
            let file_name = file_name.to_string_lossy();
            let name = file_name.strip_prefix(PENDING_PROJECT_MARKER_PREFIX)?;
            if name.is_empty() {
                return None;
            }
            let metadata = std::fs::symlink_metadata(entry.path()).ok()?;
            if !metadata.is_file() {
                return None;
            }
            let modified = metadata.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((modified, name.to_string()))
        })
        .collect();
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let name = candidates.into_iter().next()?.1;
    let step = project_creation_step(&projects_root.join(&name));
    Some((name, step))
}

/// Current bootstrap step code for a project folder, in dependency order.
pub(crate) fn project_creation_step(project: &Path) -> &'static str {
    if !has_git_marker(project) {
        return "preparing";
    }
    if !has_openspec_marker(project) {
        return "openspec_init";
    }
    if !has_agents_marker(project) {
        return "opencode_init";
    }
    if !has_role_agents_marker(project) {
        return "role_agents";
    }
    let index_complete =
        project_pending_marker(project).is_none_or(|marker| pending_index_complete(&marker));
    if !has_codegraph_index_marker(project) || !index_complete {
        return "codegraph_index";
    }
    if !has_codegraph_mcp_marker(project) || !has_codegraph_agents_block(project) {
        return "codegraph_setup";
    }
    if !has_oh_my_opencode_slim_marker(project) {
        return "oh_my_opencode_slim";
    }
    "finalizing"
}

fn project_pending_marker(project: &Path) -> Option<std::path::PathBuf> {
    let name = project.file_name()?.to_str()?;
    let marker = project.parent()?.join(pending_project_marker_name(name));
    std::fs::symlink_metadata(&marker)
        .ok()
        .filter(|metadata| metadata.is_file())
        .map(|_| marker)
}

fn pending_index_complete(marker: &Path) -> bool {
    std::fs::read_to_string(marker).is_ok_and(|contents| contents == PENDING_INDEX_COMPLETE)
}

fn has_codegraph_agents_block(project: &Path) -> bool {
    std::fs::read_to_string(project.join(PROJECT_AGENTS_FILE))
        .map(|content| content.contains(CODEGRAPH_AGENTS_MARKER))
        .unwrap_or(false)
}

/// Whether every `unicron_config::ROLES` role has its OpenCode agent
/// definition installed under `.opencode/agents/<role>.md`.
fn has_role_agents_marker(project: &Path) -> bool {
    let agents_dir = project.join(unicron_config::AGENT_DIR);
    ROLES
        .iter()
        .all(|role| agents_dir.join(format!("{}.md", role.as_str())).is_file())
}

fn has_git_marker(project: &Path) -> bool {
    let path = project.join(".git");
    std::fs::symlink_metadata(path).is_ok()
}

fn has_openspec_marker(project: &Path) -> bool {
    project.join("openspec").join("config.yaml").is_file()
}

fn has_agents_marker(project: &Path) -> bool {
    std::fs::read_to_string(project.join(PROJECT_AGENTS_FILE))
        .map(|content| !content.trim().is_empty())
        .unwrap_or(false)
}

fn has_codegraph_index_marker(project: &Path) -> bool {
    let path = project.join(".codegraph");
    std::fs::metadata(path)
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false)
}

fn has_codegraph_mcp_marker(project: &Path) -> bool {
    for name in ["opencode.json", "opencode.jsonc"] {
        let path = project.join(name);
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        if opencode_config_has_codegraph_mcp(&content) {
            return true;
        }
    }
    false
}

/// Whether an OpenCode config document wires the `codegraph` local MCP
/// server. JSONC comments and trailing commas are removed before parsing so
/// the same structural check applies to both formats.
fn opencode_config_has_codegraph_mcp(content: &str) -> bool {
    let json = jsonc_to_json(content);
    json.as_deref()
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .is_some_and(|value| {
            value
                .get("mcp")
                .and_then(|mcp| mcp.get("codegraph"))
                .is_some_and(serde_json::Value::is_object)
        })
}

fn jsonc_to_json(content: &str) -> Option<String> {
    let bytes = content.as_bytes();
    let mut without_comments = Vec::with_capacity(bytes.len());
    let (mut index, mut in_string, mut escaped) = (0, false, false);

    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            without_comments.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
        } else if byte == b'"' {
            in_string = true;
            without_comments.push(byte);
            index += 1;
        } else if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && !matches!(bytes[index], b'\n' | b'\r') {
                index += 1;
            }
        } else if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            if index + 1 >= bytes.len() {
                return None;
            }
            index += 2;
            without_comments.push(b' ');
        } else {
            without_comments.push(byte);
            index += 1;
        }
    }

    let mut json = Vec::with_capacity(without_comments.len());
    let (mut index, mut in_string, mut escaped) = (0, false, false);
    while index < without_comments.len() {
        let byte = without_comments[index];
        if in_string {
            json.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
        } else if byte == b'"' {
            in_string = true;
            json.push(byte);
            index += 1;
        } else if byte == b',' {
            let mut lookahead = index + 1;
            while lookahead < without_comments.len()
                && without_comments[lookahead].is_ascii_whitespace()
            {
                lookahead += 1;
            }
            let significant_end = json
                .iter()
                .rposition(|byte| !byte.is_ascii_whitespace())
                .map_or(0, |index| index + 1);
            let significant = &json[..significant_end];
            let previous = significant.last().copied();
            let follows_value = matches!(previous, Some(b'}' | b']' | b'"' | b'0'..=b'9'))
                || (previous == Some(b'e')
                    && (significant.ends_with(b"true") || significant.ends_with(b"false")))
                || (previous == Some(b'l') && significant.ends_with(b"null"));
            if !without_comments
                .get(lookahead)
                .is_some_and(|byte| matches!(*byte, b'}' | b']'))
                || !follows_value
            {
                json.push(byte);
            }
            index += 1;
        } else {
            json.push(byte);
            index += 1;
        }
    }

    String::from_utf8(json).ok()
}

/// Whether the project's OpenCode config (root or `.opencode/`) already
/// registers `oh-my-opencode-slim` in its `plugins` or deprecated `plugin`
/// array.
fn has_oh_my_opencode_slim_marker(project: &Path) -> bool {
    for path in OPENCODE_CONFIG_PATHS {
        let Ok(content) = std::fs::read_to_string(project.join(path)) else {
            continue;
        };
        if opencode_config_has_oh_my_opencode_slim(&content) {
            return true;
        }
    }
    false
}

fn opencode_config_has_oh_my_opencode_slim(content: &str) -> bool {
    let Some(value) = parse_opencode_config(content) else {
        return false;
    };
    ["plugins", "plugin"].iter().any(|key| {
        value
            .get(key)
            .and_then(serde_json::Value::as_array)
            .is_some_and(|entries| entries.iter().any(plugin_entry_is_oh_my_opencode_slim))
    })
}

fn plugin_entry_is_oh_my_opencode_slim(entry: &serde_json::Value) -> bool {
    let spec = match entry {
        serde_json::Value::String(spec) => spec.as_str(),
        serde_json::Value::Object(map) => match map.get("package").and_then(|p| p.as_str()) {
            Some(spec) => spec,
            None => return false,
        },
        _ => return false,
    };
    let spec = spec.trim();
    let path = spec
        .strip_prefix("file://")
        .unwrap_or(spec)
        .trim_end_matches('/');
    path == OH_MY_OPENCODE_SLIM_PLUGIN
        || path.starts_with(&format!("{OH_MY_OPENCODE_SLIM_PLUGIN}@"))
        || (!spec.starts_with('@') && path.rsplit('/').next() == Some(OH_MY_OPENCODE_SLIM_PLUGIN))
}

/// Register `oh-my-opencode-slim` in the project's OpenCode config, merging
/// into existing settings instead of replacing them. The project's root
/// config is preferred (`opencode.jsonc` then `opencode.json`, matching
/// CodeGraph's own selection); a JSONC document is parsed with comments and
/// trailing commas tolerated. Existing comments are not retained when the
/// document is rewritten.
fn ensure_oh_my_opencode_slim_config(project: &Path) -> Result<(), BootstrapError> {
    let jsonc = project.join("opencode.jsonc");
    let json = project.join("opencode.json");
    let path = if jsonc.is_file() {
        jsonc
    } else if json.is_file() {
        json
    } else {
        jsonc
    };
    let mut selected_document = None;
    for name in OPENCODE_CONFIG_PATHS {
        let config_path = project.join(name);
        let content = match std::fs::read_to_string(&config_path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(BootstrapError::new(
                    BootstrapStep::OhMyOpencodeSlim,
                    format!("reading `{}`: {error}", config_path.display()),
                ));
            }
        };
        let document = parse_opencode_config(&content).ok_or_else(|| {
            BootstrapError::new(
                BootstrapStep::OhMyOpencodeSlim,
                format!("`{}` is not valid JSON or JSONC", config_path.display()),
            )
        })?;
        if !document.is_object() {
            return Err(BootstrapError::new(
                BootstrapStep::OhMyOpencodeSlim,
                format!("`{}` must be a JSON object", config_path.display()),
            ));
        }
        if config_path == path {
            selected_document = Some(document);
        }
    }
    let mut document = selected_document
        .unwrap_or_else(|| serde_json::json!({ "$schema": "https://opencode.ai/config.json" }));
    let object = document.as_object_mut().ok_or_else(|| {
        BootstrapError::new(
            BootstrapStep::OhMyOpencodeSlim,
            format!("`{}` must be a JSON object", path.display()),
        )
    })?;
    match object.get_mut("plugins") {
        Some(serde_json::Value::Array(entries)) => {
            if !entries.iter().any(plugin_entry_is_oh_my_opencode_slim) {
                entries.push(serde_json::Value::String(
                    OH_MY_OPENCODE_SLIM_PLUGIN.to_string(),
                ));
            }
        }
        None | Some(serde_json::Value::Null) => {
            object.insert(
                "plugins".to_string(),
                serde_json::json!([OH_MY_OPENCODE_SLIM_PLUGIN]),
            );
        }
        Some(_) => {
            return Err(BootstrapError::new(
                BootstrapStep::OhMyOpencodeSlim,
                format!("`plugins` in `{}` is not an array", path.display()),
            ));
        }
    }
    let rendered = serde_json::to_string_pretty(&document).map_err(|error| {
        BootstrapError::new(
            BootstrapStep::OhMyOpencodeSlim,
            format!("serializing `{}`: {error}", path.display()),
        )
    })?;
    std::fs::write(&path, rendered + "\n").map_err(|error| {
        BootstrapError::new(
            BootstrapStep::OhMyOpencodeSlim,
            format!("writing `{}`: {error}", path.display()),
        )
    })
}

/// Parse a standard JSON or JSONC document after removing comments and
/// trailing commas outside string literals.
fn parse_opencode_config(content: &str) -> Option<serde_json::Value> {
    let stripped = jsonc_to_json(content)?;
    serde_json::from_str(&stripped).ok()
}

/// Parse a config-shaped model id `<provider>/<model>` with an optional
/// `#<variant>` suffix into the OpenCode wire type. Only the first `/` splits
/// the provider from the model id (nested `/` segments stay in the model id);
/// at most one `#` separator is accepted; provider, model id, and variant
/// (when present) must be non-empty and whitespace-free.
pub fn parse_model_ref(model: &str) -> Result<ModelRef, String> {
    if model.chars().any(char::is_whitespace) {
        return Err(format!(
            "model `{model}` must not contain whitespace: expected `<provider>/<model>#<variant>`"
        ));
    }
    let mut parts = model.split('#');
    let selector = parts.next().unwrap_or_default();
    let variant = parts.next();
    if parts.next().is_some() {
        return Err(format!(
            "model `{model}` contains more than one `#`: expected at most `<provider>/<model>#<variant>`"
        ));
    }
    let (provider, id) = selector.split_once('/').ok_or_else(|| {
        format!("model `{model}` is missing a provider prefix: expected `<provider>/<model>`")
    })?;
    if provider.is_empty() || id.is_empty() {
        return Err(format!(
            "model `{model}` must be `<provider>/<model>` with both parts non-empty"
        ));
    }
    if variant == Some("") {
        return Err(format!(
            "model `{model}` has an empty `#variant`; expected `<provider>/<model>#<variant>`"
        ));
    }
    Ok(ModelRef {
        id: id.to_string(),
        provider_id: provider.to_string(),
        variant: variant.map(str::to_string),
    })
}

/// Whether the session's `time.idle` marker names the run this `/init` command
/// started. A fresh session normally has no baseline idle; an existing marker
/// must advance. The command endpoint returns no message timestamp, so the
/// fresh-session case completes on the first idle marker.
fn idle_advanced(idle: Option<f64>, baseline_idle: Option<f64>) -> bool {
    let Some(idle) = idle else {
        return false;
    };
    match baseline_idle {
        Some(previous) => idle > previous,
        None => true,
    }
}

fn truncate_excerpt(text: &str) -> String {
    if text.chars().count() <= OUTPUT_EXCERPT_LIMIT {
        return text.to_string();
    }
    let mut excerpt: String = text.chars().take(OUTPUT_EXCERPT_LIMIT).collect();
    excerpt.push('…');
    excerpt
}

/// Production work-admission token: holds the owned project binding guard and
/// the session ledger so the runner persists an opened session while the
/// admission lock is still held. A second Planner or Gatekeeper worker then
/// sees the session in its in-flight check instead of starting duplicate work.
#[cfg(feature = "ssr")]
struct ProjectWorkAdmission {
    _binding_guard: tokio::sync::OwnedMutexGuard<()>,
    session_store: Arc<dyn crate::state::SessionLedger>,
    reusable: Option<unicron_core::ports::StoredSession>,
}

#[cfg(feature = "ssr")]
impl unicron_orchestrator::WorkAdmission for ProjectWorkAdmission {
    fn reusable_session(&self) -> Option<unicron_core::ports::StoredSession> {
        self.reusable.clone()
    }

    fn record_session_opened<'a>(
        &'a self,
        handle: &'a unicron_core::SessionHandle,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            // Borrow the guard for the duration of the await so the binding
            // lock stays held while the opened session and its step marker
            // are persisted.
            let _binding_guard = &self._binding_guard;
            self.session_store
                .record_opened(handle)
                .await
                .map_err(|error| error.to_string())?;
            self.session_store
                .mark_step_started(&handle.session_id, chrono::Utc::now())
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn refresh_reused_session<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            // Keep holding the binding lock through the marker refresh so no
            // reconcile/wake pass can observe the entry-save advance as a
            // finished step while the reused session is about to run.
            let _binding_guard = &self._binding_guard;
            self.session_store
                .mark_step_started(session_id, chrono::Utc::now())
                .await
                .map_err(|error| error.to_string())
        })
    }
}

/// Adapter making the server's project bootstrapper the orchestrator's
/// work gate: a role step never runs against a project whose bootstrap
/// failed, and — through `ensure_ticket_project_bootstrapped`'s active-project
/// check — never for a ticket outside the active project binding.
#[cfg(feature = "ssr")]
impl unicron_orchestrator::WorkGate for crate::state::AppServices {
    fn ensure_ready<'a>(
        &'a self,
        ticket: &'a unicron_core::Ticket,
    ) -> BoxFuture<'a, Result<Box<dyn unicron_orchestrator::WorkAdmission>, String>> {
        Box::pin(async move {
            let admission = self
                .admit_ticket_project_bootstrapped(ticket)
                .await
                .map_err(|error| format!("{}: {}", error.code, error.message))?;
            Ok(Box::new(ProjectWorkAdmission {
                _binding_guard: admission.guard,
                session_store: self.session_store.clone(),
                reusable: admission.reusable,
            })
                as Box<dyn unicron_orchestrator::WorkAdmission>)
        })
    }

    fn ensure_ready_for_role<'a>(
        &'a self,
        ticket: &'a unicron_core::Ticket,
        role: unicron_core::ActorRole,
    ) -> BoxFuture<'a, Result<Box<dyn unicron_orchestrator::WorkAdmission>, String>> {
        Box::pin(async move {
            let admission = self
                .admit_ticket_project_bootstrapped_for_role(ticket, role)
                .await
                .map_err(|error| format!("{}: {}", error.code, error.message))?;
            Ok(Box::new(ProjectWorkAdmission {
                _binding_guard: admission.guard,
                session_store: self.session_store.clone(),
                reusable: admission.reusable,
            })
                as Box<dyn unicron_orchestrator::WorkAdmission>)
        })
    }
}

/// Shared handle for the server's injectable bootstrapper.
pub type SharedProjectBootstrapper = Arc<dyn ProjectBootstrapper>;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use axum::extract::{Path as AxumPath, State};
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::{Value, json};

    use super::*;

    #[derive(Clone)]
    struct FakeSession {
        directory: String,
        idle: Option<f64>,
        outcome: Option<String>,
        command_started: bool,
        polls_after_command: u32,
        commands: Vec<(String, String)>,
    }

    #[derive(Clone)]
    struct FakeOpencode {
        sessions: Arc<Mutex<HashMap<String, FakeSession>>>,
        next_id: Arc<Mutex<u32>>,
        delete_calls: Arc<Mutex<Vec<String>>>,
        create_calls: Arc<Mutex<Vec<Value>>>,
        idle_after_polls: u32,
        create_agents: bool,
        fail_command: bool,
        hang_delete: bool,
    }

    impl FakeOpencode {
        fn new(idle_after_polls: u32, create_agents: bool, fail_command: bool) -> Self {
            Self {
                sessions: Arc::new(Mutex::new(HashMap::new())),
                next_id: Arc::new(Mutex::new(0)),
                delete_calls: Arc::new(Mutex::new(Vec::new())),
                create_calls: Arc::new(Mutex::new(Vec::new())),
                idle_after_polls,
                create_agents,
                fail_command,
                hang_delete: false,
            }
        }
    }

    fn fake_session_json(id: &str, session: &FakeSession) -> Value {
        json!({
            "id": id,
            "projectID": "fake",
            "cost": 0.0,
            "tokens": {"input": 0.0, "output": 0.0, "reasoning": 0.0, "cache": {"read": 0.0, "write": 0.0}},
            "time": {
                "created": 1_797_000_000_000.0_f64,
                "updated": 1_797_000_000_001.0_f64,
                "idle": session.idle,
            },
            "location": {"directory": session.directory},
            "title": "unicron bootstrap",
            "model": {"id": "model", "providerID": "test"},
            "outcome": session.outcome,
        })
    }

    async fn fake_create_session(
        State(state): State<FakeOpencode>,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        let mut next = state.next_id.lock().unwrap();
        *next += 1;
        let id = format!("ses_{}", *next);
        let directory = body
            .get("location")
            .and_then(|location| location.get("directory"))
            .and_then(Value::as_str)
            .unwrap_or("/stub")
            .to_string();
        state.create_calls.lock().unwrap().push(body);
        let session = FakeSession {
            directory,
            idle: None,
            outcome: None,
            command_started: false,
            polls_after_command: 0,
            commands: Vec::new(),
        };
        let response = fake_session_json(&id, &session);
        state.sessions.lock().unwrap().insert(id, session);
        Json(json!({"data": response}))
    }

    async fn fake_get_session(
        State(state): State<FakeOpencode>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<Value>, StatusCode> {
        let mut sessions = state.sessions.lock().unwrap();
        let Some(session) = sessions.get_mut(&id) else {
            return Err(StatusCode::NOT_FOUND);
        };
        if session.command_started {
            session.polls_after_command += 1;
            if session.polls_after_command >= state.idle_after_polls {
                session.idle = Some(1_797_000_000_500.0 + session.polls_after_command as f64);
                session.outcome = Some("succeeded".to_string());
            }
        }
        Ok(Json(json!({"data": fake_session_json(&id, session)})))
    }

    async fn fake_command(
        State(state): State<FakeOpencode>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<Value>,
    ) -> StatusCode {
        if state.fail_command {
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
        let name = body.get("name").and_then(Value::as_str).unwrap_or("");
        let text = body.get("text").and_then(Value::as_str).unwrap_or("");
        let mut sessions = state.sessions.lock().unwrap();
        let Some(session) = sessions.get_mut(&id) else {
            return StatusCode::NOT_FOUND;
        };
        session.commands.push((name.to_string(), text.to_string()));
        if name == "init" && state.create_agents {
            let dir = PathBuf::from(&session.directory);
            if dir.is_dir() {
                let _ = std::fs::write(
                    dir.join(PROJECT_AGENTS_FILE),
                    "# Project Agents\n\nProject-specific guidance from OpenCode /init.\n",
                );
            }
        }
        session.command_started = true;
        session.polls_after_command = 0;
        StatusCode::NO_CONTENT
    }

    async fn fake_delete_session(
        State(state): State<FakeOpencode>,
        AxumPath(id): AxumPath<String>,
    ) -> StatusCode {
        state.delete_calls.lock().unwrap().push(id.clone());
        if state.hang_delete {
            std::future::pending::<()>().await;
        }
        state.sessions.lock().unwrap().remove(&id);
        StatusCode::NO_CONTENT
    }

    async fn spawn_fake_opencode(state: FakeOpencode) -> String {
        let app = Router::new()
            .route("/api/session", post(fake_create_session))
            .route(
                "/api/session/{id}",
                get(fake_get_session).delete(fake_delete_session),
            )
            .route("/api/session/{id}/command", post(fake_command))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake opencode");
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    fn write_tool_scripts(bin: &Path, log: &Path, fail_git: bool) {
        std::fs::create_dir_all(bin).unwrap();
        let log = log.display().to_string();
        let git_body = if fail_git {
            "echo 'git init failed' >&2\nexit 1\n".to_string()
        } else {
            "mkdir -p .git\n".to_string()
        };
        let git = format!("#!/bin/sh\necho \"git:$*\" >> '{log}'\n{git_body}");
        let openspec = format!(
            "#!/bin/sh\necho \"openspec:$*\" >> '{log}'\nmkdir -p openspec/changes openspec/specs\ntouch openspec/config.yaml openspec/specs/.gitkeep\n"
        );
        let codegraph = format!(
            r#"#!/bin/sh
echo "codegraph:$*" >> '{log}'
case "$1" in
  install)
    mkdir -p .opencode
    printf '{{\n  "mcp": {{\n    "codegraph": {{\n      "type": "local",\n      "command": ["codegraph", "serve", "--mcp"],\n      "enabled": true\n    }}\n  }}\n}}\n' > opencode.jsonc
    printf '\n<!-- CODEGRAPH_START -->\n## CodeGraph\n<!-- CODEGRAPH_END -->\n' >> AGENTS.md
    ;;
  init)
    mkdir -p .codegraph
    touch .codegraph/codegraph.db .codegraph/.gitignore
    ;;
esac
"#
        );
        for (name, body) in [
            ("git", git),
            ("openspec", openspec),
            ("codegraph", codegraph),
        ] {
            let path = bin.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn bootstrapper(base_url: &str, bin: &Path) -> SystemProjectBootstrapper {
        let client = OpenCodeClient::new(base_url).unwrap();
        SystemProjectBootstrapper::new(client, parse_model_ref("test/model").unwrap())
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(5))
            .with_binaries(
                bin.join("git").display().to_string(),
                bin.join("openspec").display().to_string(),
                bin.join("codegraph").display().to_string(),
            )
    }

    #[tokio::test]
    async fn bootstraps_missing_pieces_in_order_and_is_idempotent() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("tool.log");
        write_tool_scripts(&bin, &log, false);

        let fake = FakeOpencode::new(1, true, false);
        let base_url = spawn_fake_opencode(fake.clone()).await;
        let bootstrap = bootstrapper(&base_url, &bin);

        assert!(!project_is_bootstrapped(&project));
        let report = bootstrap.ensure(&project).await.expect("bootstrap");
        assert_eq!(
            report.performed,
            vec![
                BootstrapStep::RoleAgents,
                BootstrapStep::GitInit,
                BootstrapStep::OpenspecInit,
                BootstrapStep::OpencodeInit,
                BootstrapStep::CodegraphIndex,
                BootstrapStep::CodegraphSetup,
                BootstrapStep::OhMyOpencodeSlim,
            ]
        );
        assert!(project_is_bootstrapped(&project));
        for role in unicron_config::ROLES {
            let path = project
                .join(unicron_config::AGENT_DIR)
                .join(format!("{}.md", role.as_str()));
            assert!(path.is_file(), "fresh bootstrap installs {path:?}");
        }
        assert!(project.join(".git").is_dir());
        let exclude = std::fs::read_to_string(project.join(".git/info/exclude")).unwrap();
        assert!(
            exclude
                .lines()
                .any(|line| line.trim() == unicron_config::PROJECT_MEMORY_EXCLUDE_ENTRY),
            "fresh bootstrap installs the memory exclusion: {exclude}"
        );
        assert_eq!(
            exclude
                .matches(unicron_config::PROJECT_MEMORY_EXCLUDE_ENTRY)
                .count(),
            1
        );
        assert_eq!(
            exclude
                .matches(unicron_config::LOOKUP_LIBRARY_EXCLUDE_ENTRY)
                .count(),
            1,
            "fresh bootstrap installs the lookup library exclusion once: {exclude}"
        );
        assert!(project.join("openspec/config.yaml").is_file());
        assert!(project.join(".codegraph/codegraph.db").is_file());
        assert!(project.join("opencode.jsonc").is_file());
        let config = std::fs::read_to_string(project.join("opencode.jsonc")).unwrap();
        assert!(opencode_config_has_oh_my_opencode_slim(&config), "{config}");
        // The initial index runs before the MCP config write that makes
        // OpenCode spawn the CodeGraph server for the project.
        let tool_log = std::fs::read_to_string(&log).unwrap();
        assert!(tool_log.contains("git:init -b main"), "{tool_log}");
        let init_pos = tool_log
            .find("codegraph:init --yes")
            .expect("codegraph init ran");
        let install_pos = tool_log
            .find("codegraph:install")
            .expect("codegraph install ran");
        assert!(init_pos < install_pos, "{tool_log}");
        let agents = std::fs::read_to_string(project.join(PROJECT_AGENTS_FILE)).unwrap();
        assert!(agents.contains("Project-specific guidance from OpenCode /init"));
        assert!(agents.contains(CODEGRAPH_AGENTS_MARKER));

        {
            let commands = fake.sessions.lock().unwrap();
            assert!(commands.is_empty(), "bootstrap session deleted");
        }
        assert_eq!(fake.delete_calls.lock().unwrap().len(), 1);
        {
            let creates = fake.create_calls.lock().unwrap();
            assert_eq!(creates.len(), 1);
            let body = &creates[0];
            assert_eq!(body["model"]["providerID"], "test");
            assert_eq!(body["model"]["id"], "model");
            assert_eq!(
                body["location"]["directory"],
                project.to_string_lossy().as_ref()
            );
        }

        let log_before = std::fs::read_to_string(&log).unwrap();
        let second = bootstrap.ensure(&project).await.expect("second bootstrap");
        assert!(second.performed.is_empty(), "{second:?}");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), log_before);
        assert_eq!(fake.create_calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn pending_index_is_complete_only_after_success_and_retries_after_failure() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(project.join(".git")).unwrap();
        std::fs::create_dir(project.join("openspec")).unwrap();
        std::fs::write(project.join("openspec/config.yaml"), "config").unwrap();
        std::fs::write(project.join(PROJECT_AGENTS_FILE), "# Guidance").unwrap();
        install_agent_definitions(&project, false).unwrap();
        let marker = root.path().join(pending_project_marker_name("project"));
        std::fs::write(&marker, "").unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("tool.log");
        write_tool_scripts(&bin, &log, false);
        let original = std::fs::read_to_string(bin.join("codegraph")).unwrap();
        let release = root.path().join("release");
        let failure = root.path().join("fail");
        std::fs::write(&failure, "").unwrap();
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = init ]; then\n  mkdir -p .codegraph\n  while [ ! -f '{}' ]; do sleep 0.05; done\n  [ ! -f '{}' ] || exit 1\nfi\n{}",
            release.display(),
            failure.display(),
            original
        );
        std::fs::write(bin.join("codegraph"), script).unwrap();
        let fake = FakeOpencode::new(1, true, false);
        let base_url = spawn_fake_opencode(fake).await;
        let bootstrap = bootstrapper(&base_url, &bin);
        let running_project = project.clone();
        let running = tokio::spawn(async move {
            let result = bootstrap.ensure(&running_project).await;
            (bootstrap, result)
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while !project.join(".codegraph").is_dir() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            pending_project_creation(root.path()).unwrap().1,
            "codegraph_index"
        );
        std::fs::write(&release, "").unwrap();
        let (bootstrap, result) = running.await.unwrap();
        assert_eq!(result.unwrap_err().step, BootstrapStep::CodegraphIndex);
        assert_eq!(
            pending_project_creation(root.path()).unwrap().1,
            "codegraph_index"
        );
        std::fs::remove_file(failure).unwrap();
        let report = bootstrap.ensure(&project).await.unwrap();
        assert!(report.performed.contains(&BootstrapStep::CodegraphIndex));
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap(),
            PENDING_INDEX_COMPLETE
        );
        assert_eq!(
            pending_project_creation(root.path()).unwrap().1,
            "finalizing"
        );
        let report = bootstrap.ensure(&project).await.unwrap();
        assert!(!report.performed.contains(&BootstrapStep::CodegraphIndex));
    }

    #[tokio::test]
    async fn backfills_only_missing_pieces_and_preserves_existing_agents() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(project.join("openspec")).unwrap();
        std::fs::create_dir_all(project.join(".git/info")).unwrap();
        std::fs::write(project.join(".git/info/exclude"), "# existing\n*.log").unwrap();
        std::fs::write(project.join("openspec/config.yaml"), "existing\n").unwrap();
        std::fs::write(
            project.join(PROJECT_AGENTS_FILE),
            "# Existing project guidance\n\nKeep me.\n",
        )
        .unwrap();
        install_agent_definitions(&project, false).unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("tool.log");
        write_tool_scripts(&bin, &log, false);

        let fake = FakeOpencode::new(1, true, false);
        let base_url = spawn_fake_opencode(fake.clone()).await;
        let bootstrap = bootstrapper(&base_url, &bin);

        let report = bootstrap.ensure(&project).await.expect("backfill");
        assert_eq!(
            report.performed,
            vec![
                BootstrapStep::CodegraphIndex,
                BootstrapStep::CodegraphSetup,
                BootstrapStep::OhMyOpencodeSlim,
            ]
        );
        let agents = std::fs::read_to_string(project.join(PROJECT_AGENTS_FILE)).unwrap();
        assert!(agents.contains("Keep me."));
        assert!(agents.contains(CODEGRAPH_AGENTS_MARKER));
        let exclude = std::fs::read_to_string(project.join(".git/info/exclude")).unwrap();
        assert_eq!(
            exclude,
            format!(
                "# existing\n*.log\n{}\n{}\n{}\n",
                unicron_config::PROJECT_MEMORY_EXCLUDE_ENTRY,
                unicron_config::LOOKUP_LIBRARY_EXCLUDE_ENTRY,
                unicron_config::PROJECT_PREFLIGHT_EXCLUDE_ENTRY
            ),
            "backfill adds memory, lookup, and preflight exclusions without dropping or duplicating lines"
        );
        let second = bootstrap.ensure(&project).await.expect("second backfill");
        assert!(second.performed.is_empty(), "{second:?}");
        assert_eq!(
            std::fs::read_to_string(project.join(".git/info/exclude")).unwrap(),
            exclude,
            "repeated backfill is idempotent"
        );
        let tool_log = std::fs::read_to_string(&log).unwrap();
        assert!(!tool_log.contains("git:"), "{tool_log}");
        assert!(!tool_log.contains("openspec:"), "{tool_log}");
        assert!(
            fake.create_calls.lock().unwrap().is_empty(),
            "no /init session when AGENTS.md exists"
        );
    }

    #[tokio::test]
    async fn bootstrap_resolves_worktree_git_exclude_path() {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        for args in [
            vec!["init", "--quiet", "-b", "main"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "Unicron Test"],
        ] {
            let status = std::process::Command::new("git")
                .current_dir(&main)
                .args(&args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        std::fs::write(main.join("README.md"), "hi\n").unwrap();
        for args in [
            vec!["add", "README.md"],
            vec!["commit", "--quiet", "-m", "init"],
        ] {
            let status = std::process::Command::new("git")
                .current_dir(&main)
                .args(&args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        let worktree = root.path().join("worktree");
        let status = std::process::Command::new("git")
            .current_dir(&main)
            .args([
                "worktree",
                "add",
                "--quiet",
                worktree.to_str().unwrap(),
                "-b",
                "wt",
            ])
            .status()
            .unwrap();
        assert!(status.success(), "git worktree add");
        assert!(worktree.join(".git").is_file());

        // Pre-populate every bootstrap marker except the memory exclusion so
        // the backfill only installs the exclusion.
        std::fs::create_dir_all(worktree.join("openspec")).unwrap();
        std::fs::write(worktree.join("openspec/config.yaml"), "config\n").unwrap();
        std::fs::create_dir_all(worktree.join(".codegraph")).unwrap();
        std::fs::write(
            worktree.join(PROJECT_AGENTS_FILE),
            "# Guidance\n\n<!-- CODEGRAPH_START -->\n<!-- CODEGRAPH_END -->\n",
        )
        .unwrap();
        std::fs::write(
            worktree.join("opencode.jsonc"),
            r#"{"plugins":["oh-my-opencode-slim"],"mcp":{"codegraph":{"type":"local"}}}"#,
        )
        .unwrap();
        install_agent_definitions(&worktree, false).unwrap();

        let bin = root.path().join("bin");
        let log = root.path().join("tool.log");
        write_tool_scripts(&bin, &log, false);
        let fake = FakeOpencode::new(1, true, false);
        let base_url = spawn_fake_opencode(fake).await;
        let bootstrap = bootstrapper(&base_url, &bin);

        let report = bootstrap
            .ensure(&worktree)
            .await
            .expect("worktree bootstrap");
        assert!(report.performed.is_empty(), "{report:?}");

        let output = std::process::Command::new("git")
            .current_dir(&worktree)
            .args(["rev-parse", "--git-path", "info/exclude"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let resolved = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
        let resolved = if resolved.is_absolute() {
            resolved
        } else {
            worktree.join(resolved)
        };
        let exclude = std::fs::read_to_string(resolved).unwrap();
        assert!(
            exclude
                .lines()
                .any(|line| line.trim() == unicron_config::PROJECT_MEMORY_EXCLUDE_ENTRY),
            "{exclude}"
        );
        assert!(
            exclude
                .lines()
                .any(|line| line.trim() == unicron_config::LOOKUP_LIBRARY_EXCLUDE_ENTRY),
            "{exclude}"
        );
    }

    #[tokio::test]
    async fn tool_failure_names_the_step_and_stops() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("tool.log");
        write_tool_scripts(&bin, &log, true);
        let fake = FakeOpencode::new(1, true, false);
        let base_url = spawn_fake_opencode(fake).await;
        let bootstrap = bootstrapper(&base_url, &bin);

        let error = bootstrap.ensure(&project).await.expect_err("git fails");
        assert_eq!(error.step, BootstrapStep::GitInit);
        assert!(error.message.contains("git init failed"), "{error}");
        let tool_log = std::fs::read_to_string(&log).unwrap();
        assert!(!tool_log.contains("openspec:"), "{tool_log}");
    }

    #[tokio::test]
    async fn opencode_init_must_finish_and_create_agents() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join("openspec")).unwrap();
        std::fs::write(project.join("openspec/config.yaml"), "config\n").unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("tool.log");
        write_tool_scripts(&bin, &log, false);

        let fake = FakeOpencode::new(2, false, false);
        let base_url = spawn_fake_opencode(fake).await;
        let bootstrap = bootstrapper(&base_url, &bin);

        let error = bootstrap.ensure(&project).await.expect_err("no AGENTS");
        assert_eq!(error.step, BootstrapStep::OpencodeInit);
        assert!(error.message.contains("AGENTS.md"), "{error}");
    }

    #[tokio::test]
    async fn opencode_command_failure_and_failed_outcome_are_reported() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join("openspec")).unwrap();
        std::fs::write(project.join("openspec/config.yaml"), "config\n").unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("tool.log");
        write_tool_scripts(&bin, &log, false);

        let fake = FakeOpencode::new(1, true, true);
        let base_url = spawn_fake_opencode(fake).await;
        let bootstrap = bootstrapper(&base_url, &bin);
        let error = bootstrap.ensure(&project).await.expect_err("command fails");
        assert_eq!(error.step, BootstrapStep::OpencodeInit);
        assert!(error.message.contains("`/init`"), "{error}");
    }

    #[tokio::test]
    async fn stalled_session_cleanup_preserves_init_result() {
        let project = tempfile::tempdir().unwrap();
        for fail_command in [false, true] {
            let mut fake = FakeOpencode::new(1, true, fail_command);
            fake.hang_delete = true;
            let base_url = spawn_fake_opencode(fake.clone()).await;
            let bootstrap = bootstrapper(&base_url, project.path())
                .with_timeouts(Duration::from_secs(1), Duration::from_millis(200));
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                bootstrap.run_opencode_init(project.path()),
            )
            .await
            .expect("cleanup is bounded");
            if fail_command {
                assert!(result.unwrap_err().message.contains("`/init`"));
            } else {
                result.expect("successful init remains successful");
            }
            assert_eq!(fake.delete_calls.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn project_is_bootstrapped_requires_all_role_agent_definitions() {
        let project = tempfile::tempdir().unwrap();
        let dir = project.path();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(dir.join(".codegraph")).unwrap();
        std::fs::create_dir_all(dir.join("openspec")).unwrap();
        std::fs::write(dir.join("openspec/config.yaml"), "config\n").unwrap();
        std::fs::write(
            dir.join("opencode.jsonc"),
            r#"{"plugins":["oh-my-opencode-slim"],"mcp":{"codegraph":{"type":"local"}}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join(PROJECT_AGENTS_FILE),
            "# Project guidance\n\n<!-- CODEGRAPH_START -->\n<!-- CODEGRAPH_END -->\n",
        )
        .unwrap();
        install_agent_definitions(dir, false).unwrap();
        assert!(project_is_bootstrapped(dir));

        for role in unicron_config::ROLES {
            let path = dir
                .join(unicron_config::AGENT_DIR)
                .join(format!("{}.md", role.as_str()));
            std::fs::remove_file(&path).unwrap();
            assert!(
                !project_is_bootstrapped(dir),
                "missing `{}` must fail the bootstrap marker",
                role.as_str()
            );
            install_agent_definitions(dir, false).unwrap();
            assert!(project_is_bootstrapped(dir));
        }
    }

    #[tokio::test]
    async fn bootstrap_backfills_only_missing_role_definitions_and_preserves_hand_tuned() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(project.join("openspec")).unwrap();
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join(".codegraph")).unwrap();
        std::fs::write(project.join("openspec/config.yaml"), "existing\n").unwrap();
        std::fs::write(
            project.join(PROJECT_AGENTS_FILE),
            "# Project guidance\n\n<!-- CODEGRAPH_START -->\n<!-- CODEGRAPH_END -->\n",
        )
        .unwrap();
        std::fs::write(
            project.join("opencode.jsonc"),
            r#"{"plugins":["oh-my-opencode-slim"],"mcp":{"codegraph":{"type":"local"}}}"#,
        )
        .unwrap();
        install_agent_definitions(&project, false).unwrap();

        // Hand-tune one specialist definition and remove two others.
        let hand_tuned = project
            .join(unicron_config::AGENT_DIR)
            .join("security_engineer.md");
        std::fs::write(&hand_tuned, "hand-tuned security engineer\n").unwrap();
        let removed = ["privacy_compliance_engineer", "ux_researcher"];
        for slug in removed {
            std::fs::remove_file(
                project
                    .join(unicron_config::AGENT_DIR)
                    .join(format!("{slug}.md")),
            )
            .unwrap();
        }
        assert!(!project_is_bootstrapped(&project));

        let bin = root.path().join("bin");
        let log = root.path().join("tool.log");
        write_tool_scripts(&bin, &log, false);
        let fake = FakeOpencode::new(1, true, false);
        let base_url = spawn_fake_opencode(fake).await;
        let bootstrap = bootstrapper(&base_url, &bin);

        let report = bootstrap.ensure(&project).await.expect("backfill");
        assert_eq!(report.performed, vec![BootstrapStep::RoleAgents]);
        assert!(project_is_bootstrapped(&project));
        assert_eq!(
            std::fs::read_to_string(&hand_tuned).unwrap(),
            "hand-tuned security engineer\n",
            "existing hand-tuned definition must be preserved"
        );
        for slug in removed {
            let path = project
                .join(unicron_config::AGENT_DIR)
                .join(format!("{slug}.md"));
            let content = std::fs::read_to_string(&path).expect("backfilled definition");
            assert!(content.starts_with("---"), "{path:?} lacks frontmatter");
        }
        let second = bootstrap.ensure(&project).await.expect("idempotent");
        assert!(second.performed.is_empty(), "{second:?}");
        assert_eq!(
            std::fs::read_to_string(&hand_tuned).unwrap(),
            "hand-tuned security engineer\n"
        );
    }

    #[test]
    fn model_ref_parsing_rejects_malformed_models() {
        let parsed = parse_model_ref("litellm/deepseek-ai/DeepSeek").unwrap();
        assert_eq!(parsed.provider_id, "litellm");
        assert_eq!(parsed.id, "deepseek-ai/DeepSeek");
        assert_eq!(parsed.variant, None);
        assert!(parse_model_ref("missing").is_err());
        assert!(parse_model_ref("/model").is_err());
        assert!(parse_model_ref("provider/").is_err());

        let parsed = parse_model_ref("litellm/deepseek-ai/DeepSeek-V4-Flash#low").unwrap();
        assert_eq!(parsed.provider_id, "litellm");
        assert_eq!(parsed.id, "deepseek-ai/DeepSeek-V4-Flash");
        assert_eq!(parsed.variant.as_deref(), Some("low"));

        let parsed = parse_model_ref("anthropic/claude-sonnet-4#fast").unwrap();
        assert_eq!(parsed.provider_id, "anthropic");
        assert_eq!(parsed.id, "claude-sonnet-4");
        assert_eq!(parsed.variant.as_deref(), Some("fast"));

        for bad in [
            "provider/model#",
            "#low",
            "p/m#a#b",
            "p/m#a#",
            " p/m",
            "p/m ",
            "p /m",
            "p/ m",
            "p/m#lo w",
        ] {
            let error = parse_model_ref(bad).expect_err("invalid model reference");
            assert!(
                error.contains(bad),
                "the error names the offending model `{bad}`: {error}"
            );
        }
    }

    #[test]
    fn config_marker_parsing_handles_json_and_jsonc() {
        assert!(opencode_config_has_codegraph_mcp(
            r#"{"mcp":{"codegraph":{"type":"local"}}}"#
        ));
        assert!(!opencode_config_has_codegraph_mcp(
            r#"{"mcp":{"other":{"type":"local"}}}"#
        ));
        assert!(opencode_config_has_codegraph_mcp(
            "{\n // comment\n \"mcp\": {\"codegraph\": {}},\n}"
        ));
        assert!(opencode_config_has_codegraph_mcp(
            "{\r // comment\r \"mcp\": {\"codegraph\": {}}\r}"
        ));
        assert!(opencode_config_has_codegraph_mcp(
            r#"{
                "note": "text containing // and /* comment-like text */",
                /* JSONC permits comments and trailing commas. */
                "mcp": {
                    "codegraph": {"command": ["codegraph", "serve"], "enabled": false ,},
                },
            }"#
        ));
        assert!(!opencode_config_has_codegraph_mcp(
            r#"{"mcp":{"other":{}},"other":{"codegraph":{}}}"#
        ));
        assert!(!opencode_config_has_codegraph_mcp(
            r#"{"mcp":{"codegraph":false}}"#
        ));
        assert!(!opencode_config_has_codegraph_mcp(
            r#"{"mcp":{"codegraph":null}}"#
        ));
        assert!(!opencode_config_has_codegraph_mcp(
            r#"{"description":"\"mcp\" and \"codegraph\""}"#
        ));
        assert!(!opencode_config_has_codegraph_mcp(
            r#"{"mcp":{"codegraph":{,}}}"#
        ));
        assert!(!opencode_config_has_codegraph_mcp(
            r#"{"mcp":{"other":{}} /* "codegraph" */}"#
        ));
        assert!(!opencode_config_has_codegraph_mcp(
            r#"{"mcp":{"codegraph":{}} /* unterminated"#
        ));
    }

    #[test]
    fn slim_plugin_marker_parsing_accepts_current_legacy_and_object_entries() {
        for content in [
            r#"{"plugins":["oh-my-opencode-slim"]}"#,
            r#"{"plugins":["other","oh-my-opencode-slim@3.0.9"]}"#,
            r#"{"plugin":["oh-my-opencode-slim"]}"#,
            r#"{"plugins":[{"package":"oh-my-opencode-slim","options":{}}]}"#,
            r#"{"plugins":["./plugins/oh-my-opencode-slim"]}"#,
            r#"{"plugins":["./node_modules/@acme/oh-my-opencode-slim"]}"#,
            r#"{"plugins":["file:///opt/oh-my-opencode-slim"]}"#,
            "{\n // comment\n \"plugins\": [\"oh-my-opencode-slim\",],\n}",
        ] {
            assert!(
                opencode_config_has_oh_my_opencode_slim(content),
                "{content}"
            );
        }
        for content in [
            r#"{"plugins":[]}"#,
            r#"{"plugins":["other"]}"#,
            r#"{"mcp":{"oh-my-opencode-slim":{}}}"#,
            r#"{"plugins":"oh-my-opencode-slim"}"#,
            r#"{"plugins":["@acme/oh-my-opencode-slim"]}"#,
            r#"{"plugins":[{"package":"@acme/oh-my-opencode-slim"}]}"#,
            "not json",
        ] {
            assert!(
                !opencode_config_has_oh_my_opencode_slim(content),
                "{content}"
            );
        }
    }

    #[test]
    fn slim_plugin_config_rejects_malformed_jsonc_without_rewriting() {
        for content in [
            "{} /* unfinished",
            r#"{"maxSteps":1/* comment */2}"#,
            r#"{"maxSteps":{,}}"#,
            r#"{"maxSteps":[1,,]}"#,
        ] {
            let project = tempfile::tempdir().unwrap();
            let path = project.path().join("opencode.jsonc");
            std::fs::write(&path, content).unwrap();
            let error = ensure_oh_my_opencode_slim_config(project.path()).unwrap_err();
            assert!(error.message.contains("not valid JSON or JSONC"), "{error}");
            assert_eq!(std::fs::read_to_string(path).unwrap(), content);
        }
        assert!(
            parse_opencode_config(
                "{\r// comment\r\"note\":\"/* text */\",/* comment */\"steps\":1,\r}"
            )
            .is_some()
        );
    }

    #[test]
    fn slim_plugin_config_validates_every_existing_location_before_writing() {
        for invalid_name in OPENCODE_CONFIG_PATHS {
            let project = tempfile::tempdir().unwrap();
            std::fs::create_dir(project.path().join(".opencode")).unwrap();
            let root_path = project.path().join("opencode.jsonc");
            let root_content = r#"{"model":"test/model"}"#;
            std::fs::write(&root_path, root_content).unwrap();
            let invalid_path = project.path().join(invalid_name);
            let invalid_content = "{} /* unfinished";
            std::fs::write(&invalid_path, invalid_content).unwrap();
            let error = ensure_oh_my_opencode_slim_config(project.path()).unwrap_err();
            assert!(
                error.message.contains(&invalid_path.display().to_string()),
                "{error}"
            );
            assert_eq!(
                std::fs::read_to_string(&invalid_path).unwrap(),
                invalid_content
            );
            if invalid_path != root_path {
                assert_eq!(std::fs::read_to_string(root_path).unwrap(), root_content);
            }
        }
    }

    #[test]
    fn scoped_plugin_does_not_prevent_registering_unscoped_plugin() {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("opencode.jsonc");
        std::fs::write(&path, r#"{"plugins":["@acme/oh-my-opencode-slim"]}"#).unwrap();
        assert!(!has_oh_my_opencode_slim_marker(project.path()));
        ensure_oh_my_opencode_slim_config(project.path()).unwrap();
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(
            document["plugins"],
            serde_json::json!(["@acme/oh-my-opencode-slim", "oh-my-opencode-slim"])
        );
    }

    #[tokio::test]
    async fn adds_slim_plugin_to_existing_config_without_clobbering_settings() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join("openspec")).unwrap();
        std::fs::create_dir_all(project.join(".codegraph")).unwrap();
        std::fs::write(project.join("openspec/config.yaml"), "config\n").unwrap();
        std::fs::write(
            project.join(PROJECT_AGENTS_FILE),
            "# Project guidance\n\n<!-- CODEGRAPH_START -->\n<!-- CODEGRAPH_END -->\n",
        )
        .unwrap();
        install_agent_definitions(&project, false).unwrap();
        std::fs::write(
            project.join("opencode.jsonc"),
            r#"{
  // Keep this setting.
  "$schema": "https://opencode.ai/config.json",
  "model": "test/model",
  "plugins": ["existing-plugin",],
  "mcp": {
    "codegraph": {
      "type": "local",
      "command": ["codegraph", "serve", "--mcp"],
      "enabled": true,
    },
  },
}
"#,
        )
        .unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("tool.log");
        write_tool_scripts(&bin, &log, false);
        let fake = FakeOpencode::new(1, true, false);
        let base_url = spawn_fake_opencode(fake).await;
        let bootstrap = bootstrapper(&base_url, &bin);

        let report = bootstrap.ensure(&project).await.expect("plugin added");
        assert_eq!(report.performed, vec![BootstrapStep::OhMyOpencodeSlim]);
        assert!(project_is_bootstrapped(&project));
        let config = std::fs::read_to_string(project.join("opencode.jsonc")).unwrap();
        assert!(config.contains("existing-plugin"), "{config}");
        assert!(config.contains("oh-my-opencode-slim"), "{config}");
        assert!(config.contains("test/model"), "{config}");
        assert!(
            !std::fs::read_to_string(&log)
                .unwrap_or_default()
                .contains("codegraph:")
        );
        let second = bootstrap.ensure(&project).await.expect("idempotent");
        assert!(second.performed.is_empty(), "{second:?}");
    }

    #[tokio::test]
    async fn invalid_opencode_config_fails_the_slim_plugin_step() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(project.join("openspec")).unwrap();
        std::fs::create_dir_all(project.join(".codegraph")).unwrap();
        std::fs::write(project.join("openspec/config.yaml"), "config\n").unwrap();
        std::fs::write(
            project.join(PROJECT_AGENTS_FILE),
            "# Project guidance\n\n<!-- CODEGRAPH_START -->\n<!-- CODEGRAPH_END -->\n",
        )
        .unwrap();
        std::fs::write(project.join("opencode.json"), r#"{"mcp":{"codegraph":{}}}"#).unwrap();
        std::fs::write(
            project.join("opencode.jsonc"),
            r#"{
  "mcp": {"codegraph": {}},
  "plugins": ["unterminated
}
"#,
        )
        .unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("tool.log");
        write_tool_scripts(&bin, &log, false);
        let fake = FakeOpencode::new(1, true, false);
        let base_url = spawn_fake_opencode(fake).await;
        let bootstrap = bootstrapper(&base_url, &bin);

        let error = bootstrap
            .ensure(&project)
            .await
            .expect_err("invalid config");
        assert_eq!(error.step, BootstrapStep::OhMyOpencodeSlim);
        assert!(error.message.contains("not valid JSON or JSONC"), "{error}");
    }

    #[test]
    fn pending_creation_step_advances_through_every_bootstrap_marker() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("demo");
        std::fs::create_dir(&project).unwrap();
        let marker = root.path().join(pending_project_marker_name("demo"));
        assert_eq!(
            pending_project_marker_name("demo"),
            ".unicron-creation-pending-demo"
        );
        std::fs::write(&marker, "").unwrap();

        let step = |root: &Path| {
            let (name, step) = pending_project_creation(root).expect("pending project");
            assert_eq!(name, "demo");
            step
        };

        // No .git yet, even with the folder present: preparing.
        assert_eq!(step(root.path()), "preparing");

        std::fs::create_dir(project.join(".git")).unwrap();
        assert_eq!(step(root.path()), "openspec_init");

        std::fs::create_dir_all(project.join("openspec")).unwrap();
        std::fs::write(project.join("openspec/config.yaml"), "config\n").unwrap();
        assert_eq!(step(root.path()), "opencode_init");

        // Whitespace-only AGENTS.md does not count as the agent marker.
        std::fs::write(project.join(PROJECT_AGENTS_FILE), "  \n").unwrap();
        assert_eq!(step(root.path()), "opencode_init");

        std::fs::write(project.join(PROJECT_AGENTS_FILE), "# Project guidance\n").unwrap();
        assert_eq!(step(root.path()), "role_agents");
        install_agent_definitions(&project, false).unwrap();
        assert_eq!(step(root.path()), "codegraph_index");

        std::fs::create_dir_all(project.join(".codegraph")).unwrap();
        assert_eq!(step(root.path()), "codegraph_index");
        std::fs::write(&marker, PENDING_INDEX_COMPLETE).unwrap();
        assert_eq!(step(root.path()), "codegraph_setup");

        // MCP config alone still lacks the AGENTS.md CodeGraph block.
        std::fs::write(
            project.join("opencode.json"),
            r#"{"mcp":{"codegraph":{"type":"local"}}}"#,
        )
        .unwrap();
        assert_eq!(step(root.path()), "codegraph_setup");

        // The AGENTS.md block completes CodeGraph setup.
        std::fs::write(
            project.join(PROJECT_AGENTS_FILE),
            "# Project guidance\n\n<!-- CODEGRAPH_START -->\n<!-- CODEGRAPH_END -->\n",
        )
        .unwrap();
        assert_eq!(step(root.path()), "oh_my_opencode_slim");

        // The AGENTS.md block alone still lacks the MCP config.
        std::fs::remove_file(project.join("opencode.json")).unwrap();
        assert_eq!(step(root.path()), "codegraph_setup");

        std::fs::write(
            project.join("opencode.json"),
            r#"{"mcp":{"codegraph":{"type":"local"}}}"#,
        )
        .unwrap();
        assert_eq!(step(root.path()), "oh_my_opencode_slim");

        std::fs::write(
            project.join("opencode.json"),
            r#"{"mcp":{"codegraph":{"type":"local"}},"plugins":["oh-my-opencode-slim"]}"#,
        )
        .unwrap();
        assert_eq!(step(root.path()), "finalizing");

        std::fs::remove_file(&marker).unwrap();
        assert!(pending_project_creation(root.path()).is_none());
    }

    #[test]
    fn pending_creation_scan_ignores_directories_symlinks_and_absent_roots() {
        let root = tempfile::tempdir().unwrap();
        assert!(pending_project_creation(root.path()).is_none());
        assert!(pending_project_creation(&root.path().join("missing")).is_none());

        // A directory using the marker name is not a pending marker file.
        let marker_dir = root.path().join(pending_project_marker_name("dir"));
        std::fs::create_dir(&marker_dir).unwrap();
        assert!(pending_project_creation(root.path()).is_none());

        // A symlink to a regular file is also rejected by symlink_metadata.
        let target = root.path().join("target");
        std::fs::write(&target, "").unwrap();
        let marker_link = root.path().join(pending_project_marker_name("link"));
        std::os::unix::fs::symlink(&target, &marker_link).unwrap();
        assert!(pending_project_creation(root.path()).is_none());

        let real_marker = root.path().join(pending_project_marker_name("solo"));
        std::fs::write(&real_marker, "").unwrap();
        std::fs::create_dir(root.path().join("solo")).unwrap();
        assert_eq!(
            pending_project_creation(root.path()),
            Some(("solo".to_string(), "preparing"))
        );
    }

    #[test]
    fn pending_creation_prefers_the_most_recently_written_marker() {
        let root = tempfile::tempdir().unwrap();
        let old_marker = root.path().join(pending_project_marker_name("alpha"));
        let new_marker = root.path().join(pending_project_marker_name("zeta"));
        std::fs::create_dir(root.path().join("alpha")).unwrap();
        std::fs::create_dir(root.path().join("zeta")).unwrap();
        std::fs::write(&old_marker, "").unwrap();
        std::fs::write(&new_marker, "").unwrap();
        let base = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .write(true)
            .open(&old_marker)
            .unwrap()
            .set_modified(base)
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&new_marker)
            .unwrap()
            .set_modified(base + Duration::from_secs(60))
            .unwrap();
        assert_eq!(
            pending_project_creation(root.path()),
            Some(("zeta".to_string(), "preparing"))
        );
    }
}
