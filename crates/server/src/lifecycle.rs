//! Post-Done project lifecycle finalizer (harden-factory-run-quality D3): once
//! a verifier's completed step satisfies every Definition-of-Done input except
//! the lifecycle report, the orchestrator's [`ProjectLifecycle`] port calls
//! [`SystemProjectLifecycle::finalize_done`] against the ticket's project root.
//!
//! The lifecycle is idempotent and runs these steps in order:
//!
//! 1. Cleanup: remove only verified ELF core dumps (`core`, `core.*`, ELF type
//!    `ET_CORE`) under the project root, skipping `.git`, `.unicron`,
//!    `node_modules`, `target`, and `openspec/` (proof/evidence artifacts are
//!    never touched).
//! 2. Archive/sync: run `openspec archive <change-id> --yes --json` in the
//!    project root with a timeout unless an archived change directory matching
//!    `openspec/changes/archive/YYYY-MM-DD-<change-id>` already exists, then
//!    verify the archive directory and validate that each archived delta's
//!    canonical spec contains the delta's ADDED/MODIFIED requirements,
//!    excludes REMOVED requirements, and handles RENAMED requirements.
//!    Spec-free changes are allowed. 2b. Reconcile archived outputs: rewrite
//!    change-local active paths in archived/repository text artifacts to the
//!    archive path, label archived verification plans as planning snapshots,
//!    replace placeholder synced-spec purposes, and ensure non-empty project
//!    context in `openspec/config.yaml`.
//! 3. All project Lean proofs: discover every active and dated archived change
//!    carrying `intent-proof.json` or `proofs/IntentProofs.lean` and verify
//!    each through the isolated verifier (collecting every failure before
//!    failing the lifecycle).
//! 4. CodeGraph refresh: run `codegraph sync` when `.codegraph/` exists,
//!    otherwise `codegraph init --yes`.
//! 5. Guidance refresh: run OpenCode `/init` against the project root,
//!    normalize any generated `## Repo state` section to remove volatile git
//!    claims, then update the managed block in `AGENTS.md`
//!    (`<!-- unicron:lifecycle:start -->` … `<!-- unicron:lifecycle:end -->`)
//!    with `- <change-id>: <title>`, preserving human content outside the block
//!    and existing bullet entries inside it.
//! 6. Commit: verify the project root is a git work tree, ensure the project
//!    memory exclusion, refuse any tracked `.unicron/memory` or
//!    `.unicron/bestpractices` path, stage all changes except `.unicron/**`,
//!    commit with the explicit Unicron
//!    identity and message `unicron: complete <change-id>`, and capture the
//!    branch and commit sha. Nothing-to-commit is a successful no-op.
//!
//! Operational failures are returned as a failed [`LifecycleReport`] (rather
//! than an `Err`) so the caller records a refused lifecycle with its reason;
//! the orchestrator converts an `Err` to the same failed-report shape.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::io::AsyncReadExt;
use unicron_core::openspec_fs::{
    rebase_change_path, resolve_change_dir_for_artifact, resolve_intent_proof_dir,
};
use unicron_core::{
    IntentProofManifest, IntentProofResult, LifecycleReport, Ticket, is_repo_relative_path,
    proof_change_ids_on_disk, sha256_bytes,
};
use unicron_opencode_client::{ModelRef, OpenCodeClient};
use unicron_orchestrator::runner::{ProjectLifecycle, verify_intent_proof_over_socket};

use crate::bootstrap::{DEFAULT_BOOTSTRAP_TIMEOUT, run_opencode_init_session};

/// Default timeout for each lifecycle tool command (`git`, `openspec`,
/// `codegraph`), matching the bootstrap command timeout.
pub const DEFAULT_LIFECYCLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Opening marker of the managed implemented-changes block in project
/// `AGENTS.md`.
pub const LIFECYCLE_BLOCK_START: &str = "<!-- unicron:lifecycle:start -->";
/// Closing marker of the managed implemented-changes block in project
/// `AGENTS.md`.
pub const LIFECYCLE_BLOCK_END: &str = "<!-- unicron:lifecycle:end -->";

/// Cap on captured command output included in an error message.
const OUTPUT_EXCERPT_LIMIT: usize = 2000;

/// Directory names never walked by the core-dump cleanup. `openspec/` holds
/// proof and evidence artifacts that must never be deleted; `.unicron/` is
/// Unicron's internal project state (project memory).
const CLEANUP_SKIP_DIRS: [&str; 5] = [".git", ".unicron", "node_modules", "target", "openspec"];

/// Runs an OpenCode `/init` turn that updates the project's `AGENTS.md`.
/// Production uses the configured OpenCode client and default model; tests
/// inject a deterministic fake.
pub trait GuidanceInitializer: Send + Sync {
    fn initialize<'a>(
        &'a self,
        project: &'a Path,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<(), String>>;
}

/// Verifies one change's Lean intent proof against the project root.
/// Production talks to the isolated verifier worker over its private Unix
/// socket; tests inject deterministic results.
pub trait ProjectProofVerifier: Send + Sync {
    fn verify(&self, project_root: &Path, change_id: &str) -> IntentProofResult;
}

#[derive(Clone)]
struct OpenCodeGuidanceInitializer {
    client: OpenCodeClient,
    model: ModelRef,
}

impl GuidanceInitializer for OpenCodeGuidanceInitializer {
    fn initialize<'a>(
        &'a self,
        project: &'a Path,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            run_opencode_init_session(&self.client, &self.model, project, timeout, "lifecycle")
                .await
        })
    }
}

struct SocketProofVerifier {
    socket: PathBuf,
}

impl ProjectProofVerifier for SocketProofVerifier {
    fn verify(&self, project_root: &Path, change_id: &str) -> IntentProofResult {
        verify_intent_proof_over_socket(&self.socket, project_root, change_id)
    }
}

const PROOF_FINGERPRINT_VERSION: &str = "unicron-proof-fingerprint-v1";

fn read_proof_fingerprint_file(project_root: &Path, relative: &str) -> Option<Vec<u8>> {
    if !is_repo_relative_path(relative) {
        return None;
    }
    std::fs::read(project_root.join(relative)).ok()
}

fn push_proof_fingerprint_component(material: &mut Vec<u8>, label: &str, bytes: Option<&[u8]>) {
    material.extend_from_slice(label.as_bytes());
    material.push(0);
    match bytes {
        Some(bytes) => {
            material.extend_from_slice(b"present:");
            material.extend_from_slice(sha256_bytes(bytes).as_bytes());
        }
        None => material.extend_from_slice(b"missing"),
    }
    material.push(b'\n');
}

/// SHA-256 fingerprint of the inputs that determine one change's proof
/// verification outcome: the manifest, proof module, proposal, recorded test
/// results, and every claimed artifact's content. Paths are omitted from the
/// hash so archiving a change does not spuriously invalidate a verified cache
/// entry when the content is unchanged.
fn proof_fingerprint(project_root: &Path, change_id: &str) -> String {
    let mut material = Vec::new();
    material.extend_from_slice(PROOF_FINGERPRINT_VERSION.as_bytes());
    material.push(b'\n');
    material.extend_from_slice(format!("change:{change_id}\n").as_bytes());
    let proof_dir = match resolve_intent_proof_dir(project_root, change_id) {
        Ok(dir) => dir,
        Err(error) => {
            material.extend_from_slice(format!("proof-dir-error:{error}\n").as_bytes());
            return sha256_bytes(&material);
        }
    };
    let Some(proof_dir) = proof_dir else {
        material.extend_from_slice(b"proof-dir:missing\n");
        return sha256_bytes(&material);
    };
    let path_in = |dir: &Path, name: &str| dir.join(name).to_string_lossy().replace('\\', "/");
    let manifest_relative = path_in(&proof_dir, "intent-proof.json");
    let manifest_bytes = read_proof_fingerprint_file(project_root, &manifest_relative);
    push_proof_fingerprint_component(&mut material, "manifest", manifest_bytes.as_deref());
    let proof_relative = path_in(&proof_dir, "proofs/IntentProofs.lean");
    let proof_bytes = read_proof_fingerprint_file(project_root, &proof_relative);
    push_proof_fingerprint_component(&mut material, "proof", proof_bytes.as_deref());
    let proposal_relative = rebase_change_path(
        change_id,
        &proof_dir,
        &format!("openspec/changes/{change_id}/proposal.md"),
    );
    let proposal_bytes = read_proof_fingerprint_file(project_root, &proposal_relative);
    push_proof_fingerprint_component(&mut material, "proposal", proposal_bytes.as_deref());
    let test_results_relative =
        match resolve_change_dir_for_artifact(project_root, change_id, "test-results.json") {
            Ok(Some(dir)) => Some(path_in(&dir, "test-results.json")),
            Ok(None) | Err(_) => None,
        };
    let test_results_bytes = test_results_relative
        .as_deref()
        .and_then(|relative| read_proof_fingerprint_file(project_root, relative));
    push_proof_fingerprint_component(&mut material, "test-results", test_results_bytes.as_deref());

    let mut artifact_inputs: Vec<(String, String)> = Vec::new();
    if let Some(bytes) = manifest_bytes.as_deref()
        && let Ok(manifest) = serde_json::from_slice::<IntentProofManifest>(bytes)
    {
        let mut seen = BTreeSet::new();
        for claim in &manifest.claims {
            for artifact in &claim.artifacts {
                if !seen.insert(artifact.path.clone()) {
                    continue;
                }
                let resolved = rebase_change_path(change_id, &proof_dir, &artifact.path);
                let digest = read_proof_fingerprint_file(project_root, &resolved)
                    .map(|bytes| sha256_bytes(&bytes))
                    .unwrap_or_else(|| "missing".to_string());
                artifact_inputs.push((artifact.path.clone(), digest));
            }
        }
    }
    artifact_inputs.sort();
    for (path, digest) in artifact_inputs {
        material.extend_from_slice(format!("artifact:{path}:{digest}\n").as_bytes());
    }
    sha256_bytes(&material)
}

#[derive(Clone)]
struct CachedProof {
    fingerprint: String,
    result: IntentProofResult,
}

/// Production lifecycle finalizer: invokes the installed `git`, `openspec`,
/// and `codegraph` binaries with configurable paths and timeout, verifies all
/// project Lean proofs through the isolated verifier socket, and refreshes
/// `AGENTS.md` with OpenCode `/init`. Tests inject fake scripts and seams.
#[derive(Clone)]
pub struct SystemProjectLifecycle {
    git_bin: String,
    openspec_bin: String,
    codegraph_bin: String,
    command_timeout: Duration,
    opencode_timeout: Duration,
    guidance_initializer: Option<Arc<dyn GuidanceInitializer>>,
    proof_verifier: Option<Arc<dyn ProjectProofVerifier>>,
    proof_cache: Arc<Mutex<HashMap<String, CachedProof>>>,
}

impl fmt::Debug for SystemProjectLifecycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemProjectLifecycle")
            .field("git_bin", &self.git_bin)
            .field("openspec_bin", &self.openspec_bin)
            .field("codegraph_bin", &self.codegraph_bin)
            .field("command_timeout", &self.command_timeout)
            .field("opencode_timeout", &self.opencode_timeout)
            .field(
                "guidance_initializer",
                &self
                    .guidance_initializer
                    .as_ref()
                    .map(|_| "GuidanceInitializer"),
            )
            .field(
                "proof_verifier",
                &self.proof_verifier.as_ref().map(|_| "ProjectProofVerifier"),
            )
            .finish()
    }
}

impl SystemProjectLifecycle {
    /// Build with the default tool names (`git`, `openspec`, `codegraph` on
    /// PATH) and timeout. OpenCode `/init` and proof verification must be
    /// configured before `finalize_done` can succeed.
    pub fn new() -> Self {
        Self {
            git_bin: "git".to_string(),
            openspec_bin: "openspec".to_string(),
            codegraph_bin: "codegraph".to_string(),
            command_timeout: DEFAULT_LIFECYCLE_TIMEOUT,
            opencode_timeout: DEFAULT_BOOTSTRAP_TIMEOUT,
            guidance_initializer: None,
            proof_verifier: None,
            proof_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Build from configuration (the lifecycle uses the default
    /// `git`/`openspec`/`codegraph` binaries on `PATH`, matching project
    /// bootstrap).
    pub fn from_config(_config: &unicron_config::Config) -> Self {
        Self::new()
    }

    /// Override the command timeout (used by tests).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.command_timeout = timeout;
        self
    }

    /// Alias of [`Self::with_timeout`] matching the bootstrap builder naming.
    pub fn with_timeouts(self, timeout: Duration) -> Self {
        self.with_timeout(timeout)
    }

    /// Override the command timeout and OpenCode `/init` timeout.
    pub fn with_command_and_opencode_timeouts(
        mut self,
        command: Duration,
        opencode: Duration,
    ) -> Self {
        self.command_timeout = command;
        self.opencode_timeout = opencode;
        self
    }

    /// Override the tool binaries (used by tests and custom installs).
    pub fn with_binaries(mut self, git: impl Into<String>, openspec: impl Into<String>) -> Self {
        self.git_bin = git.into();
        self.openspec_bin = openspec.into();
        self
    }

    /// Override the CodeGraph binary (used by tests and custom installs).
    pub fn with_codegraph_binary(mut self, codegraph: impl Into<String>) -> Self {
        self.codegraph_bin = codegraph.into();
        self
    }

    /// Configure the production OpenCode `/init` guidance initializer for the
    /// instance default model.
    pub fn with_opencode_init(mut self, client: OpenCodeClient, model: ModelRef) -> Self {
        self.guidance_initializer = Some(Arc::new(OpenCodeGuidanceInitializer { client, model }));
        self
    }

    /// Inject a guidance initializer (used by tests).
    pub fn with_guidance_initializer(mut self, initializer: Arc<dyn GuidanceInitializer>) -> Self {
        self.guidance_initializer = Some(initializer);
        self
    }

    /// Verify project proofs through the isolated verifier worker's socket.
    pub fn with_proof_verifier_socket(mut self, socket: impl Into<PathBuf>) -> Self {
        self.proof_verifier = Some(Arc::new(SocketProofVerifier {
            socket: socket.into(),
        }));
        self
    }

    /// Inject a proof verifier (used by tests).
    pub fn with_proof_verifier(mut self, verifier: Arc<dyn ProjectProofVerifier>) -> Self {
        self.proof_verifier = Some(verifier);
        self
    }

    async fn run_command(
        &self,
        program: &str,
        args: &[&str],
        project_root: &Path,
    ) -> Result<std::process::Output, String> {
        let mut command = tokio::process::Command::new(program);
        command
            .current_dir(project_root)
            .args(args)
            .kill_on_drop(true);
        for variable in unicron_config::opencode::HUMAN_CREDENTIAL_ENV_VARS {
            command.env_remove(variable);
        }
        let display = format!("`{program} {}`", args.join(" "));
        match tokio::time::timeout(self.command_timeout, command.output()).await {
            Err(_) => Err(format!(
                "{display} timed out after {}s",
                self.command_timeout.as_secs()
            )),
            Ok(Err(error)) => Err(format!("failed to start {display}: {error}")),
            Ok(Ok(output)) => Ok(output),
        }
    }

    async fn git_value(&self, project_root: &Path, args: &[&str]) -> Result<String, String> {
        let output = self.run_command(&self.git_bin, args, project_root).await?;
        if !output.status.success() {
            return Err(command_failure(&self.git_bin, args, &output));
        }
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if value.is_empty() {
            return Err(format!(
                "`{} {}` produced no output",
                self.git_bin,
                args.join(" ")
            ));
        }
        Ok(value)
    }

    async fn verify_project_proofs(
        &self,
        project_root: &Path,
        linked_change_id: &str,
        report: &mut LifecycleReport,
    ) -> Result<(), String> {
        let discovered = proof_change_ids_on_disk(project_root).map_err(|error| {
            format!(
                "discovering project Lean intent proofs for linked change `{linked_change_id}` failed: {error}"
            )
        })?;
        let mut change_ids: BTreeSet<String> = discovered.into_iter().collect();
        // The ticket's linked change proof is mandatory even when no proof
        // artifacts were discovered on disk: the verifier reports the missing
        // manifest (or other verification failure) naming the linked change.
        change_ids.insert(linked_change_id.to_string());
        let mut linked_failures = Vec::new();
        for change_id in change_ids {
            let root = project_root.to_path_buf();
            let id = change_id.clone();
            let verifier = self.proof_verifier.as_ref().map(Arc::clone);
            let cache = Arc::clone(&self.proof_cache);
            let result = tokio::task::spawn_blocking(move || {
                let fingerprint = proof_fingerprint(&root, &id);
                {
                    let guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
                    if let Some(entry) = guard.get(&id)
                        && entry.fingerprint == fingerprint
                    {
                        return entry.result.clone();
                    }
                }
                let result = match verifier {
                    Some(verifier) => verifier.verify(&root, &id),
                    None => IntentProofResult::failed(
                        &id,
                        "isolated intent proof verifier is not configured",
                    ),
                };
                {
                    let mut guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
                    guard.insert(
                        id,
                        CachedProof {
                            fingerprint,
                            result: result.clone(),
                        },
                    );
                }
                result
            })
            .await
            .unwrap_or_else(|error| {
                IntentProofResult::failed(
                    &change_id,
                    format!("intent proof verifier worker failed: {error}"),
                )
            });
            if result.verified {
                report.proofs_verified.push(change_id);
            } else {
                let reason = result
                    .error
                    .unwrap_or_else(|| "proof verification failed".to_string());
                let failure = format!("{change_id}: {reason}");
                if change_id == linked_change_id {
                    linked_failures.push(failure);
                } else {
                    report.proof_failures.push(failure);
                }
            }
        }
        if linked_failures.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "project Lean intent proof verification failed: {}",
                linked_failures.join("; ")
            ))
        }
    }

    async fn update_codegraph(
        &self,
        project_root: &Path,
        report: &mut LifecycleReport,
    ) -> Result<(), String> {
        let index_dir = project_root.join(".codegraph");
        let index_exists = tokio::fs::metadata(&index_dir)
            .await
            .is_ok_and(|metadata| metadata.is_dir());
        let args: &[&str] = if index_exists {
            &["sync"]
        } else {
            &["init", "--yes"]
        };
        let output = self
            .run_command(&self.codegraph_bin, args, project_root)
            .await
            .map_err(|error| format!("updating the CodeGraph index failed: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "updating the CodeGraph index failed: {}",
                command_failure(&self.codegraph_bin, args, &output)
            ));
        }
        report.codegraph_updated = true;
        Ok(())
    }

    async fn update_guidance(
        &self,
        project_root: &Path,
        change_id: &str,
        title: &str,
    ) -> Result<bool, String> {
        let agents_path = project_root.join("AGENTS.md");
        let before = match tokio::fs::read_to_string(&agents_path).await {
            Ok(content) => Some(content),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(format!("reading `{}`: {error}", agents_path.display()));
            }
        };
        let previous_entries = extract_block_entries(before.as_deref())?;

        let Some(initializer) = self.guidance_initializer.as_ref() else {
            return Err("OpenCode `/init` guidance initializer is not configured".to_string());
        };
        initializer
            .initialize(project_root, self.opencode_timeout)
            .await
            .map_err(|error| format!("OpenCode `/init` failed: {error}"))?;

        let after = match tokio::fs::read_to_string(&agents_path).await {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!(
                    "OpenCode `/init` finished but `{}` is missing",
                    agents_path.display()
                ));
            }
            Err(error) => {
                return Err(format!(
                    "reading `{}` after OpenCode `/init`: {error}",
                    agents_path.display()
                ));
            }
        };
        let after = normalize_repo_state_guidance(&after);
        let title = title.replace(['\n', '\r'], " ");
        let bullet = format!("- {change_id}: {title}");
        let updated = merge_guidance_content(after, &previous_entries, change_id, &bullet)?;
        let changed = before.as_deref() != Some(updated.as_str());
        if changed {
            tokio::fs::write(&agents_path, &updated)
                .await
                .map_err(|error| format!("writing `{}`: {error}", agents_path.display()))?;
        }
        Ok(changed)
    }

    /// Deterministic baseline commit for a ticket's changes: the parent of the
    /// earliest `unicron: checkpoint <change-id>` or
    /// `unicron: complete <change-id>` commit, falling back to the repository
    /// HEAD captured before the lifecycle commit when no matching commit
    /// exists.
    async fn resolve_base_commit_sha(
        &self,
        project_root: &Path,
        change_id: &str,
        pre_commit_head: Option<&str>,
    ) -> Option<String> {
        let checkpoint = format!("unicron: checkpoint {change_id}");
        let complete = format!("unicron: complete {change_id}");
        let log_args = ["log", "--format=%H%x09%s"];
        if let Ok(output) = self
            .run_command(&self.git_bin, &log_args, project_root)
            .await
            && output.status.success()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let mut earliest: Option<String> = None;
            for line in stdout.lines() {
                let Some((sha, subject)) = line.split_once('\t') else {
                    continue;
                };
                let subject = subject.trim();
                if subject == checkpoint || subject == complete {
                    earliest = Some(sha.trim().to_string());
                }
            }
            if let Some(sha) = earliest {
                let parent_spec = format!("{sha}^");
                if let Ok(parent) = self
                    .git_value(project_root, &["rev-parse", &parent_spec])
                    .await
                {
                    return Some(parent);
                }
                // The earliest matching commit is the root commit (no
                // parent). Keep idempotent retries deterministic instead of
                // treating that commit as its own baseline.
                if pre_commit_head.is_some_and(|head| head != sha) {
                    return pre_commit_head.map(str::to_string);
                }
                return None;
            }
        }
        pre_commit_head.map(str::to_string)
    }

    /// Stages all project changes except `.unicron/**`, refuses tracked or
    /// staged `.unicron` internal state paths, and commits with `message` under
    /// the explicit Unicron identity. Returns whether a commit was created; a
    /// clean tree is a successful no-op. When `report` is provided, records
    /// commit status/branch/sha/base sha for the post-Done lifecycle report.
    async fn commit_project_changes(
        &self,
        project_root: &Path,
        message: &str,
        mut report: Option<&mut LifecycleReport>,
    ) -> Result<bool, String> {
        let pre_commit_head = if report.is_some() {
            self.git_value(project_root, &["rev-parse", "HEAD"])
                .await
                .ok()
        } else {
            None
        };
        let repo_args = ["rev-parse", "--is-inside-work-tree"];
        let output = self
            .run_command(&self.git_bin, &repo_args, project_root)
            .await
            .map_err(|error| format!("verifying the git repository failed: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "project `{}` is not a git repository: {}",
                project_root.display(),
                command_failure(&self.git_bin, &repo_args, &output)
            ));
        }
        let inside = String::from_utf8_lossy(&output.stdout);
        if inside.trim() != "true" {
            return Err(format!(
                "project `{}` is not inside a git work tree (git reported `{}`)",
                project_root.display(),
                inside.trim()
            ));
        }

        unicron_config::ensure_project_memory_git_exclude(project_root)
            .map_err(|error| format!("ensuring project memory git exclusion failed: {error}"))?;

        let tracked_paths = [".unicron"];
        let mut tracked_args = vec!["ls-files", "--"];
        tracked_args.extend(tracked_paths);
        let output = self
            .run_command(&self.git_bin, &tracked_args, project_root)
            .await
            .map_err(|error| {
                format!("checking tracked project internal .unicron state failed: {error}")
            })?;
        if !output.status.success() {
            return Err(format!(
                "checking tracked project internal .unicron state failed: {}",
                command_failure(&self.git_bin, &tracked_args, &output)
            ));
        }
        let tracked = String::from_utf8_lossy(&output.stdout);
        let tracked: Vec<&str> = tracked
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if !tracked.is_empty() {
            return Err(format!(
                "project internal .unicron state is tracked or staged in git and must not be committed: {}",
                tracked.join(", ")
            ));
        }

        // Exclude `.unicron` internal state (project memory lives under
        // `.unicron/memory/`); excluding the ignored child directory directly
        // makes `git add` refuse the ignored paths, while excluding the
        // internal tree by glob stages every project change without it.
        let add_args = ["add", "-A", "--", ".", ":(exclude).unicron/**"];
        let output = self
            .run_command(&self.git_bin, &add_args, project_root)
            .await
            .map_err(|error| format!("staging repository changes failed: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "staging repository changes failed: {}",
                command_failure(&self.git_bin, &add_args, &output)
            ));
        }

        let staged_paths = [".unicron"];
        let mut staged_memory_args = vec!["diff", "--cached", "--name-only", "--"];
        staged_memory_args.extend(staged_paths);
        let output = self
            .run_command(&self.git_bin, &staged_memory_args, project_root)
            .await
            .map_err(|error| {
                format!("checking staged project internal .unicron state failed: {error}")
            })?;
        if !output.status.success() {
            return Err(format!(
                "checking staged project internal .unicron state failed: {}",
                command_failure(&self.git_bin, &staged_memory_args, &output)
            ));
        }
        let staged_memory = String::from_utf8_lossy(&output.stdout);
        let staged_memory: Vec<&str> = staged_memory
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if !staged_memory.is_empty() {
            return Err(format!(
                "project internal .unicron state was staged for commit: {}",
                staged_memory.join(", ")
            ));
        }

        let diff_args = ["diff", "--cached", "--quiet"];
        let output = self
            .run_command(&self.git_bin, &diff_args, project_root)
            .await
            .map_err(|error| format!("checking staged repository changes failed: {error}"))?;
        match output.status.code() {
            Some(0) => {
                // Nothing staged: a successful no-op, still recording the
                // current branch and HEAD when the repository has them.
                if let Some(report) = report.as_deref_mut() {
                    report.committed = false;
                    report.branch = self
                        .git_value(project_root, &["rev-parse", "--abbrev-ref", "HEAD"])
                        .await
                        .ok();
                    report.commit_sha = self
                        .git_value(project_root, &["rev-parse", "HEAD"])
                        .await
                        .ok();
                    let change_id = report.change_id.clone();
                    report.base_commit_sha = self
                        .resolve_base_commit_sha(
                            project_root,
                            &change_id,
                            pre_commit_head.as_deref(),
                        )
                        .await;
                }
                return Ok(false);
            }
            Some(1) => {}
            _ => {
                return Err(format!(
                    "checking staged repository changes failed: {}",
                    command_failure(&self.git_bin, &diff_args, &output)
                ));
            }
        }

        let commit_args = [
            "-c",
            "user.name=Unicron",
            "-c",
            "user.email=unicron@localhost",
            "commit",
            "-m",
            message,
        ];
        let output = self
            .run_command(&self.git_bin, &commit_args, project_root)
            .await
            .map_err(|error| format!("committing repository changes failed: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "committing repository changes failed: {}",
                command_failure(&self.git_bin, &commit_args, &output)
            ));
        }

        if let Some(report) = report {
            report.committed = true;
            report.branch = Some(
                self.git_value(project_root, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .await
                    .map_err(|error| format!("reading the current git branch failed: {error}"))?,
            );
            report.commit_sha = Some(
                self.git_value(project_root, &["rev-parse", "HEAD"])
                    .await
                    .map_err(|error| format!("reading the current git commit failed: {error}"))?,
            );
            let change_id = report.change_id.clone();
            report.base_commit_sha = self
                .resolve_base_commit_sha(project_root, &change_id, pre_commit_head.as_deref())
                .await;
        }
        Ok(true)
    }

    /// Final lifecycle commit: message `unicron: complete <change-id>` with
    /// the report fields updated for the Definition of Done.
    async fn commit_project(
        &self,
        project_root: &Path,
        change_id: &str,
        report: &mut LifecycleReport,
    ) -> Result<(), String> {
        let message = format!("unicron: complete {change_id}");
        self.commit_project_changes(project_root, &message, Some(report))
            .await
            .map(|_| ())
    }
}

const REPO_STATE_NORMALIZED_SENTENCE: &str = "Git is authoritative for commit hashes, branch names, and working-tree status; do not duplicate volatile git state in this file.";

async fn reconcile_archived_outputs(project_root: &Path, archive_path: &str) -> Result<(), String> {
    rewrite_archived_change_references(project_root)
        .await
        .map_err(|error| format!("rebasing archived change references failed: {error}"))?;
    annotate_archived_verification_plan(project_root, archive_path)
        .await
        .map_err(|error| format!("labelling archived verification plan failed: {error}"))?;
    repair_spec_purposes(project_root)
        .await
        .map_err(|error| format!("repairing specification purposes failed: {error}"))?;
    ensure_project_config_context(project_root)
        .await
        .map_err(|error| format!("ensuring openspec project context failed: {error}"))?;
    Ok(())
}

fn is_reference_rewrite_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "md" | "json" | "yaml" | "yml" | "txt"
            )
        })
}

fn rewrite_change_path_text(
    content: &str,
    active_base: &str,
    archive_base: &str,
) -> (String, usize) {
    let mut rendered = String::with_capacity(content.len());
    let mut rest = content;
    let mut replacements = 0usize;
    while let Some(index) = rest.find(active_base) {
        let after = &rest[index + active_base.len()..];
        let boundary = after.chars().next().is_none_or(|character| {
            !(character.is_ascii_alphanumeric() || character == '-' || character == '_')
        });
        if boundary {
            rendered.push_str(&rest[..index]);
            rendered.push_str(archive_base);
            replacements += 1;
            rest = after;
        } else {
            let keep = index + active_base.len();
            rendered.push_str(&rest[..keep]);
            rest = &rest[keep..];
        }
    }
    rendered.push_str(rest);
    (rendered, replacements)
}

fn dated_archive_change_id(name: &str) -> Option<&str> {
    let bytes = name.as_bytes();
    if bytes.len() <= 11
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'-'
        || !bytes[..4].iter().all(|byte| byte.is_ascii_digit())
        || !bytes[5..7].iter().all(|byte| byte.is_ascii_digit())
        || !bytes[8..10].iter().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let change_id = &name[11..];
    (!change_id.is_empty() && !change_id.contains(['/', '\\'])).then_some(change_id)
}

async fn archived_change_path_mappings(
    project_root: &Path,
) -> Result<Vec<(String, String)>, String> {
    let archive_dir = project_root
        .join("openspec")
        .join("changes")
        .join("archive");
    let mut entries = match tokio::fs::read_dir(&archive_dir).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!("reading `{}`: {error}", archive_dir.display()));
        }
    };
    let mut mappings = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|error| format!("reading `{}`: {error}", archive_dir.display()))?
    {
        let file_type = entry
            .file_type()
            .await
            .map_err(|error| format!("reading `{}`: {error}", entry.path().display()))?;
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(change_id) = dated_archive_change_id(&name) else {
            continue;
        };
        mappings.push((
            format!("openspec/changes/{change_id}"),
            format!("openspec/changes/archive/{name}"),
        ));
    }
    mappings.sort_by_key(|mapping| std::cmp::Reverse(mapping.0.len()));
    Ok(mappings)
}

fn rewrite_all_change_paths(content: &str, mappings: &[(String, String)]) -> (String, usize) {
    let mut rendered = content.to_string();
    let mut replacements = 0usize;
    for (active_base, archive_base) in mappings {
        let (next, count) = rewrite_change_path_text(&rendered, active_base, archive_base);
        rendered = next;
        replacements += count;
    }
    (rendered, replacements)
}

async fn rewrite_archived_change_references(project_root: &Path) -> Result<usize, String> {
    let mappings = archived_change_path_mappings(project_root).await?;
    if mappings.is_empty() {
        return Ok(0);
    }
    let mut stack = vec![project_root.to_path_buf()];
    let mut changed_files = 0usize;
    while let Some(directory) = stack.pop() {
        let mut entries = match tokio::fs::read_dir(&directory).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!("reading `{}`: {error}", directory.display()));
            }
        };
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| format!("reading `{}`: {error}", directory.display()))?
        {
            let file_type = entry
                .file_type()
                .await
                .map_err(|error| format!("reading `{}`: {error}", entry.path().display()))?;
            let path = entry.path();
            if file_type.is_dir() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if matches!(
                    name.as_ref(),
                    ".git" | ".unicron" | "node_modules" | "target" | ".codegraph" | ".opencode"
                ) {
                    continue;
                }
                stack.push(path);
            } else if file_type.is_file() && is_reference_rewrite_file(&path) {
                let metadata = tokio::fs::metadata(&path)
                    .await
                    .map_err(|error| format!("reading `{}`: {error}", path.display()))?;
                if metadata.len() > 2 * 1024 * 1024 {
                    continue;
                }
                let Ok(content) = tokio::fs::read_to_string(&path).await else {
                    continue;
                };
                let (updated, replacements) = rewrite_all_change_paths(&content, &mappings);
                if replacements > 0 {
                    tokio::fs::write(&path, updated)
                        .await
                        .map_err(|error| format!("writing `{}`: {error}", path.display()))?;
                    changed_files += 1;
                }
            }
        }
    }
    Ok(changed_files)
}

async fn annotate_archived_verification_plan(
    project_root: &Path,
    archive_path: &str,
) -> Result<(), String> {
    let archive_dir = project_root.join(archive_path);
    let plan_path = archive_dir.join("verification-plan.json");
    let raw = match tokio::fs::read_to_string(&plan_path).await {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("reading `{}`: {error}", plan_path.display())),
    };
    let mut value: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|error| format!("parsing `{}` as JSON failed: {error}", plan_path.display()))?;
    let Some(object) = value.as_object_mut() else {
        return Err(format!("`{}` is not a JSON object", plan_path.display()));
    };
    object.insert(
        "planning_snapshot".to_string(),
        serde_json::Value::Bool(true),
    );
    if tokio::fs::metadata(archive_dir.join("test-results.json"))
        .await
        .is_ok()
    {
        object.insert(
            "final_results_ref".to_string(),
            serde_json::Value::String(format!(
                "{}/test-results.json",
                archive_path.trim_end_matches('/')
            )),
        );
    }
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|error| format!("serializing `{}`: {error}", plan_path.display()))?;
    rendered.push('\n');
    tokio::fs::write(&plan_path, rendered)
        .await
        .map_err(|error| format!("writing `{}`: {error}", plan_path.display()))?;
    Ok(())
}

fn safe_capability_path(capability: &str) -> bool {
    let trimmed = capability.trim();
    !trimmed.is_empty()
        && !trimmed.contains('\\')
        && Path::new(trimmed)
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

fn replace_tbd_purpose(content: &str, capability: &str) -> Option<String> {
    let had_trailing_newline = content.ends_with('\n');
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let mut index = 0usize;
    while index < lines.len() {
        if lines[index].trim() == "## Purpose" {
            let mut start = index + 1;
            while start < lines.len() && lines[start].trim().is_empty() {
                start += 1;
            }
            if start < lines.len() && !lines[start].trim_start().starts_with('#') {
                let is_placeholder = lines[start]
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("tbd")
                    || lines[start].contains("Update Purpose after archive");
                if is_placeholder {
                    let mut end = start + 1;
                    while end < lines.len()
                        && !lines[end].trim().is_empty()
                        && !lines[end].trim_start().starts_with('#')
                    {
                        end += 1;
                    }
                    lines.splice(
                        start..end,
                        [format!(
                            "Behavior contract for the `{capability}` capability."
                        )],
                    );
                    let mut updated = lines.join("\n");
                    if had_trailing_newline {
                        updated.push('\n');
                    }
                    return Some(updated);
                }
            }
            break;
        }
        index += 1;
    }
    None
}

async fn repair_spec_purposes(project_root: &Path) -> Result<(), String> {
    let specs_root = project_root.join("openspec").join("specs");
    let mut stack = vec![specs_root.clone()];
    while let Some(directory) = stack.pop() {
        let mut entries = match tokio::fs::read_dir(&directory).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("reading `{}`: {error}", directory.display())),
        };
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| format!("reading `{}`: {error}", directory.display()))?
        {
            let file_type = entry
                .file_type()
                .await
                .map_err(|error| format!("reading `{}`: {error}", entry.path().display()))?;
            let path = entry.path();
            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            if !file_type.is_file() || entry.file_name() != "spec.md" {
                continue;
            }
            let Ok(relative_dir) = path
                .parent()
                .unwrap_or(&directory)
                .strip_prefix(&specs_root)
            else {
                continue;
            };
            let capability = relative_dir.to_string_lossy().replace('\\', "/");
            if !safe_capability_path(&capability) {
                continue;
            }
            let raw = match tokio::fs::read_to_string(&path).await {
                Ok(raw) => raw,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("reading `{}`: {error}", path.display())),
            };
            if let Some(updated) = replace_tbd_purpose(&raw, &capability) {
                tokio::fs::write(&path, updated)
                    .await
                    .map_err(|error| format!("writing `{}`: {error}", path.display()))?;
            }
        }
    }
    Ok(())
}

fn has_active_context(content: &str) -> bool {
    let lines: Vec<&str> = content.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some(rest) = line.trim_start().strip_prefix("context:") else {
            continue;
        };
        let rest = rest.trim();
        if !rest.is_empty() && rest != "|" && rest != ">" && rest != "|-" && rest != ">-" {
            return !rest.starts_with('#');
        }
        for next in lines.iter().skip(index + 1) {
            if next.trim().is_empty() || next.trim_start().starts_with('#') {
                continue;
            }
            if !next.starts_with(' ') && !next.starts_with('\t') {
                break;
            }
            let body = next.trim();
            if !body.is_empty() && !body.starts_with('#') {
                return true;
            }
        }
        return false;
    }
    false
}

async fn ensure_project_config_context(project_root: &Path) -> Result<(), String> {
    let config_path = project_root.join("openspec").join("config.yaml");
    let raw = match tokio::fs::read_to_string(&config_path).await {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("reading `{}`: {error}", config_path.display())),
    };
    if has_active_context(&raw) {
        return Ok(());
    }
    let project_name = project_root
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("project");
    let mut updated = raw;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    if !updated.trim().is_empty() {
        updated.push('\n');
    }
    updated.push_str("context: |\n");
    updated.push_str(&format!("  Project: {project_name}\n"));
    updated.push_str(
        "  Stack and domain decisions: keep AGENTS.md and README.md authoritative and update this context as the project evolves.\n",
    );
    tokio::fs::write(&config_path, updated)
        .await
        .map_err(|error| format!("writing `{}`: {error}", config_path.display()))?;
    Ok(())
}

fn markdown_heading_level(line: &str) -> Option<usize> {
    let trimmed = line.trim_start();
    let hashes = trimmed
        .chars()
        .take_while(|character| *character == '#')
        .count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') {
        return None;
    }
    Some(hashes)
}

fn repo_state_heading_level(line: &str) -> Option<usize> {
    let level = markdown_heading_level(line)?;
    if level < 2 {
        return None;
    }
    let trimmed = line.trim_start();
    let title = trimmed[level..].trim().trim_end_matches(':').trim();
    (title.eq_ignore_ascii_case("repo state") || title.eq_ignore_ascii_case("repository state"))
        .then_some(level)
}

fn normalize_repo_state_guidance(content: &str) -> String {
    let had_trailing_newline = content.ends_with('\n');
    let lines: Vec<&str> = content.lines().collect();
    let mut rendered: Vec<String> = Vec::with_capacity(lines.len() + 2);
    let mut index = 0usize;
    let mut changed = false;
    while index < lines.len() {
        if let Some(level) = repo_state_heading_level(lines[index]) {
            changed = true;
            rendered.push(lines[index].to_string());
            rendered.push(String::new());
            rendered.push(REPO_STATE_NORMALIZED_SENTENCE.to_string());
            index += 1;
            while index < lines.len() {
                let next = lines[index];
                if next.trim_start().starts_with("<!--") {
                    break;
                }
                if markdown_heading_level(next).is_some_and(|next_level| next_level <= level) {
                    break;
                }
                index += 1;
            }
            continue;
        }
        rendered.push(lines[index].to_string());
        index += 1;
    }
    if !changed {
        return content.to_string();
    }
    let mut result = rendered.join("\n");
    if had_trailing_newline {
        result.push('\n');
    }
    result
}

impl Default for SystemProjectLifecycle {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectLifecycle for SystemProjectLifecycle {
    fn finalize_done<'a>(
        &'a self,
        ticket: &'a Ticket,
        project_root: &'a Path,
    ) -> BoxFuture<'a, Result<LifecycleReport, String>> {
        Box::pin(async move {
            let Some(change_id) = ticket.openspec.as_ref().map(|link| link.change_id.clone())
            else {
                return Ok(LifecycleReport::failed(
                    "",
                    "ticket has no linked OpenSpec change",
                ));
            };
            if change_id.trim().is_empty() {
                return Ok(LifecycleReport::failed(
                    change_id,
                    "ticket's linked OpenSpec change id is empty",
                ));
            }

            let mut report = LifecycleReport::completed(change_id.as_str());
            if !tokio::fs::metadata(project_root)
                .await
                .is_ok_and(|metadata| metadata.is_dir())
            {
                return Ok(fail(
                    report,
                    format!(
                        "project root `{}` is not an accessible directory",
                        project_root.display()
                    ),
                ));
            }

            // Step 1: cleanup verified ELF core dumps (never `openspec/`).
            match cleanup_core_dumps(project_root).await {
                Ok(cleaned) => report.cleaned = cleaned,
                Err(error) => {
                    return Ok(fail(
                        report,
                        format!("cleaning stray core dumps failed: {error}"),
                    ));
                }
            }

            // Step 2: archive/sync. An already archived change skips the CLI
            // (idempotent retry), but archive and spec verification still run.
            let archived_path = match find_archived_change(project_root, &change_id).await {
                Ok(Some(path)) => path,
                Ok(None) => {
                    let args = ["archive", change_id.as_str(), "--yes", "--json"];
                    let output = match self
                        .run_command(&self.openspec_bin, &args, project_root)
                        .await
                    {
                        Ok(output) => output,
                        Err(error) => {
                            return Ok(fail(
                                report,
                                format!("running `openspec archive {change_id}` failed: {error}"),
                            ));
                        }
                    };
                    if !output.status.success() {
                        return Ok(fail(
                            report,
                            format!(
                                "running `openspec archive {change_id}` failed: {}",
                                command_failure(&self.openspec_bin, &args, &output)
                            ),
                        ));
                    }
                    match find_archived_change(project_root, &change_id).await {
                        Ok(Some(path)) => path,
                        Ok(None) => {
                            return Ok(fail(
                                report,
                                format!(
                                    "`openspec archive {change_id}` succeeded but no archived \
                                     change directory matching \
                                     `openspec/changes/archive/*{change_id}*` exists"
                                ),
                            ));
                        }
                        Err(error) => {
                            return Ok(fail(
                                report,
                                format!("verifying the archived OpenSpec change failed: {error}"),
                            ));
                        }
                    }
                }
                Err(error) => {
                    return Ok(fail(
                        report,
                        format!("checking archived OpenSpec changes failed: {error}"),
                    ));
                }
            };
            let synced_specs = match collect_synced_specs(project_root, &archived_path).await {
                Ok(specs) => specs,
                Err(error) => {
                    return Ok(fail(
                        report,
                        format!("verifying synced OpenSpec specs failed: {error}"),
                    ));
                }
            };
            report.archived = true;
            report.archive_path = Some(archived_path.clone());
            report.specs_synced = synced_specs;

            // Step 2b: reconcile archived references, labels, and project docs.
            if let Err(error) = reconcile_archived_outputs(project_root, &archived_path).await {
                return Ok(fail(report, error));
            }

            // Step 3: verify every Lean intent proof in the project. The
            // ticket's linked change proof is mandatory; unrelated failures
            // are advisory on the report.
            if let Err(error) = self
                .verify_project_proofs(project_root, &change_id, &mut report)
                .await
            {
                return Ok(fail(report, error));
            }

            // Step 4: update the project's CodeGraph index.
            if let Err(error) = self.update_codegraph(project_root, &mut report).await {
                return Ok(fail(report, error));
            }

            // Step 5: refresh project guidance through OpenCode `/init` and
            // the managed lifecycle block.
            match self
                .update_guidance(project_root, &change_id, &ticket.title)
                .await
            {
                Ok(updated) => report.guidance_updated = updated,
                Err(error) => {
                    return Ok(fail(
                        report,
                        format!("refreshing project guidance failed: {error}"),
                    ));
                }
            }

            // Step 6: commit the resulting repository state.
            if let Err(error) = self
                .commit_project(project_root, &change_id, &mut report)
                .await
            {
                return Ok(fail(report, error));
            }

            report.completed = true;
            report.error = None;
            Ok(report)
        })
    }

    /// Durable implementation checkpoint (design D6): commit the project's
    /// current work (excluding `.unicron/**`) under message
    /// `unicron: checkpoint <change-id>` without requiring OpenSpec archive
    /// outputs, proofs, or guidance refresh. A clean tree is a successful
    /// no-op; operational failures return `Err`.
    fn checkpoint_implementation<'a>(
        &'a self,
        ticket: &'a Ticket,
        project_root: &'a Path,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let Some(change_id) = ticket.openspec.as_ref().map(|link| link.change_id.clone())
            else {
                return Err(
                    "ticket has no linked OpenSpec change; checkpoint requires a linked change"
                        .to_string(),
                );
            };
            if change_id.trim().is_empty() {
                return Err(
                    "ticket's linked OpenSpec change id is empty; checkpoint requires a linked \
                     change"
                        .to_string(),
                );
            }
            if !tokio::fs::metadata(project_root)
                .await
                .is_ok_and(|metadata| metadata.is_dir())
            {
                return Err(format!(
                    "project root `{}` is not an accessible directory",
                    project_root.display()
                ));
            }
            let message = format!("unicron: checkpoint {change_id}");
            self.commit_project_changes(project_root, &message, None)
                .await
                .map(|_| ())
        })
    }
}

fn fail(mut report: LifecycleReport, error: impl Into<String>) -> LifecycleReport {
    report.completed = false;
    report.error = Some(error.into());
    report
}

fn command_failure(program: &str, args: &[&str], output: &std::process::Output) -> String {
    let display = format!("`{program} {}`", args.join(" "));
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
    format!(
        "{display} exited with {}: {}",
        output.status,
        truncate_excerpt(&detail)
    )
}

fn truncate_excerpt(text: &str) -> String {
    if text.chars().count() <= OUTPUT_EXCERPT_LIMIT {
        return text.to_string();
    }
    let mut excerpt: String = text.chars().take(OUTPUT_EXCERPT_LIMIT).collect();
    excerpt.push('…');
    excerpt
}

/// Whether a file name is a candidate core dump (`core` or `core.*`). The
/// contents still have to be verified as an ELF `ET_CORE` file before removal.
fn is_core_dump_filename(name: &str) -> bool {
    name == "core" || name.starts_with("core.")
}

/// Verify that `path` is a regular ELF file whose ELF type is `ET_CORE` (4).
async fn is_elf_core_dump(path: &Path) -> Result<bool, String> {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("reading `{}`: {error}", path.display())),
    };
    let mut header = [0u8; 18];
    let mut filled = 0usize;
    while filled < header.len() {
        let read = file
            .read(&mut header[filled..])
            .await
            .map_err(|error| format!("reading `{}`: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    if filled < header.len() {
        return Ok(false);
    }
    let elf_magic = header[..4] == *b"\x7fELF";
    // EI_DATA (byte 5): 1 = little-endian, 2 = big-endian; any other value is
    // not a valid ELF header.
    let e_type = match header[5] {
        1 => u16::from_le_bytes([header[16], header[17]]),
        2 => u16::from_be_bytes([header[16], header[17]]),
        _ => return Ok(false),
    };
    Ok(elf_magic && e_type == 4)
}

fn relative_display(project_root: &Path, path: &Path) -> String {
    path.strip_prefix(project_root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Recursively remove verified ELF core dumps from `project_root`, skipping
/// `.git`, `.unicron`, `node_modules`, `target`, and `openspec/` directories.
/// Returns the sorted repository-relative paths removed.
async fn cleanup_core_dumps(project_root: &Path) -> Result<Vec<String>, String> {
    let mut stack = vec![project_root.to_path_buf()];
    let mut removed = Vec::new();
    while let Some(dir) = stack.pop() {
        let mut entries = tokio::fs::read_dir(&dir)
            .await
            .map_err(|error| format!("reading directory `{}`: {error}", dir.display()))?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| format!("reading directory `{}`: {error}", dir.display()))?
        {
            let file_type = entry.file_type().await.map_err(|error| {
                format!("reading file type of `{}`: {error}", entry.path().display())
            })?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if file_type.is_dir() {
                if CLEANUP_SKIP_DIRS.contains(&name.as_ref()) {
                    continue;
                }
                stack.push(path);
            } else if file_type.is_file()
                && is_core_dump_filename(&name)
                && is_elf_core_dump(&path).await?
            {
                tokio::fs::remove_file(&path)
                    .await
                    .map_err(|error| format!("removing core dump `{}`: {error}", path.display()))?;
                removed.push(relative_display(project_root, &path));
            }
        }
    }
    removed.sort();
    Ok(removed)
}

/// Find an archived change directory whose date-prefixed name ends in exactly
/// `<change-id>`, returning its repository-relative path (or `None` when no
/// matching directory exists).
async fn find_archived_change(
    project_root: &Path,
    change_id: &str,
) -> Result<Option<String>, String> {
    let archive_dir = project_root
        .join("openspec")
        .join("changes")
        .join("archive");
    let mut entries = match tokio::fs::read_dir(&archive_dir).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "reading archived changes directory `{}`: {error}",
                archive_dir.display()
            ));
        }
    };
    let mut matches = Vec::new();
    while let Some(entry) = entries.next_entry().await.map_err(|error| {
        format!(
            "reading archived changes directory `{}`: {error}",
            archive_dir.display()
        )
    })? {
        let file_type = entry.file_type().await.map_err(|error| {
            format!(
                "reading file type under archived changes directory `{}`: {error}",
                archive_dir.display()
            )
        })?;
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if archive_name_matches_change_id(&name, change_id) {
            matches.push(name);
        }
    }
    matches.sort();
    if matches.len() > 1 {
        return Err(format!(
            "multiple exact dated archives match change `{change_id}`"
        ));
    }
    Ok(matches
        .into_iter()
        .next()
        .map(|name| relative_display(project_root, &archive_dir.join(name))))
}

fn archive_name_matches_change_id(name: &str, change_id: &str) -> bool {
    !change_id.is_empty() && has_dated_archive_prefix(name) && name.get(11..) == Some(change_id)
}

/// Collect capabilities affected by an archived change and verify each has a
/// canonical `openspec/specs/<capability>/spec.md`. Missing or empty delta
/// specs are valid for genuinely spec-free changes.
async fn collect_synced_specs(
    project_root: &Path,
    archive_path: &str,
) -> Result<Vec<String>, String> {
    let archive_name = Path::new(archive_path)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("archived change path `{archive_path}` has no directory name"))?;
    let delta_specs_dir = project_root.join(archive_path).join("specs");
    let mut affected = Vec::new();
    match tokio::fs::metadata(&delta_specs_dir).await {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "archived change specs path `{}` is not a directory",
                delta_specs_dir.display()
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(affected),
        Err(error) => {
            return Err(format!(
                "reading archived change specs directory `{}`: {error}",
                delta_specs_dir.display()
            ));
        }
    }

    let mut entries = tokio::fs::read_dir(&delta_specs_dir)
        .await
        .map_err(|error| {
            format!(
                "reading archived change specs directory `{}`: {error}",
                delta_specs_dir.display()
            )
        })?;
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|error| format!("reading archived change spec entries: {error}"))?
    {
        let file_type = entry
            .file_type()
            .await
            .map_err(|error| format!("reading archived change spec entry: {error}"))?;
        if !file_type.is_dir() {
            continue;
        }
        let capability = entry.file_name().to_string_lossy().into_owned();
        let delta_spec = entry.path().join("spec.md");
        let metadata = tokio::fs::metadata(&delta_spec).await.map_err(|error| {
            format!(
                "reading archived delta spec `{}`: {error}",
                delta_spec.display()
            )
        })?;
        if !metadata.is_file() {
            return Err(format!(
                "archived delta spec `{}` is not a file",
                delta_spec.display()
            ));
        }
        affected.push(capability);
    }
    affected.sort();
    affected.dedup();

    let specs_dir = project_root.join("openspec").join("specs");
    for capability in &affected {
        let canonical_spec = specs_dir.join(capability).join("spec.md");
        let metadata = tokio::fs::metadata(&canonical_spec).await.map_err(|error| {
            format!(
                "canonical spec for affected capability `{capability}` is missing at `{}`: {error}",
                canonical_spec.display()
            )
        })?;
        if !metadata.is_file() {
            return Err(format!(
                "canonical spec for affected capability `{capability}` is not a file: `{}`",
                canonical_spec.display()
            ));
        }
        let delta_spec = delta_specs_dir.join(capability).join("spec.md");
        let delta_text = tokio::fs::read_to_string(&delta_spec)
            .await
            .map_err(|error| {
                format!(
                    "reading archived delta spec `{}`: {error}",
                    delta_spec.display()
                )
            })?;
        let canonical_text = tokio::fs::read_to_string(&canonical_spec)
            .await
            .map_err(|error| {
                format!(
                    "reading canonical spec `{}`: {error}",
                    canonical_spec.display()
                )
            })?;
        let supporting_deltas =
            archived_delta_specs_for_capability(project_root, capability, archive_name).await?;
        validate_synced_delta_with_archives(
            capability,
            &delta_text,
            &canonical_text,
            &supporting_deltas,
        )?;
    }

    Ok(affected)
}

async fn archived_delta_specs_for_capability(
    project_root: &Path,
    capability: &str,
    current_archive_name: &str,
) -> Result<Vec<String>, String> {
    let Some(current_archive_date) = dated_archive_date(current_archive_name) else {
        return Err(format!(
            "archived change `{current_archive_name}` is not a dated archive directory"
        ));
    };
    let archive_dir = project_root
        .join("openspec")
        .join("changes")
        .join("archive");
    let mut entries = match tokio::fs::read_dir(&archive_dir).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!(
                "reading archived changes directory `{}`: {error}",
                archive_dir.display()
            ));
        }
    };
    let mut deltas = Vec::new();
    while let Some(entry) = entries.next_entry().await.map_err(|error| {
        format!(
            "reading archived changes directory `{}`: {error}",
            archive_dir.display()
        )
    })? {
        let file_type = entry.file_type().await.map_err(|error| {
            format!(
                "reading file type under archived changes directory `{}`: {error}",
                archive_dir.display()
            )
        })?;
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == current_archive_name {
            continue;
        }
        let Some(archive_date) = dated_archive_date(&name) else {
            continue;
        };
        if archive_date < current_archive_date {
            continue;
        }
        let delta_spec = entry.path().join("specs").join(capability).join("spec.md");
        match tokio::fs::read_to_string(&delta_spec).await {
            Ok(text) => deltas.push(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "reading supporting archived delta spec `{}`: {error}",
                    delta_spec.display()
                ));
            }
        }
    }
    Ok(deltas)
}

fn dated_archive_date(name: &str) -> Option<&str> {
    has_dated_archive_prefix(name).then_some(&name[..10])
}

fn has_dated_archive_prefix(name: &str) -> bool {
    if name.len() < 12 {
        return false;
    }
    let bytes = name.as_bytes();
    bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'-'
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
fn validate_synced_delta(
    capability: &str,
    delta_spec: &str,
    canonical_spec: &str,
) -> Result<(), String> {
    validate_synced_delta_with_archives(capability, delta_spec, canonical_spec, &[])
}

fn validate_synced_delta_with_archives(
    capability: &str,
    delta_spec: &str,
    canonical_spec: &str,
    supporting_deltas: &[String],
) -> Result<(), String> {
    if delta_spec.trim().is_empty() {
        return Err(format!(
            "affected capability `{capability}` has an empty archived delta spec"
        ));
    }

    let recognized = requirement_names(delta_spec, "ADDED").len()
        + requirement_names(delta_spec, "MODIFIED").len()
        + requirement_names(delta_spec, "REMOVED").len()
        + renamed_requirements(delta_spec).len();
    if recognized == 0 {
        return Err(format!(
            "affected capability `{capability}` has an unrecognized archived delta spec"
        ));
    }

    for name in requirement_names(delta_spec, "ADDED")
        .into_iter()
        .chain(requirement_names(delta_spec, "MODIFIED"))
    {
        let Some(delta_block) = requirement_block(delta_spec, &name) else {
            continue;
        };
        let Some(canonical_block) = requirement_block(canonical_spec, &name) else {
            if archived_delta_removes_or_renames(supporting_deltas, &name) {
                continue;
            }
            return Err(format!(
                "affected capability `{capability}` is missing synchronized requirement `{name}`"
            ));
        };
        if normalize_markdown(&delta_block) != normalize_markdown(&canonical_block)
            && !archived_delta_matches_canonical(supporting_deltas, &name, &canonical_block)
        {
            return Err(format!(
                "affected capability `{capability}` has stale canonical requirement `{name}`"
            ));
        }
    }

    for name in requirement_names(delta_spec, "REMOVED") {
        if let Some(canonical_block) = requirement_block(canonical_spec, &name)
            && !archived_delta_matches_canonical(supporting_deltas, &name, &canonical_block)
        {
            return Err(format!(
                "affected capability `{capability}` still contains removed requirement `{name}`"
            ));
        }
    }

    for (old_name, new_name) in renamed_requirements(delta_spec) {
        if let Some(canonical_block) = requirement_block(canonical_spec, &old_name)
            && !archived_delta_matches_canonical(supporting_deltas, &old_name, &canonical_block)
        {
            return Err(format!(
                "affected capability `{capability}` still contains renamed requirement `{old_name}`"
            ));
        }
        if requirement_block(canonical_spec, &new_name).is_none()
            && !archived_delta_removes_or_renames(supporting_deltas, &new_name)
        {
            return Err(format!(
                "affected capability `{capability}` is missing renamed requirement `{new_name}`"
            ));
        }
    }

    Ok(())
}

fn archived_delta_matches_canonical(
    supporting_deltas: &[String],
    name: &str,
    canonical_block: &str,
) -> bool {
    let canonical_normalized = normalize_markdown(canonical_block);
    supporting_deltas.iter().any(|delta| {
        let declares = requirement_names(delta, "ADDED")
            .iter()
            .chain(requirement_names(delta, "MODIFIED").iter())
            .any(|declared| declared == name);
        declares
            && requirement_block(delta, name)
                .is_some_and(|block| normalize_markdown(&block) == canonical_normalized)
    })
}

fn archived_delta_removes_or_renames(supporting_deltas: &[String], name: &str) -> bool {
    supporting_deltas.iter().any(|delta| {
        requirement_names(delta, "REMOVED")
            .iter()
            .any(|removed| removed == name)
            || renamed_requirements(delta)
                .iter()
                .any(|(old_name, _)| old_name == name)
    })
}

fn section_text<'a>(spec: &'a str, section: &str) -> &'a str {
    let marker = format!("## {section} Requirements");
    let Some(start) = spec.find(&marker) else {
        return "";
    };
    let start = start + marker.len();
    let rest = &spec[start..];
    rest.find("\n## ").map(|end| &rest[..end]).unwrap_or(rest)
}

fn requirement_names(spec: &str, section: &str) -> Vec<String> {
    section_text(spec, section)
        .lines()
        .filter_map(|line| {
            line.strip_prefix("### Requirement:")
                .map(str::trim)
                .map(str::to_string)
        })
        .collect()
}

fn requirement_block(spec: &str, name: &str) -> Option<String> {
    let mut headings = Vec::new();
    let mut offset = 0usize;
    for line in spec.lines() {
        if line.starts_with("## ") || line.starts_with("### ") {
            headings.push((offset, line));
        }
        offset += line.len() + 1;
    }

    for (index, (start, line)) in headings.iter().enumerate() {
        let Some(heading) = line.strip_prefix("### Requirement:") else {
            continue;
        };
        if heading.trim() != name {
            continue;
        }
        let end = headings
            .get(index + 1)
            .map(|(next_offset, _)| *next_offset)
            .unwrap_or(spec.len());
        return Some(spec[*start..end].trim().to_string());
    }
    None
}

fn renamed_requirements(delta_spec: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut old_name = None;
    for line in section_text(delta_spec, "RENAMED").lines() {
        let line = line.trim().trim_start_matches("- ").trim();
        if let Some(rest) = line
            .strip_prefix("FROM:")
            .or_else(|| line.strip_prefix("From:"))
        {
            old_name = renamed_name(rest);
        } else if let Some(rest) = line
            .strip_prefix("TO:")
            .or_else(|| line.strip_prefix("To:"))
            && let (Some(old), Some(new)) = (old_name.take(), renamed_name(rest))
        {
            pairs.push((old, new));
        }
    }
    pairs
}

fn renamed_name(raw: &str) -> Option<String> {
    let value = raw
        .trim()
        .trim_matches('`')
        .trim_start_matches("### Requirement:")
        .trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn normalize_markdown(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Extract the bullet entries inside the managed lifecycle block. Returns an
/// empty list when the file has no block, and fails closed on mismatched
/// markers.
fn extract_block_entries(content: Option<&str>) -> Result<Vec<String>, String> {
    let Some(content) = content else {
        return Ok(Vec::new());
    };
    let start = content.find(LIFECYCLE_BLOCK_START);
    let end = content.find(LIFECYCLE_BLOCK_END);
    match (start, end) {
        (None, None) => Ok(Vec::new()),
        (Some(start), Some(end)) if end > start => {
            let inner = &content[start + LIFECYCLE_BLOCK_START.len()..end];
            Ok(inner
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect())
        }
        _ => Err(malformed_guidance_block()),
    }
}

fn malformed_guidance_block() -> String {
    format!(
        "`AGENTS.md` has a malformed lifecycle managed block \
         (expected matching `{LIFECYCLE_BLOCK_START}` and \
         `{LIFECYCLE_BLOCK_END}` markers)"
    )
}

/// Merge the lifecycle managed block into `content` after OpenCode `/init`.
/// Existing entries from both the pre-`/init` block and any block `/init`
/// preserved are kept (deduplicated by trimmed line), and the current change's
/// bullet is added unless already present for that change id.
fn merge_guidance_content(
    content: String,
    previous_entries: &[String],
    change_id: &str,
    bullet: &str,
) -> Result<String, String> {
    let current_entries = extract_block_entries(Some(&content))?;
    let mut merged: Vec<String> = Vec::new();
    for entry in current_entries
        .into_iter()
        .chain(previous_entries.iter().cloned())
    {
        if !merged.contains(&entry) {
            merged.push(entry);
        }
    }
    let inner_joined = merged.join("\n");
    if !block_has_change_entry(&inner_joined, change_id) {
        merged.push(bullet.to_string());
    }
    let rendered_inner = merged.join("\n");

    let start = content.find(LIFECYCLE_BLOCK_START);
    let end = content.find(LIFECYCLE_BLOCK_END);
    match (start, end) {
        (None, None) => {
            let mut updated = content;
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            if !updated.is_empty() {
                updated.push('\n');
            }
            updated.push_str(LIFECYCLE_BLOCK_START);
            updated.push('\n');
            if !rendered_inner.is_empty() {
                updated.push_str(&rendered_inner);
                updated.push('\n');
            }
            updated.push_str(LIFECYCLE_BLOCK_END);
            updated.push('\n');
            Ok(updated)
        }
        (Some(start), Some(end)) if end > start => {
            let inner_start = start + LIFECYCLE_BLOCK_START.len();
            let mut updated = String::with_capacity(content.len() + rendered_inner.len() + 2);
            updated.push_str(&content[..inner_start]);
            updated.push('\n');
            if !rendered_inner.is_empty() {
                updated.push_str(&rendered_inner);
                updated.push('\n');
            }
            updated.push_str(&content[end..]);
            Ok(updated)
        }
        _ => Err(malformed_guidance_block()),
    }
}

fn block_has_change_entry(inner: &str, change_id: &str) -> bool {
    inner.lines().any(|line| {
        let Some(rest) = line.trim_start().strip_prefix("- ") else {
            return false;
        };
        let rest = rest.trim_start();
        let Some(after) = rest.strip_prefix(change_id) else {
            return false;
        };
        after.is_empty()
            || after.starts_with(':')
            || after.chars().next().is_some_and(char::is_whitespace)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::sync::Mutex;
    use std::time::Instant;

    use unicron_orchestrator::runner::ProjectLifecycle;

    const CHANGE_ID: &str = "add-lifecycle";
    const TITLE: &str = "Add lifecycle";

    fn write_script(path: &Path, body: &str) {
        std::fs::write(path, body).unwrap();
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }

    fn init_git(project: &Path) {
        let output = Command::new("git")
            .arg("init")
            .current_dir(project)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git init failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_output(project: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(project)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn elf_bytes(e_type: u16) -> Vec<u8> {
        let mut bytes = vec![0u8; 64];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2; // ELFCLASS64
        bytes[5] = 1; // little-endian
        bytes[16..18].copy_from_slice(&e_type.to_le_bytes());
        bytes
    }

    fn fake_archive_script(log: &Path) -> String {
        format!(
            r#"#!/bin/sh
echo "openspec:$*" >> '{log}'
mkdir -p "openspec/changes/archive/2026-12-23-$2"
if [ -d "openspec/changes/$2" ]; then
  cp -R "openspec/changes/$2/." "openspec/changes/archive/2026-12-23-$2/"
  rm -rf "openspec/changes/$2"
fi
mkdir -p "openspec/changes/archive/2026-12-23-$2/specs/zeta" "openspec/changes/archive/2026-12-23-$2/specs/alpha"
printf '## ADDED Requirements\n\n### Requirement: Zeta capability\n\nZeta SHALL remain synchronized.\n' > "openspec/changes/archive/2026-12-23-$2/specs/zeta/spec.md"
printf '## ADDED Requirements\n\n### Requirement: Alpha capability\n\nAlpha SHALL remain synchronized.\n' > "openspec/changes/archive/2026-12-23-$2/specs/alpha/spec.md"
mkdir -p openspec/specs/zeta openspec/specs/alpha openspec/specs/unrelated
printf '## Purpose\nTBD - created by archiving change $2. Update Purpose after archive.\n\n## Requirements\n\n### Requirement: Zeta capability\n\nZeta SHALL remain synchronized.\n' > openspec/specs/zeta/spec.md
printf '## Purpose\nTBD - created by archiving change $2. Update Purpose after archive.\n\n## Requirements\n\n### Requirement: Alpha capability\n\nAlpha SHALL remain synchronized.\n' > openspec/specs/alpha/spec.md
printf '## Purpose\nTBD - created by archiving change old-change. Update Purpose after archive.\n' > openspec/specs/unrelated/spec.md
"#,
            log = log.display()
        )
    }

    fn ticket() -> Ticket {
        Ticket::for_openspec_change(TITLE, CHANGE_ID, "proposal")
    }

    fn write_project_change(project: &Path) {
        std::fs::create_dir_all(project.join("openspec").join("changes").join(CHANGE_ID)).unwrap();
        std::fs::write(
            project
                .join("openspec")
                .join("changes")
                .join(CHANGE_ID)
                .join("proposal.md"),
            "# Proposal\n",
        )
        .unwrap();
    }

    #[derive(Clone)]
    enum InitBehavior {
        Leave,
        RemoveAgents,
        Rewrite(String),
        Fail(String),
    }

    struct RecordingGuidance {
        calls: Arc<Mutex<Vec<String>>>,
        timeouts: Arc<Mutex<Vec<Duration>>>,
        behavior: InitBehavior,
    }

    impl GuidanceInitializer for RecordingGuidance {
        fn initialize<'a>(
            &'a self,
            project: &'a Path,
            timeout: Duration,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                self.calls
                    .lock()
                    .unwrap()
                    .push(project.display().to_string());
                self.timeouts.lock().unwrap().push(timeout);
                match &self.behavior {
                    InitBehavior::Leave => {
                        let path = project.join("AGENTS.md");
                        if tokio::fs::metadata(&path).await.is_err() {
                            tokio::fs::write(
                                &path,
                                "# Project guidance\n\nGenerated by fake OpenCode /init.\n",
                            )
                            .await
                            .map_err(|error| error.to_string())?;
                        }
                        Ok(())
                    }
                    InitBehavior::RemoveAgents => {
                        let _ = tokio::fs::remove_file(project.join("AGENTS.md")).await;
                        Ok(())
                    }
                    InitBehavior::Rewrite(content) => {
                        tokio::fs::write(project.join("AGENTS.md"), content)
                            .await
                            .map_err(|error| error.to_string())
                    }
                    InitBehavior::Fail(message) => Err(message.clone()),
                }
            })
        }
    }

    struct RecordedGuidance {
        initializer: Arc<dyn GuidanceInitializer>,
        calls: Arc<Mutex<Vec<String>>>,
        timeouts: Arc<Mutex<Vec<Duration>>>,
    }

    fn recording_guidance_with_timeouts(behavior: InitBehavior) -> RecordedGuidance {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let timeouts = Arc::new(Mutex::new(Vec::new()));
        RecordedGuidance {
            initializer: Arc::new(RecordingGuidance {
                calls: calls.clone(),
                timeouts: timeouts.clone(),
                behavior,
            }),
            calls,
            timeouts,
        }
    }

    fn recording_guidance(
        behavior: InitBehavior,
    ) -> (Arc<dyn GuidanceInitializer>, Arc<Mutex<Vec<String>>>) {
        let recorded = recording_guidance_with_timeouts(behavior);
        (recorded.initializer, recorded.calls)
    }

    struct FakeProofVerifier {
        outcomes: HashMap<String, IntentProofResult>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl ProjectProofVerifier for FakeProofVerifier {
        fn verify(&self, _project_root: &Path, change_id: &str) -> IntentProofResult {
            self.calls.lock().unwrap().push(change_id.to_string());
            self.outcomes.get(change_id).cloned().unwrap_or_else(|| {
                IntentProofResult::verified(
                    change_id,
                    Vec::new(),
                    Some("0".repeat(64)),
                    Some("Lean (test fixture)".to_string()),
                    None,
                )
            })
        }
    }

    fn fake_proofs(
        outcomes: HashMap<String, IntentProofResult>,
    ) -> (Arc<dyn ProjectProofVerifier>, Arc<Mutex<Vec<String>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(FakeProofVerifier {
                outcomes,
                calls: calls.clone(),
            }),
            calls,
        )
    }

    fn fake_codegraph_script(log: &Path) -> String {
        format!(
            r#"#!/bin/sh
echo "codegraph:$*" >> '{log}'
if [ "$1" = init ]; then
  mkdir -p .codegraph
  touch .codegraph/codegraph.db .codegraph/.gitignore
fi
"#,
            log = log.display()
        )
    }

    fn test_lifecycle(
        root: &Path,
        openspec: &Path,
        guidance: Arc<dyn GuidanceInitializer>,
        proofs: Arc<dyn ProjectProofVerifier>,
    ) -> SystemProjectLifecycle {
        let codegraph = root.join("codegraph");
        let log = root.join("codegraph.log");
        write_script(&codegraph, &fake_codegraph_script(&log));
        SystemProjectLifecycle::new()
            .with_binaries("git", openspec.display().to_string())
            .with_codegraph_binary(codegraph.display().to_string())
            .with_guidance_initializer(guidance)
            .with_proof_verifier(proofs)
            .with_timeout(Duration::from_secs(10))
    }

    #[tokio::test]
    async fn successful_lifecycle_archives_syncs_guidance_cleans_and_commits() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        let change_dir = project.join("openspec").join("changes").join(CHANGE_ID);
        std::fs::write(
            project.join("README.md"),
            "hello\n\nSee `openspec/changes/add-lifecycle/specs/alpha/spec.md`.\n\nOld: `openspec/changes/earlier-proof/proposal.md`.\n",
        )
        .unwrap();
        std::fs::write(
            change_dir.join("docs.md"),
            "Evidence: `openspec/changes/add-lifecycle/evidence/unit.log`.\n",
        )
        .unwrap();
        std::fs::create_dir_all(change_dir.join("evidence")).unwrap();
        std::fs::write(
            change_dir.join("evidence").join("unit.log"),
            "captured: openspec/changes/add-lifecycle/evidence/unit.log\n",
        )
        .unwrap();
        std::fs::write(
            change_dir.join("verification-plan.json"),
            r#"{"unit":{"command":"cargo test","runnable":true,"evidence":"planning run","test_paths":["src/lib.rs"]},"integration":{"command":"cargo test --test it","runnable":true,"evidence":"planning run","test_paths":["tests/it.rs"]},"environment":"test"}"#,
        )
        .unwrap();
        std::fs::write(
            change_dir.join("test-results.json"),
            r#"{"unit":{"passed":true,"summary":"final unit run","status":"executed","evidence":["openspec/changes/add-lifecycle/evidence/unit.log"],"output_ref":"openspec/changes/add-lifecycle/evidence/unit.log"},"integration":null,"e2e":null}"#,
        )
        .unwrap();
        std::fs::write(
            project.join("openspec").join("config.yaml"),
            "schema: spec-driven\n\n# context is unset\n",
        )
        .unwrap();
        std::fs::write(
            project.join("AGENTS.md"),
            "# Project guidance\n\nHuman rules stay.\n\n## Repo state\n\n- Git branch `master`; latest commit `1111111`. The second change has uncommitted files.\n\n<!-- CODEGRAPH_START -->\n## CodeGraph\nKeep this marker.\n<!-- CODEGRAPH_END -->\n",
        )
        .unwrap();

        // Verified ELF core dumps: removed.
        std::fs::write(project.join("core"), elf_bytes(4)).unwrap();
        std::fs::create_dir_all(project.join("sub")).unwrap();
        std::fs::write(project.join("sub").join("core.1234"), elf_bytes(4)).unwrap();

        // Non-core files, non-ET_CORE files, skipped trees, and openspec proof
        // artifacts: preserved.
        std::fs::write(project.join("core.keep"), b"not an elf").unwrap();
        std::fs::write(project.join("core.exec"), elf_bytes(2)).unwrap();
        std::fs::write(project.join("notes.core"), elf_bytes(4)).unwrap();
        std::fs::create_dir_all(project.join("openspec").join("evidence")).unwrap();
        std::fs::write(
            project.join("openspec").join("evidence").join("core"),
            elf_bytes(4),
        )
        .unwrap();
        std::fs::create_dir_all(project.join("target")).unwrap();
        std::fs::write(project.join("target").join("core"), elf_bytes(4)).unwrap();

        // Proof artifacts for the current change and a previously archived
        // change: the lifecycle must verify every discovered proof.
        std::fs::write(
            project
                .join("openspec")
                .join("changes")
                .join(CHANGE_ID)
                .join("intent-proof.json"),
            "{}",
        )
        .unwrap();
        let archived_other = project
            .join("openspec")
            .join("changes")
            .join("archive")
            .join("2026-12-20-earlier-proof");
        std::fs::create_dir_all(archived_other.join("proofs")).unwrap();
        std::fs::write(
            archived_other.join("proofs").join("IntentProofs.lean"),
            "theorem earlier : True := by decide\n",
        )
        .unwrap();
        std::fs::create_dir_all(project.join(".codegraph")).unwrap();

        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));

        let (guidance, guidance_calls) = recording_guidance(InitBehavior::Leave);
        let (proofs, proof_calls) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(report.completed, "{report:?}");
        assert_eq!(report.change_id, CHANGE_ID);
        assert!(report.archived, "{report:?}");
        assert_eq!(
            report.archive_path.as_deref(),
            Some("openspec/changes/archive/2026-12-23-add-lifecycle")
        );
        assert_eq!(report.specs_synced, vec!["alpha", "zeta"]);
        assert_eq!(report.cleaned, vec!["core", "sub/core.1234"]);
        assert!(report.guidance_updated);
        assert!(report.codegraph_updated);
        assert_eq!(
            report.proofs_verified,
            vec![CHANGE_ID.to_string(), "earlier-proof".to_string()]
        );
        assert_eq!(
            *proof_calls.lock().unwrap(),
            vec![CHANGE_ID.to_string(), "earlier-proof".to_string()]
        );
        assert_eq!(
            *guidance_calls.lock().unwrap(),
            vec![project.display().to_string()]
        );
        assert!(report.committed);
        assert!(report.error.is_none(), "{report:?}");
        let codegraph_log = std::fs::read_to_string(root.path().join("codegraph.log")).unwrap();
        assert!(codegraph_log.contains("codegraph:sync"), "{codegraph_log}");
        assert_eq!(
            report.commit_sha.as_deref(),
            Some(git_output(&project, &["rev-parse", "HEAD"]).as_str())
        );
        assert_eq!(
            report.branch.as_deref(),
            Some(git_output(&project, &["rev-parse", "--abbrev-ref", "HEAD"]).as_str())
        );

        assert!(!project.join("core").exists());
        assert!(!project.join("sub").join("core.1234").exists());
        assert!(project.join("core.keep").exists());
        assert!(project.join("core.exec").exists());
        assert!(project.join("notes.core").exists());
        assert!(
            project
                .join("openspec")
                .join("evidence")
                .join("core")
                .exists()
        );
        assert!(project.join("target").join("core").exists());

        let agents = std::fs::read_to_string(project.join("AGENTS.md")).unwrap();
        assert!(agents.contains("# Project guidance"));
        assert!(agents.contains("Human rules stay."));
        assert!(agents.contains(REPO_STATE_NORMALIZED_SENTENCE), "{agents}");
        assert!(!agents.contains("1111111"), "{agents}");
        assert!(agents.contains("<!-- CODEGRAPH_START -->"), "{agents}");
        assert!(agents.contains("Keep this marker."), "{agents}");
        assert!(agents.contains(LIFECYCLE_BLOCK_START));
        assert!(agents.contains(LIFECYCLE_BLOCK_END));
        assert!(agents.contains(&format!("- {CHANGE_ID}: {TITLE}")));

        let archive_dir = project
            .join("openspec")
            .join("changes")
            .join("archive")
            .join("2026-12-23-add-lifecycle");
        let archived_docs = std::fs::read_to_string(archive_dir.join("docs.md")).unwrap();
        assert!(
            archived_docs
                .contains("openspec/changes/archive/2026-12-23-add-lifecycle/evidence/unit.log"),
            "{archived_docs}"
        );
        assert!(
            !archived_docs.contains("openspec/changes/add-lifecycle/"),
            "{archived_docs}"
        );
        let archived_log =
            std::fs::read_to_string(archive_dir.join("evidence").join("unit.log")).unwrap();
        assert!(
            archived_log.contains("openspec/changes/add-lifecycle/evidence/unit.log"),
            "evidence log bytes must remain verbatim: {archived_log}"
        );
        let archived_plan: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(archive_dir.join("verification-plan.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(archived_plan["planning_snapshot"], serde_json::json!(true));
        assert_eq!(
            archived_plan["final_results_ref"],
            serde_json::json!(
                "openspec/changes/archive/2026-12-23-add-lifecycle/test-results.json"
            )
        );
        let parsed_plan: unicron_core::VerificationPlan =
            serde_json::from_value(archived_plan).unwrap();
        assert_eq!(
            parsed_plan
                .unit
                .as_ref()
                .map(|suite| suite.command.as_str()),
            Some("cargo test")
        );
        let archived_results: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(archive_dir.join("test-results.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            archived_results["unit"]["evidence"][0],
            serde_json::json!(
                "openspec/changes/archive/2026-12-23-add-lifecycle/evidence/unit.log"
            )
        );
        let readme = std::fs::read_to_string(project.join("README.md")).unwrap();
        assert!(
            readme
                .contains("openspec/changes/archive/2026-12-23-add-lifecycle/specs/alpha/spec.md"),
            "{readme}"
        );
        assert!(
            readme.contains("openspec/changes/archive/2026-12-20-earlier-proof/proposal.md"),
            "older archived references must also be rebased: {readme}"
        );
        assert!(
            !readme.contains("openspec/changes/add-lifecycle/"),
            "{readme}"
        );
        assert!(
            !readme.contains("openspec/changes/earlier-proof/"),
            "{readme}"
        );
        let alpha_spec = std::fs::read_to_string(
            project
                .join("openspec")
                .join("specs")
                .join("alpha")
                .join("spec.md"),
        )
        .unwrap();
        assert!(
            alpha_spec.contains("Behavior contract for the `alpha` capability."),
            "{alpha_spec}"
        );
        assert!(!alpha_spec.contains("TBD"), "{alpha_spec}");
        let unrelated_spec = std::fs::read_to_string(
            project
                .join("openspec")
                .join("specs")
                .join("unrelated")
                .join("spec.md"),
        )
        .unwrap();
        assert!(
            unrelated_spec.contains("Behavior contract for the `unrelated` capability."),
            "{unrelated_spec}"
        );
        assert!(!unrelated_spec.contains("TBD"), "{unrelated_spec}");
        let config = std::fs::read_to_string(project.join("openspec").join("config.yaml")).unwrap();
        assert!(config.contains("context: |"), "{config}");
        assert!(config.contains("Project: project"), "{config}");
        assert!(config.contains("AGENTS.md and README.md"), "{config}");

        let log_contents = std::fs::read_to_string(&log).unwrap();
        assert!(
            log_contents.contains(&format!("openspec:archive {CHANGE_ID} --yes --json")),
            "{log_contents}"
        );
        assert!(
            git_output(&project, &["status", "--porcelain"]).is_empty(),
            "repository should be clean after lifecycle commit"
        );
        assert_eq!(
            git_output(&project, &["log", "-1", "--pretty=%s"]),
            format!("unicron: complete {CHANGE_ID}")
        );
        assert_eq!(
            git_output(&project, &["log", "-1", "--pretty=%an <%ae>"]),
            "Unicron <unicron@localhost>"
        );
    }

    #[tokio::test]
    async fn malformed_archived_verification_plan_refuses_the_lifecycle() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        std::fs::write(
            project
                .join("openspec")
                .join("changes")
                .join(CHANGE_ID)
                .join("verification-plan.json"),
            "{not json",
        )
        .unwrap();
        std::fs::write(project.join("AGENTS.md"), "# Guidance\n").unwrap();
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));

        let (guidance, _) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        assert!(!report.committed, "{report:?}");
        let error = report.error.expect("failure reason");
        assert!(
            error.contains("verification-plan.json") || error.contains("verification plan"),
            "{error}"
        );
        assert!(
            !git_output(&project, &["status", "--porcelain"]).is_empty(),
            "failed lifecycle must not commit repository state"
        );
    }

    #[test]
    fn repo_state_normalization_preserves_following_comment_blocks_and_is_idempotent() {
        let content = "# Guidance\n\n## Repo state\n\n- latest commit `deadbeef`\n- dirty tree\n\n<!-- CODEGRAPH_START -->\n## CodeGraph\nKeep.\n<!-- CODEGRAPH_END -->\n";
        let once = normalize_repo_state_guidance(content);
        assert!(once.contains(REPO_STATE_NORMALIZED_SENTENCE), "{once}");
        assert!(!once.contains("deadbeef"), "{once}");
        assert!(once.contains("<!-- CODEGRAPH_START -->"), "{once}");
        assert!(once.contains("Keep."), "{once}");
        assert_eq!(normalize_repo_state_guidance(&once), once);
    }

    #[tokio::test]
    async fn archived_change_match_requires_exact_date_prefix_change_id() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let archive_dir = project.join("openspec").join("changes").join("archive");
        std::fs::create_dir_all(archive_dir.join("2026-12-01-add-login-tests")).unwrap();
        std::fs::create_dir_all(archive_dir.join("2026-12-02-add-login")).unwrap();

        let exact = find_archived_change(&project, "add-login")
            .await
            .expect("archive lookup");
        assert_eq!(
            exact.as_deref(),
            Some("openspec/changes/archive/2026-12-02-add-login")
        );

        let mismatch = find_archived_change(&project, "login")
            .await
            .expect("archive lookup");
        assert!(mismatch.is_none());

        std::fs::create_dir_all(archive_dir.join("2026-12-03-add-login")).unwrap();
        let ambiguous = find_archived_change(&project, "add-login")
            .await
            .expect_err("ambiguous archives must fail closed");
        assert!(
            ambiguous.contains("multiple exact dated archives"),
            "{ambiguous}"
        );
    }

    #[tokio::test]
    async fn spec_free_archived_change_is_allowed() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let openspec = bin.join("openspec");
        write_script(
            &openspec,
            "#!/bin/sh\nmkdir -p \"openspec/changes/archive/2026-12-23-$2\"\n",
        );

        let (guidance, _) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(report.completed, "{report:?}");
        assert!(report.archived, "{report:?}");
        assert!(report.specs_synced.is_empty(), "{report:?}");
    }

    #[tokio::test]
    async fn affected_delta_requires_canonical_spec() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let openspec = bin.join("openspec");
        write_script(
            &openspec,
            r#"#!/bin/sh
mkdir -p "openspec/changes/archive/2026-12-23-$2/specs/missing-capability"
touch "openspec/changes/archive/2026-12-23-$2/specs/missing-capability/spec.md"
"#,
        );

        let lifecycle = SystemProjectLifecycle::new()
            .with_binaries("git", openspec.display().to_string())
            .with_timeout(Duration::from_secs(10));
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        let error = report.error.expect("failure reason");
        assert!(
            error.contains("canonical spec") && error.contains("missing-capability"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn stale_canonical_requirement_fails_sync_validation() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        init_git(&project);
        let archive = project
            .join("openspec")
            .join("changes")
            .join("archive")
            .join("2026-12-23-add-lifecycle");
        let delta = archive.join("specs").join("lifecycle");
        std::fs::create_dir_all(&delta).unwrap();
        std::fs::write(
            delta.join("spec.md"),
            "## MODIFIED Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use exact synchronization.\n",
        )
        .unwrap();
        let canonical = project.join("openspec").join("specs").join("lifecycle");
        std::fs::create_dir_all(&canonical).unwrap();
        std::fs::write(
            canonical.join("spec.md"),
            "## Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use stale behavior.\n",
        )
        .unwrap();

        let report = collect_synced_specs(
            &project,
            "openspec/changes/archive/2026-12-23-add-lifecycle",
        )
        .await
        .expect_err("stale canonical spec must fail");

        assert!(report.contains("stale canonical requirement"), "{report}");
    }

    #[tokio::test]
    async fn later_archived_change_superseding_canonical_passes_for_older_archive() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let archive_root = project.join("openspec").join("changes").join("archive");
        let old_delta = archive_root
            .join("2026-12-23-add-lifecycle")
            .join("specs")
            .join("lifecycle");
        std::fs::create_dir_all(&old_delta).unwrap();
        std::fs::write(
            old_delta.join("spec.md"),
            "## ADDED Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use first generation behavior.\n",
        )
        .unwrap();
        let new_delta = archive_root
            .join("2026-12-24-update-lifecycle")
            .join("specs")
            .join("lifecycle");
        std::fs::create_dir_all(&new_delta).unwrap();
        std::fs::write(
            new_delta.join("spec.md"),
            "## MODIFIED Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use second generation behavior.\n",
        )
        .unwrap();
        let canonical = project.join("openspec").join("specs").join("lifecycle");
        std::fs::create_dir_all(&canonical).unwrap();
        std::fs::write(
            canonical.join("spec.md"),
            "## Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use second generation behavior.\n",
        )
        .unwrap();

        let affected = collect_synced_specs(
            &project,
            "openspec/changes/archive/2026-12-23-add-lifecycle",
        )
        .await
        .expect("canonical superseded by a later archive must pass");

        assert_eq!(affected, vec!["lifecycle".to_string()]);
    }

    #[tokio::test]
    async fn canonical_matching_no_archived_delta_still_fails_with_siblings() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let archive_root = project.join("openspec").join("changes").join("archive");
        let old_delta = archive_root
            .join("2026-12-23-add-lifecycle")
            .join("specs")
            .join("lifecycle");
        std::fs::create_dir_all(&old_delta).unwrap();
        std::fs::write(
            old_delta.join("spec.md"),
            "## ADDED Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use first generation behavior.\n",
        )
        .unwrap();
        let new_delta = archive_root
            .join("2026-12-24-update-lifecycle")
            .join("specs")
            .join("lifecycle");
        std::fs::create_dir_all(&new_delta).unwrap();
        std::fs::write(
            new_delta.join("spec.md"),
            "## MODIFIED Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use second generation behavior.\n",
        )
        .unwrap();
        let canonical = project.join("openspec").join("specs").join("lifecycle");
        std::fs::create_dir_all(&canonical).unwrap();
        std::fs::write(
            canonical.join("spec.md"),
            "## Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use hand-edited behavior.\n",
        )
        .unwrap();

        let error = collect_synced_specs(
            &project,
            "openspec/changes/archive/2026-12-23-add-lifecycle",
        )
        .await
        .expect_err("canonical matching no archived delta must fail");

        assert!(error.contains("stale canonical requirement"), "{error}");
    }

    #[tokio::test]
    async fn strictly_older_archive_cannot_mask_stale_canonical_requirement() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let archive_root = project.join("openspec").join("changes").join("archive");
        let old_delta = archive_root
            .join("2026-12-23-add-lifecycle")
            .join("specs")
            .join("lifecycle");
        std::fs::create_dir_all(&old_delta).unwrap();
        std::fs::write(
            old_delta.join("spec.md"),
            "## ADDED Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use old behavior.\n",
        )
        .unwrap();
        let current_delta = archive_root
            .join("2026-12-24-update-lifecycle")
            .join("specs")
            .join("lifecycle");
        std::fs::create_dir_all(&current_delta).unwrap();
        std::fs::write(
            current_delta.join("spec.md"),
            "## MODIFIED Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use new behavior.\n",
        )
        .unwrap();
        let canonical = project.join("openspec").join("specs").join("lifecycle");
        std::fs::create_dir_all(&canonical).unwrap();
        std::fs::write(
            canonical.join("spec.md"),
            "## Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use old behavior.\n",
        )
        .unwrap();

        let error = collect_synced_specs(
            &project,
            "openspec/changes/archive/2026-12-24-update-lifecycle",
        )
        .await
        .expect_err("strictly older archive must not count as supersession evidence");

        assert!(error.contains("stale canonical requirement"), "{error}");
    }

    #[tokio::test]
    async fn later_archived_removal_supersedes_older_requirement() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let archive_root = project.join("openspec").join("changes").join("archive");
        let old_delta = archive_root
            .join("2026-12-23-add-lifecycle")
            .join("specs")
            .join("lifecycle");
        std::fs::create_dir_all(&old_delta).unwrap();
        std::fs::write(
            old_delta.join("spec.md"),
            "## ADDED Requirements\n\n### Requirement: Lifecycle is exact\n\nThe lifecycle SHALL use first generation behavior.\n",
        )
        .unwrap();
        let new_delta = archive_root
            .join("2026-12-24-remove-lifecycle")
            .join("specs")
            .join("lifecycle");
        std::fs::create_dir_all(&new_delta).unwrap();
        std::fs::write(
            new_delta.join("spec.md"),
            "## REMOVED Requirements\n\n### Requirement: Lifecycle is exact\n",
        )
        .unwrap();
        let canonical = project.join("openspec").join("specs").join("lifecycle");
        std::fs::create_dir_all(&canonical).unwrap();
        std::fs::write(
            canonical.join("spec.md"),
            "## Requirements\n\n### Requirement: Other requirement\n\nAnother requirement remains.\n",
        )
        .unwrap();

        let affected = collect_synced_specs(
            &project,
            "openspec/changes/archive/2026-12-23-add-lifecycle",
        )
        .await
        .expect("later archived removal must supersede the older requirement");

        assert_eq!(affected, vec!["lifecycle".to_string()]);
    }

    #[test]
    fn synchronization_requires_exact_requirement_heading() {
        let delta = "## ADDED Requirements\n\n### Requirement: Login\n\nA login SHALL exist.\n";
        let canonical = "## Requirements\n\n### Requirement: Login Extra\n\nA login SHALL exist.\n";
        let error = validate_synced_delta("auth", delta, canonical).unwrap_err();
        assert!(
            error.contains("missing synchronized requirement `Login`"),
            "{error}"
        );
    }

    #[test]
    fn unrecognized_nonempty_delta_fails_closed() {
        let error = validate_synced_delta(
            "auth",
            "## Notes\n\nThis is not an OpenSpec delta.",
            "## Requirements\n",
        )
        .unwrap_err();
        assert!(
            error.contains("unrecognized archived delta spec"),
            "{error}"
        );
    }

    #[test]
    fn malformed_empty_delta_fails_closed() {
        let error = validate_synced_delta("auth", "  \n", "## Requirements\n").unwrap_err();
        assert!(error.contains("empty archived delta spec"), "{error}");
    }

    #[tokio::test]
    async fn second_lifecycle_run_is_an_idempotent_noop() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        std::fs::write(project.join("AGENTS.md"), "# Guidance\n\nHuman section.\n").unwrap();
        std::fs::write(
            project.join("openspec").join("config.yaml"),
            "schema: spec-driven\n\n# context is unset\n",
        )
        .unwrap();
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));

        let (guidance, _) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);
        let first = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("first lifecycle");
        assert!(first.completed, "{first:?}");
        assert!(first.committed, "{first:?}");
        let agents_after_first = std::fs::read_to_string(project.join("AGENTS.md")).unwrap();
        let log_after_first = std::fs::read_to_string(&log).unwrap();
        let head_after_first = git_output(&project, &["rev-parse", "HEAD"]);

        let second = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("second lifecycle");
        assert!(second.completed, "{second:?}");
        assert!(second.archived, "{second:?}");
        assert_eq!(second.archive_path, first.archive_path);
        assert_eq!(second.specs_synced, first.specs_synced);
        assert!(second.cleaned.is_empty(), "{second:?}");
        assert!(!second.guidance_updated, "{second:?}");
        assert!(!second.committed, "{second:?}");
        assert!(second.error.is_none(), "{second:?}");
        assert_eq!(second.branch, first.branch);
        assert_eq!(
            second.commit_sha.as_deref(),
            Some(head_after_first.as_str())
        );

        let agents_after_second = std::fs::read_to_string(project.join("AGENTS.md")).unwrap();
        assert_eq!(agents_after_second, agents_after_first);
        assert_eq!(
            agents_after_second
                .matches(&format!("- {CHANGE_ID}:"))
                .count(),
            1
        );
        assert!(agents_after_second.contains("Human section."));
        let config = std::fs::read_to_string(project.join("openspec").join("config.yaml")).unwrap();
        assert_eq!(config.matches("context: |").count(), 1, "{config}");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), log_after_first);
        assert_eq!(
            git_output(&project, &["rev-parse", "HEAD"]),
            head_after_first
        );
    }

    #[tokio::test]
    async fn missing_git_repository_fails_the_lifecycle_report() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));

        let (guidance, _) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        assert!(!report.committed, "{report:?}");
        let error = report.error.expect("failure reason");
        assert!(error.contains("not a git repository"), "{error}");
    }

    #[tokio::test]
    async fn openspec_failure_fails_the_lifecycle_report() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let openspec = bin.join("openspec");
        write_script(
            &openspec,
            "#!/bin/sh\necho 'archive exploded' >&2\nexit 1\n",
        );

        let lifecycle = SystemProjectLifecycle::new()
            .with_binaries("git", openspec.display().to_string())
            .with_timeout(Duration::from_secs(10));
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        assert!(!report.archived, "{report:?}");
        assert!(report.archive_path.is_none());
        assert!(!report.guidance_updated);
        let error = report.error.expect("failure reason");
        assert!(error.contains("archive exploded"), "{error}");
        assert!(!project.join("AGENTS.md").exists());
    }

    #[tokio::test]
    async fn openspec_timeout_fails_the_lifecycle_report() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let openspec = bin.join("openspec");
        write_script(&openspec, "#!/bin/sh\nexec sleep 5\n");

        let lifecycle = SystemProjectLifecycle::new()
            .with_binaries("git", openspec.display().to_string())
            .with_timeout(Duration::from_millis(200));
        let started = Instant::now();
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(
            started.elapsed() < Duration::from_secs(3),
            "timeout took too long: {:?}",
            started.elapsed()
        );
        assert!(!report.completed, "{report:?}");
        let error = report.error.expect("failure reason");
        assert!(error.contains("timed out"), "{error}");
    }

    #[tokio::test]
    async fn openspec_success_without_archive_directory_fails_verification() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let openspec = bin.join("openspec");
        write_script(&openspec, "#!/bin/sh\nexit 0\n");

        let lifecycle = SystemProjectLifecycle::new()
            .with_binaries("git", openspec.display().to_string())
            .with_timeout(Duration::from_secs(10));
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        assert!(!report.archived, "{report:?}");
        let error = report.error.expect("failure reason");
        assert!(error.contains("archived change directory"), "{error}");
    }

    #[tokio::test]
    async fn ticket_without_openspec_link_fails() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let lifecycle = SystemProjectLifecycle::new();
        let report = lifecycle
            .finalize_done(&Ticket::new("No linked change"), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        assert!(report.error.is_some());
    }

    #[tokio::test]
    async fn cleanup_removes_only_verified_elf_core_dumps() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        for dir in [
            ".git",
            ".unicron/memory",
            "node_modules",
            "target",
            "openspec/evidence",
            "src/deep",
        ] {
            std::fs::create_dir_all(project.join(dir)).unwrap();
        }

        // Removed verified core dumps.
        std::fs::write(project.join("core"), elf_bytes(4)).unwrap();
        std::fs::write(project.join("core.999"), elf_bytes(4)).unwrap();
        std::fs::write(project.join("src/deep/core.1"), elf_bytes(4)).unwrap();

        // Preserved: non-ELF, wrong ELF type, wrong name, skipped trees.
        std::fs::write(project.join("core.notelf"), b"not an elf").unwrap();
        std::fs::write(project.join("core.exec"), elf_bytes(2)).unwrap();
        std::fs::write(project.join("notes.core"), elf_bytes(4)).unwrap();
        std::fs::write(project.join("src/deep/evidence.log"), b"log").unwrap();
        std::fs::write(project.join(".git/core"), elf_bytes(4)).unwrap();
        std::fs::write(project.join(".unicron/memory/core"), elf_bytes(4)).unwrap();
        std::fs::write(project.join("node_modules/core"), elf_bytes(4)).unwrap();
        std::fs::write(project.join("target/core"), elf_bytes(4)).unwrap();
        std::fs::write(project.join("openspec/evidence/core"), elf_bytes(4)).unwrap();

        let cleaned = cleanup_core_dumps(&project).await.unwrap();
        assert_eq!(cleaned, vec!["core", "core.999", "src/deep/core.1"]);
        assert!(!project.join("core").exists());
        assert!(!project.join("core.999").exists());
        assert!(!project.join("src/deep/core.1").exists());
        assert!(project.join("core.notelf").exists());
        assert!(project.join("core.exec").exists());
        assert!(project.join("notes.core").exists());
        assert!(project.join("src/deep/evidence.log").exists());
        assert!(project.join(".git/core").exists());
        assert!(project.join(".unicron/memory/core").exists());
        assert!(project.join("node_modules/core").exists());
        assert!(project.join("target/core").exists());
        assert!(project.join("openspec/evidence/core").exists());
    }

    fn configure_git_identity(project: &Path) {
        for args in [
            ["config", "user.email", "test@example.invalid"],
            ["config", "user.name", "Unicron Test"],
        ] {
            let status = Command::new("git")
                .args(args)
                .current_dir(project)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
    }

    #[tokio::test]
    async fn lifecycle_commit_excludes_local_memory_files() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        std::fs::write(project.join("AGENTS.md"), "# Guidance\n").unwrap();
        let memory = project.join(".unicron/memory/implementer.md");
        std::fs::create_dir_all(memory.parent().unwrap()).unwrap();
        std::fs::write(&memory, "<!-- unicron:project-memory {} -->\n").unwrap();
        std::fs::write(project.join("README.md"), "change\n").unwrap();
        init_git(&project);
        configure_git_identity(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));
        let (guidance, _) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);

        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(report.completed, "{report:?}");
        assert!(report.committed, "{report:?}");
        assert!(memory.exists(), "memory file stays local");
        assert_eq!(
            git_output(&project, &["ls-files", "--", ".unicron/memory"]),
            "",
            "memory path must not be tracked"
        );
        let committed = git_output(
            &project,
            &["show", "--name-only", "--pretty=format:", "HEAD"],
        );
        assert!(
            !committed.contains(".unicron/memory"),
            "commit must exclude memory: {committed}"
        );
        assert!(
            committed.contains("README.md"),
            "other project changes are committed: {committed}"
        );
        assert!(
            git_output(&project, &["status", "--porcelain"]).is_empty(),
            "memory is ignored so the work tree is clean"
        );
        let exclude = std::fs::read_to_string(project.join(".git/info/exclude")).unwrap();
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
            "lookup library must be excluded too: {exclude}"
        );
    }

    #[tokio::test]
    async fn lifecycle_commit_refuses_tracked_memory_naming_the_path() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        std::fs::write(project.join("AGENTS.md"), "# Guidance\n").unwrap();
        let memory = project.join(".unicron/memory/implementer.md");
        std::fs::create_dir_all(memory.parent().unwrap()).unwrap();
        std::fs::write(&memory, "tracked memory\n").unwrap();
        init_git(&project);
        configure_git_identity(&project);
        for args in [
            vec!["add", "--", ".unicron/memory/implementer.md"],
            vec!["commit", "--quiet", "-m", "baseline"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&project)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));
        let (guidance, _) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);

        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        assert!(!report.committed, "{report:?}");
        let error = report.error.expect("failure reason");
        assert!(
            error.contains(".unicron/memory/implementer.md") && error.contains("tracked"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(&memory).unwrap(),
            "tracked memory\n",
            "tracked memory is left untouched"
        );
        assert_eq!(
            git_output(&project, &["log", "-1", "--pretty=%s"]),
            "baseline",
            "no lifecycle commit was created"
        );
    }

    #[tokio::test]
    async fn lifecycle_commit_refuses_tracked_bestpractices_lookup_naming_the_path() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        std::fs::write(project.join("AGENTS.md"), "# Guidance\n").unwrap();
        let lookup = project.join(".unicron/bestpractices/library.md");
        std::fs::create_dir_all(lookup.parent().unwrap()).unwrap();
        std::fs::write(&lookup, "tracked lookup\n").unwrap();
        init_git(&project);
        configure_git_identity(&project);
        for args in [
            vec!["add", "-f", "--", ".unicron/bestpractices/library.md"],
            vec!["commit", "--quiet", "-m", "baseline"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&project)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));
        let (guidance, _) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);

        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        assert!(!report.committed, "{report:?}");
        let error = report.error.expect("failure reason");
        assert!(
            error.contains(".unicron/bestpractices/library.md") && error.contains("tracked"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(&lookup).unwrap(),
            "tracked lookup\n",
            "tracked lookup is left untouched"
        );
        assert_eq!(
            git_output(&project, &["log", "-1", "--pretty=%s"]),
            "baseline",
            "no lifecycle commit was created"
        );
    }

    fn write_proof_marker(path: &Path, relative: &str) {
        let file = path.join(relative);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "{}").unwrap();
    }

    #[tokio::test]
    async fn runs_all_project_proofs_and_records_unrelated_failures_as_advisory() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        write_proof_marker(
            &project.join("openspec/changes").join(CHANGE_ID),
            "intent-proof.json",
        );
        write_proof_marker(
            &project.join("openspec/changes").join("bad-proof"),
            "intent-proof.json",
        );
        write_proof_marker(
            &project.join("openspec/changes/archive/2026-12-20-old-proof"),
            "proofs/IntentProofs.lean",
        );
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));

        let mut outcomes = HashMap::new();
        outcomes.insert(
            "bad-proof".to_string(),
            IntentProofResult::failed("bad-proof", "unsupported claim"),
        );
        let (guidance, guidance_calls) = recording_guidance(InitBehavior::Leave);
        let (proofs, proof_calls) = fake_proofs(outcomes);
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(report.completed, "{report:?}");
        assert!(report.committed, "{report:?}");
        assert!(report.guidance_updated, "{report:?}");
        assert!(report.codegraph_updated, "{report:?}");
        assert!(report.error.is_none(), "{report:?}");
        assert_eq!(
            report.proofs_verified,
            vec![CHANGE_ID.to_string(), "old-proof".to_string()]
        );
        assert_eq!(
            report.proof_failures,
            vec!["bad-proof: unsupported claim".to_string()]
        );
        assert_eq!(
            *proof_calls.lock().unwrap(),
            vec![
                CHANGE_ID.to_string(),
                "bad-proof".to_string(),
                "old-proof".to_string()
            ]
        );
        assert_eq!(guidance_calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn linked_proof_failure_fails_lifecycle_naming_the_change() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        write_proof_marker(
            &project.join("openspec/changes").join(CHANGE_ID),
            "intent-proof.json",
        );
        write_proof_marker(
            &project.join("openspec/changes/archive/2026-12-20-old-proof"),
            "proofs/IntentProofs.lean",
        );
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));

        let mut outcomes = HashMap::new();
        outcomes.insert(
            CHANGE_ID.to_string(),
            IntentProofResult::failed(CHANGE_ID, "forbidden axiom sorryAx"),
        );
        let (guidance, guidance_calls) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(outcomes);
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        assert!(!report.committed, "{report:?}");
        assert_eq!(
            report.proofs_verified,
            vec!["old-proof".to_string()],
            "unrelated proofs are still attempted and recorded"
        );
        assert!(guidance_calls.lock().unwrap().is_empty());
        let error = report.error.expect("failure reason");
        assert!(error.contains("proof verification failed"), "{error}");
        assert!(error.contains(CHANGE_ID), "{error}");
        assert!(error.contains("forbidden axiom sorryAx"), "{error}");
    }

    #[tokio::test]
    async fn linked_proof_is_mandatory_even_without_discovered_proof_artifacts() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));

        let mut outcomes = HashMap::new();
        outcomes.insert(
            CHANGE_ID.to_string(),
            IntentProofResult::failed(CHANGE_ID, "intent-proof manifest is missing"),
        );
        let (guidance, guidance_calls) = recording_guidance(InitBehavior::Leave);
        let (proofs, proof_calls) = fake_proofs(outcomes);
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        assert_eq!(*proof_calls.lock().unwrap(), vec![CHANGE_ID.to_string()]);
        assert!(guidance_calls.lock().unwrap().is_empty());
        let error = report.error.expect("failure reason");
        assert!(
            error.contains(CHANGE_ID) && error.contains("missing"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn proof_verification_cache_reuses_verified_results_and_invalidates_on_changes() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        let change = project.join("openspec/changes").join(CHANGE_ID);
        std::fs::create_dir_all(change.join("proofs")).unwrap();
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            change.join("intent-proof.json"),
            r#"{"change_id":"add-lifecycle","claims":[{"id":"c1","outcome_id":"o1","statement":"s","theorem":"t1","artifacts":[{"path":"src/feature.rs","kind":"built_code"}],"required_suites":["unit"]}]}"#,
        )
        .unwrap();
        std::fs::write(
            change.join("proofs/IntentProofs.lean"),
            "theorem t1 : True := by decide\n",
        )
        .unwrap();
        std::fs::write(change.join("test-results.json"), "{}").unwrap();
        std::fs::write(project.join("src/feature.rs"), "fn a() {}\n").unwrap();

        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));
        let codegraph = root.path().join("codegraph");
        write_script(
            &codegraph,
            &fake_codegraph_script(&root.path().join("cg.log")),
        );
        let (guidance, _) = recording_guidance(InitBehavior::Leave);
        let (proofs, proof_calls) = fake_proofs(HashMap::new());
        let lifecycle = SystemProjectLifecycle::new()
            .with_binaries("git", openspec.display().to_string())
            .with_codegraph_binary(codegraph.display().to_string())
            .with_guidance_initializer(guidance)
            .with_proof_verifier(proofs)
            .with_timeout(Duration::from_secs(10));

        let mut report = LifecycleReport::completed(CHANGE_ID);
        lifecycle
            .verify_project_proofs(&project, CHANGE_ID, &mut report)
            .await
            .unwrap();
        assert_eq!(report.proofs_verified, vec![CHANGE_ID.to_string()]);
        assert_eq!(proof_calls.lock().unwrap().len(), 1);

        // A clone shares the cache; unchanged inputs reuse the verified result.
        let mut reused = LifecycleReport::completed(CHANGE_ID);
        lifecycle
            .clone()
            .verify_project_proofs(&project, CHANGE_ID, &mut reused)
            .await
            .unwrap();
        assert_eq!(proof_calls.lock().unwrap().len(), 1);
        assert_eq!(reused.proofs_verified, vec![CHANGE_ID.to_string()]);

        // Claimed artifact content change invalidates the cache.
        std::fs::write(project.join("src/feature.rs"), "fn b() {}\n").unwrap();
        let mut report = LifecycleReport::completed(CHANGE_ID);
        lifecycle
            .verify_project_proofs(&project, CHANGE_ID, &mut report)
            .await
            .unwrap();
        assert_eq!(proof_calls.lock().unwrap().len(), 2);

        // Proof module change invalidates the cache.
        std::fs::write(
            change.join("proofs/IntentProofs.lean"),
            "theorem t2 : True := by decide\n",
        )
        .unwrap();
        let mut report = LifecycleReport::completed(CHANGE_ID);
        lifecycle
            .verify_project_proofs(&project, CHANGE_ID, &mut report)
            .await
            .unwrap();
        assert_eq!(proof_calls.lock().unwrap().len(), 3);

        // Test-results change invalidates the cache.
        std::fs::write(change.join("test-results.json"), r#"{"unit":null}"#).unwrap();
        let mut report = LifecycleReport::completed(CHANGE_ID);
        lifecycle
            .verify_project_proofs(&project, CHANGE_ID, &mut report)
            .await
            .unwrap();
        assert_eq!(proof_calls.lock().unwrap().len(), 4);

        // Manifest change invalidates the cache.
        std::fs::write(
            change.join("intent-proof.json"),
            r#"{"change_id":"add-lifecycle","claims":[]}"#,
        )
        .unwrap();
        let mut report = LifecycleReport::completed(CHANGE_ID);
        lifecycle
            .verify_project_proofs(&project, CHANGE_ID, &mut report)
            .await
            .unwrap();
        assert_eq!(proof_calls.lock().unwrap().len(), 5);
    }

    #[tokio::test]
    async fn unavailable_proof_verifier_refuses_lifecycle_when_proofs_exist() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        write_proof_marker(
            &project.join("openspec/changes").join(CHANGE_ID),
            "intent-proof.json",
        );
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));
        let codegraph = root.path().join("codegraph");
        write_script(
            &codegraph,
            &fake_codegraph_script(&root.path().join("cg.log")),
        );
        let (guidance, _) = recording_guidance(InitBehavior::Leave);

        let lifecycle = SystemProjectLifecycle::new()
            .with_binaries("git", openspec.display().to_string())
            .with_codegraph_binary(codegraph.display().to_string())
            .with_guidance_initializer(guidance)
            .with_timeout(Duration::from_secs(10));
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        let error = report.error.expect("failure reason");
        assert!(error.contains("not configured"), "{error}");
        assert!(error.contains(CHANGE_ID), "{error}");
        assert!(report.proofs_verified.is_empty());
    }

    #[tokio::test]
    async fn codegraph_index_is_initialized_when_absent_then_synced_on_retry() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));
        let (guidance, _) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);

        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(report.completed, "{report:?}");
        assert!(report.codegraph_updated, "{report:?}");
        assert!(project.join(".codegraph/codegraph.db").is_file());
        let codegraph_log = std::fs::read_to_string(root.path().join("codegraph.log")).unwrap();
        assert!(
            codegraph_log.contains("codegraph:init --yes"),
            "{codegraph_log}"
        );

        let second = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("second lifecycle");
        assert!(second.completed, "{second:?}");
        assert!(second.codegraph_updated);
        let codegraph_log = std::fs::read_to_string(root.path().join("codegraph.log")).unwrap();
        assert!(codegraph_log.contains("codegraph:sync"), "{codegraph_log}");
    }

    #[tokio::test]
    async fn codegraph_failure_refuses_the_lifecycle() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));
        let codegraph = root.path().join("codegraph");
        write_script(&codegraph, "#!/bin/sh\necho 'index exploded' >&2\nexit 1\n");
        let (guidance, guidance_calls) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(HashMap::new());

        let lifecycle = SystemProjectLifecycle::new()
            .with_binaries("git", openspec.display().to_string())
            .with_codegraph_binary(codegraph.display().to_string())
            .with_guidance_initializer(guidance)
            .with_proof_verifier(proofs)
            .with_timeout(Duration::from_secs(10));
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(!report.completed, "{report:?}");
        assert!(!report.codegraph_updated, "{report:?}");
        assert!(!report.committed, "{report:?}");
        assert!(guidance_calls.lock().unwrap().is_empty());
        let error = report.error.expect("failure reason");
        assert!(
            error.contains("CodeGraph") && error.contains("index exploded"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn opencode_init_updates_agents_and_preserves_lifecycle_entries() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        std::fs::write(
            project.join("AGENTS.md"),
            format!(
                "# Old guidance\n\n{LIFECYCLE_BLOCK_START}\n- earlier-change: Earlier change\n{LIFECYCLE_BLOCK_END}\n"
            ),
        )
        .unwrap();
        init_git(&project);
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));

        let (guidance, guidance_calls) = recording_guidance(InitBehavior::Rewrite(
            "# New guidance\n\nUpdated by /init.\n\n## Repo state\n\n- Latest commit `abcdef0` has uncommitted files.\n\n<!-- CODEGRAPH_START -->\n## CodeGraph\nKeep me.\n<!-- CODEGRAPH_END -->\n".to_string(),
        ));
        let (proofs, _) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);
        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");

        assert!(report.completed, "{report:?}");
        assert!(report.guidance_updated, "{report:?}");
        assert_eq!(
            *guidance_calls.lock().unwrap(),
            vec![project.display().to_string()]
        );
        let agents = std::fs::read_to_string(project.join("AGENTS.md")).unwrap();
        assert!(agents.contains("# New guidance"));
        assert!(agents.contains("Updated by /init."));
        assert!(agents.contains(REPO_STATE_NORMALIZED_SENTENCE), "{agents}");
        assert!(!agents.contains("abcdef0"), "{agents}");
        assert!(agents.contains("<!-- CODEGRAPH_START -->"), "{agents}");
        assert!(agents.contains("Keep me."), "{agents}");
        assert!(
            agents.contains("- earlier-change: Earlier change"),
            "{agents}"
        );
        assert!(
            agents.contains(&format!("- {CHANGE_ID}: {TITLE}")),
            "{agents}"
        );
        assert_eq!(
            agents.matches(&format!("- {CHANGE_ID}:")).count(),
            1,
            "{agents}"
        );
    }

    #[tokio::test]
    async fn opencode_init_receives_lifecycle_timeout_regardless_of_builder_order() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let recorded = recording_guidance_with_timeouts(InitBehavior::Leave);
        let lifecycle = SystemProjectLifecycle::new()
            .with_guidance_initializer(recorded.initializer)
            .with_command_and_opencode_timeouts(Duration::from_secs(3), Duration::from_secs(7));

        let changed = lifecycle
            .update_guidance(&project, CHANGE_ID, TITLE)
            .await
            .expect("guidance update");

        assert!(changed);
        assert_eq!(
            *recorded.timeouts.lock().unwrap(),
            vec![Duration::from_secs(7)]
        );
    }

    #[tokio::test]
    async fn opencode_init_missing_agents_or_failure_refuses_lifecycle() {
        for (behavior, expected) in [
            (InitBehavior::RemoveAgents, "is missing"),
            (
                InitBehavior::Fail("init blew up".to_string()),
                "OpenCode `/init` failed",
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let project = root.path().join("project");
            std::fs::create_dir_all(&project).unwrap();
            write_project_change(&project);
            std::fs::write(project.join("AGENTS.md"), "# Guidance\n").unwrap();
            init_git(&project);
            let bin = root.path().join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let log = root.path().join("openspec.log");
            let openspec = bin.join("openspec");
            write_script(&openspec, &fake_archive_script(&log));

            let (guidance, _) = recording_guidance(behavior);
            let (proofs, _) = fake_proofs(HashMap::new());
            let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);
            let report = lifecycle
                .finalize_done(&ticket(), &project)
                .await
                .expect("lifecycle report");

            assert!(!report.completed, "{report:?}");
            assert!(!report.guidance_updated, "{report:?}");
            assert!(!report.committed, "{report:?}");
            let error = report.error.expect("failure reason");
            assert!(
                error.contains(expected),
                "expected `{expected}` in `{error}`"
            );
            if expected == "is missing" {
                assert!(error.contains("AGENTS.md"), "{error}");
            }
        }
    }

    #[tokio::test]
    async fn lifecycle_report_records_baseline_from_earliest_change_commit_and_final_commit_sha() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        write_proof_marker(
            &project.join("openspec/changes").join(CHANGE_ID),
            "intent-proof.json",
        );
        std::fs::write(project.join("README.md"), "baseline\n").unwrap();
        init_git(&project);
        configure_git_identity(&project);
        for args in [
            vec!["add", "-A"],
            vec!["commit", "--quiet", "-m", "baseline"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&project)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        let baseline = git_output(&project, &["rev-parse", "HEAD"]);

        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.path().join("openspec.log");
        let openspec = bin.join("openspec");
        write_script(&openspec, &fake_archive_script(&log));
        let (guidance, _) = recording_guidance(InitBehavior::Leave);
        let (proofs, _) = fake_proofs(HashMap::new());
        let lifecycle = test_lifecycle(root.path(), &openspec, guidance, proofs);

        // Checkpoint work after the baseline: the earliest matching change
        // commit's parent is the baseline.
        std::fs::write(project.join("README.md"), "ticket change\n").unwrap();
        lifecycle
            .checkpoint_implementation(&ticket(), &project)
            .await
            .expect("checkpoint succeeds");
        assert_eq!(git_output(&project, &["rev-parse", "HEAD^"],), baseline);

        let report = lifecycle
            .finalize_done(&ticket(), &project)
            .await
            .expect("lifecycle report");
        assert!(report.completed, "{report:?}");
        assert_eq!(report.base_commit_sha.as_deref(), Some(baseline.as_str()));
        let final_sha = git_output(&project, &["rev-parse", "HEAD"]);
        assert_eq!(report.commit_sha.as_deref(), Some(final_sha.as_str()));
        assert_ne!(report.base_commit_sha.as_deref(), Some(final_sha.as_str()));
        assert_eq!(
            git_output(&project, &["log", "-1", "--pretty=%s"]),
            format!("unicron: complete {CHANGE_ID}")
        );
    }

    #[tokio::test]
    async fn checkpoint_commits_project_work_with_identity_and_excludes_unicron() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_project_change(&project);
        std::fs::write(project.join("README.md"), "implementation work\n").unwrap();
        let memory = project.join(".unicron/memory/implementer.md");
        std::fs::create_dir_all(memory.parent().unwrap()).unwrap();
        std::fs::write(&memory, "local memory\n").unwrap();
        let internal_note = project.join(".unicron/notes.txt");
        std::fs::write(&internal_note, "internal state\n").unwrap();
        init_git(&project);
        let lifecycle = SystemProjectLifecycle::new().with_timeout(Duration::from_secs(10));

        lifecycle
            .checkpoint_implementation(&ticket(), &project)
            .await
            .expect("checkpoint succeeds");

        assert_eq!(
            git_output(&project, &["log", "-1", "--pretty=%s"]),
            format!("unicron: checkpoint {CHANGE_ID}")
        );
        assert_eq!(
            git_output(&project, &["log", "-1", "--pretty=%an <%ae>"]),
            "Unicron <unicron@localhost>"
        );
        let committed = git_output(
            &project,
            &["show", "--name-only", "--pretty=format:", "HEAD"],
        );
        assert!(committed.contains("README.md"), "{committed}");
        assert!(
            !committed.contains(".unicron"),
            "checkpoint must exclude all .unicron state: {committed}"
        );
        assert_eq!(
            git_output(&project, &["ls-files", "--", ".unicron"]),
            "",
            "no .unicron paths may be tracked"
        );
        assert!(memory.exists(), "local memory stays on disk");
        assert!(internal_note.exists(), "internal state stays on disk");
    }

    #[tokio::test]
    async fn checkpoint_refuses_pre_staged_unicron_internal_state() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("README.md"), "baseline\n").unwrap();
        init_git(&project);
        configure_git_identity(&project);
        for args in [
            vec!["add", "--", "README.md"],
            vec!["commit", "--quiet", "-m", "baseline"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&project)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }

        write_project_change(&project);
        std::fs::write(project.join("README.md"), "implementation work\n").unwrap();
        let internal_note = project.join(".unicron/notes.txt");
        std::fs::create_dir_all(internal_note.parent().unwrap()).unwrap();
        std::fs::write(&internal_note, "internal state\n").unwrap();
        let status = Command::new("git")
            .args(["add", "--", ".unicron/notes.txt"])
            .current_dir(&project)
            .status()
            .unwrap();
        assert!(status.success(), "staging .unicron/notes.txt");
        let head_before = git_output(&project, &["rev-parse", "HEAD"]);

        let lifecycle = SystemProjectLifecycle::new().with_timeout(Duration::from_secs(10));
        let error = lifecycle
            .checkpoint_implementation(&ticket(), &project)
            .await
            .expect_err("pre-staged .unicron state must be refused");
        assert!(
            error.contains("staged") && error.contains(".unicron/notes.txt"),
            "{error}"
        );
        assert!(
            error.contains("unicron state"),
            "error must identify internal unicron state: {error}"
        );
        assert_eq!(
            git_output(&project, &["rev-parse", "HEAD"]),
            head_before,
            "refused checkpoint must not create a commit"
        );
        let committed = git_output(
            &project,
            &["show", "--name-only", "--pretty=format:", "HEAD"],
        );
        assert!(
            !committed.contains(".unicron"),
            "checkpoint must not commit .unicron state: {committed}"
        );
        assert_eq!(
            git_output(&project, &["ls-files", "--", ".unicron"]),
            ".unicron/notes.txt",
            "pre-staged internal state stays staged but uncommitted"
        );
        assert!(internal_note.exists(), "internal state stays on disk");
    }

    #[tokio::test]
    async fn checkpoint_on_clean_tree_is_a_successful_noop() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("README.md"), "baseline\n").unwrap();
        init_git(&project);
        configure_git_identity(&project);
        for args in [
            vec!["add", "--", "README.md"],
            vec!["commit", "--quiet", "-m", "baseline"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&project)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        let head_before = git_output(&project, &["rev-parse", "HEAD"]);
        let lifecycle = SystemProjectLifecycle::new().with_timeout(Duration::from_secs(10));

        lifecycle
            .checkpoint_implementation(&ticket(), &project)
            .await
            .expect("clean checkpoint succeeds");

        assert_eq!(
            git_output(&project, &["rev-parse", "HEAD"]),
            head_before,
            "clean tree must not create a commit"
        );
        assert_eq!(
            git_output(&project, &["log", "-1", "--pretty=%s"]),
            "baseline"
        );
        assert!(
            git_output(&project, &["status", "--porcelain"]).is_empty(),
            "work tree stays clean"
        );
    }

    #[tokio::test]
    async fn checkpoint_outside_git_repository_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("README.md"), "not a repo\n").unwrap();
        let lifecycle = SystemProjectLifecycle::new().with_timeout(Duration::from_secs(10));

        let error = lifecycle
            .checkpoint_implementation(&ticket(), &project)
            .await
            .expect_err("outside a git repository must fail");
        assert!(error.contains("not a git repository"), "{error}");
    }

    #[tokio::test]
    async fn checkpoint_requires_linked_change_and_directory_project_root() {
        let lifecycle = SystemProjectLifecycle::new();
        let error = lifecycle
            .checkpoint_implementation(&Ticket::new("unlinked"), Path::new("/tmp"))
            .await
            .expect_err("unlinked ticket must fail");
        assert!(error.contains("no linked OpenSpec change"), "{error}");

        let empty = Ticket::for_openspec_change("empty link", "", "proposal");
        let error = lifecycle
            .checkpoint_implementation(&empty, Path::new("/tmp"))
            .await
            .expect_err("empty change id must fail");
        assert!(error.contains("empty"), "{error}");

        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("not-a-directory");
        std::fs::write(&file, "file\n").unwrap();
        let error = lifecycle
            .checkpoint_implementation(&ticket(), &file)
            .await
            .expect_err("non-directory project root must fail");
        assert!(error.contains("not an accessible directory"), "{error}");
    }
}
