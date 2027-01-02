//! Ticket changed files and side-by-side diff data (SSR only).
//!
//! Provenance: a Done ticket compares its committed lifecycle baseline/head
//! (or a legacy baseline derived from the earliest `unicron: checkpoint/
//! complete <change-id>` commit parent) to the head commit. Active tickets
//! compare the earliest matching commit parent (or current `HEAD`) to the
//! working tree, including staged/unstaged changes and untracked non-ignored
//! files. All git invocations are direct argument vectors (no shell), with
//! validated commit shas and confined repository-relative paths.
//!
//! Sensitive read boundaries: paths are syntax-validated, must be present in
//! the ticket's changed-file list, and must canonicalize under the project
//! root (rejecting traversal and symlink escapes). Diffs are bounded per file
//! and per displayed hunk/line count.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use unicron_core::{Status, Ticket};

use crate::dto::{
    ChangedFileDto, DiffHunkDto, DiffLineDto, FileDiffDto, MutationError, TicketChangesDto,
};

/// Maximum changed files returned in one ticket listing.
pub const MAX_CHANGED_FILES: usize = 200;
/// Maximum raw bytes of a single file diff (and of a bounded file read).
pub const MAX_FILE_DIFF_BYTES: usize = 512 * 1024;
/// Maximum combined bytes read for git diff/list output and untracked files.
pub const MAX_TOTAL_DIFF_BYTES: usize = 2 * 1024 * 1024;
/// Maximum displayed diff lines (across hunks) per file.
pub const MAX_DIFF_LINES: usize = 2000;
/// Maximum displayed hunks per file.
pub const MAX_DIFF_HUNKS: usize = 2000;

const ERROR_LIMIT: usize = 16 * 1024;

/// The git binary used by this module. Defaults to `git` on PATH; overridable
/// with `UNICRON_GIT_BIN` for custom installs/tests, matching the lifecycle's
/// configurable git binary.
pub fn git_bin() -> String {
    std::env::var("UNICRON_GIT_BIN")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "git".to_string())
}

/// Validate a full lowercase 40-hex commit sha before it is passed as a git
/// argument.
pub fn is_valid_sha(sha: &str) -> bool {
    sha.len() == 40
        && sha
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Validate a repository-relative changed path before any filesystem or git
/// path argument use: rejects emptiness, absolute paths, backslashes, NUL,
/// `.`/`..` segments, and `.git`/`.unicron` components anywhere.
pub fn validate_changed_path(raw: &str) -> Result<(), String> {
    if raw.is_empty() {
        return Err("changed file path is empty".to_string());
    }
    if raw.trim() != raw {
        return Err("changed file path has leading or trailing whitespace".to_string());
    }
    if raw.contains('\0') {
        return Err("changed file path contains NUL".to_string());
    }
    if raw.contains('\\') {
        return Err("changed file path contains a backslash".to_string());
    }
    if raw.starts_with('/') || Path::new(raw).is_absolute() {
        return Err("changed file path must be relative".to_string());
    }
    if raw.ends_with('/') {
        return Err("changed file path must name a file".to_string());
    }
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err("changed file path contains a parent or empty segment".to_string());
        }
        if segment == ".git" || segment == ".unicron" {
            return Err("changed file path targets an excluded internal directory".to_string());
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiffScope {
    baseline_sha: String,
    /// `Some` for Done tickets (committed base..head); `None` means compare
    /// the baseline commit to the working tree.
    head_sha: Option<String>,
    include_working_tree: bool,
}

#[derive(Debug, Default)]
struct ChangesContext {
    dto: TicketChangesDto,
    scope: Option<DiffScope>,
}

/// List the changed files for a ticket. Repo/git/provenance failures are
/// represented as `error: Some(...)` in the returned DTO so the UI can show
/// them gracefully.
pub async fn list_ticket_changes(project_root: &Path, ticket: &Ticket) -> TicketChangesDto {
    collect_changes(project_root, ticket).await.dto
}

/// Fetch the bounded unified diff for one path that appears in the ticket's
/// changed-file listing. Invalid paths and paths outside the listing are
/// refused before any content is read.
pub async fn ticket_file_diff(
    project_root: &Path,
    ticket: &Ticket,
    path: &str,
) -> Result<FileDiffDto, MutationError> {
    validate_changed_path(path).map_err(|error| MutationError::new("invalid_input", error))?;

    let context = collect_changes(project_root, ticket).await;
    let dto = &context.dto;
    if let Some(error) = &dto.error {
        return Err(MutationError::new("not_found", error.clone()));
    }
    let Some(scope) = context.scope.as_ref() else {
        return Err(MutationError::new(
            "not_found",
            format!("changed files are unavailable for ticket {}", ticket.id),
        ));
    };
    if !is_valid_sha(&scope.baseline_sha)
        || scope
            .head_sha
            .as_deref()
            .is_some_and(|sha| !is_valid_sha(sha))
    {
        return Err(MutationError::new(
            "invalid_state",
            "resolved baseline/head commit sha is invalid",
        ));
    }
    let Some(file) = dto.files.iter().find(|file| file.path == path) else {
        return Err(MutationError::new(
            "not_found",
            format!("`{path}` is not a changed file for this ticket"),
        ));
    };

    // Confinement: canonicalize the path under the project root; reject
    // traversal and symlink escapes before reading the file or invoking git.
    let confined = confine_under_root(project_root, path)
        .await
        .map_err(|error| MutationError::new("invalid_input", error))?;

    let mut result = FileDiffDto {
        path: file.path.clone(),
        old_path: file.old_path.clone(),
        status: file.status.clone(),
        binary: file.binary,
        truncated: file.truncated,
        hunks: Vec::new(),
    };

    if file.binary {
        return Ok(result);
    }

    let git = git_bin();
    let mut pathspec = vec![file.path.clone()];
    if let Some(old_path) = &file.old_path {
        validate_changed_path(old_path)
            .map_err(|error| MutationError::new("invalid_input", error))?;
        if old_path != &file.path {
            pathspec.push(old_path.clone());
        }
    }

    let args = diff_file_args(scope, &pathspec);
    let output = run_git_bounded(project_root, &git, &args, MAX_FILE_DIFF_BYTES)
        .await
        .map_err(|error| MutationError::new("invalid_state", error))?;
    if !output.success {
        return Err(MutationError::new(
            "invalid_state",
            command_failure(&git, &args, &output),
        ));
    }

    if raw_diff_is_binary(&output.stdout) {
        result.binary = true;
        result.truncated |= output.truncated;
        return Ok(result);
    }

    if output.stdout.is_empty() {
        // Untracked added files are absent from `git diff`; synthesize an
        // all-added hunk from a bounded read of the (already confined) file.
        if file.status == "added" && scope.include_working_tree {
            let (bytes, file_truncated) =
                read_file_bounded(&confined, MAX_FILE_DIFF_BYTES)
                    .await
                    .map_err(|error| MutationError::new("not_found", error))?;
            if detect_binary(&bytes) {
                result.binary = true;
                result.truncated |= file_truncated;
                return Ok(result);
            }
            let mut lines = split_text_lines(&bytes);
            if lines.len() > MAX_DIFF_LINES {
                lines.truncate(MAX_DIFF_LINES);
                result.truncated = true;
            }
            result.hunks = synthesize_added_hunk(lines);
            result.truncated |= file_truncated;
            return Ok(result);
        }
        // Deleted files are normally emitted by git diff; fall back to reading
        // the baseline blob and synthesizing an all-deleted hunk.
        if file.status == "deleted" {
            let show_path = file.old_path.as_deref().unwrap_or(&file.path);
            let show_args = vec![
                "-c".to_string(),
                "core.quotepath=false".to_string(),
                "show".to_string(),
                format!("{}:{show_path}", scope.baseline_sha),
            ];
            if let Ok(show) =
                run_git_bounded(project_root, &git, &show_args, MAX_FILE_DIFF_BYTES).await
                && show.success
            {
                if detect_binary(&show.stdout) {
                    result.binary = true;
                    result.truncated |= show.truncated;
                    return Ok(result);
                }
                let mut lines = split_text_lines(&show.stdout);
                if lines.len() > MAX_DIFF_LINES {
                    lines.truncate(MAX_DIFF_LINES);
                    result.truncated = true;
                }
                result.hunks = synthesize_deleted_hunk(lines);
                result.truncated |= show.truncated;
                return Ok(result);
            }
        }
        result.truncated |= output.truncated;
        return Ok(result);
    }

    let parsed = parse_unified_diff(&output.stdout, output.truncated);
    result.hunks = parsed.hunks;
    result.binary = parsed.binary;
    result.truncated |= parsed.truncated;
    Ok(result)
}

async fn collect_changes(project_root: &Path, ticket: &Ticket) -> ChangesContext {
    let mut context = ChangesContext::default();
    let Some(change_id) = ticket.openspec.as_ref().map(|link| link.change_id.clone()) else {
        context.dto.error = Some("ticket has no linked OpenSpec change".to_string());
        return context;
    };

    let git = git_bin();
    if let Err(error) = ensure_git_repo(project_root, &git).await {
        context.dto.error = Some(error);
        return context;
    }
    let scope = match resolve_provenance(project_root, &git, ticket, &change_id).await {
        Ok(scope) => scope,
        Err(error) => {
            context.dto.error = Some(error);
            return context;
        }
    };
    if !is_valid_sha(&scope.baseline_sha)
        || scope
            .head_sha
            .as_deref()
            .is_some_and(|sha| !is_valid_sha(sha))
    {
        context.dto.error = Some("resolved baseline/head commit sha is invalid".to_string());
        return context;
    }

    context.dto.baseline_sha = Some(scope.baseline_sha.clone());
    context.dto.head_sha = scope.head_sha.clone();

    let range = revision_range(&scope);
    let name_args = diff_list_args("--name-status", &range);
    let name_output =
        match run_git_bounded(project_root, &git, &name_args, MAX_TOTAL_DIFF_BYTES).await {
            Ok(output) => output,
            Err(error) => {
                context.dto.error = Some(error);
                return context;
            }
        };
    if !name_output.success {
        context.dto.error = Some(command_failure(&git, &name_args, &name_output));
        return context;
    }
    let mut truncated = name_output.truncated;

    let num_args = diff_list_args("--numstat", &range);
    let num_output =
        match run_git_bounded(project_root, &git, &num_args, MAX_TOTAL_DIFF_BYTES).await {
            Ok(output) => output,
            Err(error) => {
                context.dto.error = Some(error);
                return context;
            }
        };
    if !num_output.success {
        context.dto.error = Some(command_failure(&git, &num_args, &num_output));
        return context;
    }
    truncated |= num_output.truncated;

    let mut files = merge_changed_files(&name_output.stdout, &num_output.stdout);

    if scope.include_working_tree {
        let ls_args = vec![
            "-c".to_string(),
            "core.quotepath=false".to_string(),
            "ls-files".to_string(),
            "--others".to_string(),
            "--exclude-standard".to_string(),
            "-z".to_string(),
        ];
        match run_git_bounded(project_root, &git, &ls_args, MAX_TOTAL_DIFF_BYTES).await {
            Ok(output) if output.success => {
                truncated |= output.truncated;
                let mut untracked_budget = MAX_TOTAL_DIFF_BYTES;
                for path in parse_nul_paths(&output.stdout) {
                    if validate_changed_path(&path).is_err() || files.contains_key(&path) {
                        continue;
                    }
                    let info = inspect_untracked(project_root, &path, untracked_budget).await;
                    untracked_budget = untracked_budget.saturating_sub(MAX_FILE_DIFF_BYTES);
                    files.insert(
                        path.clone(),
                        ChangedFileDto {
                            path,
                            old_path: None,
                            status: "added".to_string(),
                            additions: info.additions,
                            deletions: 0,
                            binary: info.binary,
                            truncated: info.truncated,
                        },
                    );
                }
            }
            Ok(output) => {
                context.dto.error = Some(command_failure(&git, &ls_args, &output));
            }
            Err(error) => {
                context.dto.error = Some(format!("listing untracked files failed: {error}"));
            }
        }
    }

    let mut files: Vec<ChangedFileDto> = files.into_values().collect();
    files.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.status.cmp(&right.status))
            .then_with(|| left.old_path.cmp(&right.old_path))
    });
    if files.len() > MAX_CHANGED_FILES {
        files.truncate(MAX_CHANGED_FILES);
        truncated = true;
    }
    context.dto.files = files;
    context.dto.truncated = truncated;
    context.scope = Some(scope);
    context
}

async fn ensure_git_repo(project_root: &Path, git: &str) -> Result<(), String> {
    let args = vec![
        "-c".to_string(),
        "core.quotepath=false".to_string(),
        "rev-parse".to_string(),
        "--is-inside-work-tree".to_string(),
    ];
    let output = run_git_bounded(project_root, git, &args, 4096).await?;
    if !output.success {
        return Err(format!(
            "project `{}` is not a git repository: {}",
            project_root.display(),
            command_failure(git, &args, &output)
        ));
    }
    if String::from_utf8_lossy(&output.stdout).trim() != "true" {
        return Err(format!(
            "project `{}` is not a git work tree",
            project_root.display()
        ));
    }
    Ok(())
}

async fn resolve_provenance(
    project_root: &Path,
    git: &str,
    ticket: &Ticket,
    change_id: &str,
) -> Result<DiffScope, String> {
    let done = ticket.status == Status::Done
        || ticket
            .lifecycle
            .as_ref()
            .is_some_and(|lifecycle| lifecycle.completed);
    let matching = matching_change_commits(project_root, git, change_id).await?;
    let latest_match = matching.first().cloned();
    let earliest_match = matching.last().cloned();

    let lifecycle = ticket.lifecycle.as_ref();
    let lifecycle_head = lifecycle
        .and_then(|report| report.commit_sha.as_deref())
        .filter(|sha| is_valid_sha(sha))
        .map(str::to_string);
    let verified_lifecycle_head = match lifecycle_head.as_deref() {
        Some(sha) => rev_parse_commit(project_root, git, sha).await,
        None => None,
    };
    let lifecycle_base = lifecycle
        .and_then(|report| report.base_commit_sha.as_deref())
        .filter(|sha| is_valid_sha(sha))
        .map(str::to_string);
    let mut baseline = match lifecycle_base.as_deref() {
        Some(sha) => rev_parse_commit(project_root, git, sha).await,
        None => None,
    };
    if baseline.is_none()
        && let Some(earliest) = earliest_match.as_deref()
    {
        baseline = parent_commit(project_root, git, earliest).await;
    }

    if done {
        let head = match verified_lifecycle_head.clone() {
            Some(sha) => Some(sha),
            None => match latest_match.as_deref() {
                Some(sha) => rev_parse_commit(project_root, git, sha).await,
                None => None,
            }
            .or(head_commit(project_root, git).await),
        };
        let Some(head) = head else {
            return Err("repository has no commits to compare".to_string());
        };
        if baseline.is_none()
            && let Some(sha) = verified_lifecycle_head.as_deref()
        {
            baseline = parent_commit(project_root, git, sha).await;
        }
        if baseline.is_none() {
            // Fallback: HEAD (no provenance beyond the current commit).
            baseline = Some(head.clone());
        }
        let baseline = baseline.expect("baseline resolved for done ticket");
        Ok(DiffScope {
            baseline_sha: baseline,
            head_sha: Some(head),
            include_working_tree: false,
        })
    } else {
        if baseline.is_none() {
            baseline = head_commit(project_root, git).await;
        }
        let Some(baseline) = baseline else {
            return Err("repository has no commits to compare".to_string());
        };
        Ok(DiffScope {
            baseline_sha: baseline,
            head_sha: None,
            include_working_tree: true,
        })
    }
}

async fn matching_change_commits(
    project_root: &Path,
    git: &str,
    change_id: &str,
) -> Result<Vec<String>, String> {
    let checkpoint = format!("unicron: checkpoint {change_id}");
    let complete = format!("unicron: complete {change_id}");
    let args = vec![
        "-c".to_string(),
        "core.quotepath=false".to_string(),
        "log".to_string(),
        "--format=%H%x09%s".to_string(),
    ];
    let output = run_git_bounded(project_root, git, &args, MAX_TOTAL_DIFF_BYTES).await?;
    if !output.success {
        return Err(command_failure(git, &args, &output));
    }
    let mut heads = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Some((sha, subject)) = line.split_once('\t') else {
            continue;
        };
        let sha = sha.trim();
        let subject = subject.trim_end_matches('\r').trim();
        if (subject == checkpoint || subject == complete) && is_valid_sha(sha) {
            heads.push(sha.to_string());
        }
    }
    Ok(heads)
}

async fn rev_parse_commit(project_root: &Path, git: &str, sha: &str) -> Option<String> {
    if !is_valid_sha(sha) {
        return None;
    }
    let args = vec![
        "rev-parse".to_string(),
        "--verify".to_string(),
        "--quiet".to_string(),
        format!("{sha}^{{commit}}"),
    ];
    let output = run_git_bounded(project_root, git, &args, 4096).await.ok()?;
    if !output.success || output.truncated {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    is_valid_sha(&value).then_some(value)
}

async fn parent_commit(project_root: &Path, git: &str, sha: &str) -> Option<String> {
    if !is_valid_sha(sha) {
        return None;
    }
    let args = vec![
        "rev-parse".to_string(),
        "--verify".to_string(),
        "--quiet".to_string(),
        format!("{sha}^"),
    ];
    let output = run_git_bounded(project_root, git, &args, 4096).await.ok()?;
    if !output.success || output.truncated {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    is_valid_sha(&value).then_some(value)
}

async fn head_commit(project_root: &Path, git: &str) -> Option<String> {
    let args = vec![
        "rev-parse".to_string(),
        "--verify".to_string(),
        "--quiet".to_string(),
        "HEAD".to_string(),
    ];
    let output = run_git_bounded(project_root, git, &args, 4096).await.ok()?;
    if !output.success || output.truncated {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    is_valid_sha(&value).then_some(value)
}

fn revision_range(scope: &DiffScope) -> String {
    match &scope.head_sha {
        Some(head) => format!("{}..{head}", scope.baseline_sha),
        None => scope.baseline_sha.clone(),
    }
}

fn diff_list_args(option: &str, range: &str) -> Vec<String> {
    vec![
        "-c".to_string(),
        "core.quotepath=false".to_string(),
        "diff".to_string(),
        option.to_string(),
        "-z".to_string(),
        "--find-renames".to_string(),
        "--no-ext-diff".to_string(),
        "--no-textconv".to_string(),
        "--no-color".to_string(),
        range.to_string(),
        "--".to_string(),
    ]
}

fn diff_file_args(scope: &DiffScope, pathspec: &[String]) -> Vec<String> {
    let mut args = vec![
        "-c".to_string(),
        "core.quotepath=false".to_string(),
        "diff".to_string(),
        "--no-ext-diff".to_string(),
        "--no-textconv".to_string(),
        "--no-color".to_string(),
        "--find-renames".to_string(),
        "-U3".to_string(),
        revision_range(scope),
        "--".to_string(),
    ];
    args.extend(pathspec.iter().cloned());
    args
}

fn git_command(program: &str, args: &[String], root: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_EXTERNAL_DIFF")
        .env_remove("GIT_DIFF_OPTS")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for variable in unicron_config::opencode::HUMAN_CREDENTIAL_ENV_VARS {
        command.env_remove(variable);
    }
    command
}

struct BoundedOutput {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    truncated: bool,
    success: bool,
}

async fn run_git_bounded(
    root: &Path,
    program: &str,
    args: &[String],
    stdout_limit: usize,
) -> Result<BoundedOutput, String> {
    let mut command = git_command(program, args, root);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("failed to start `{program}`: {error}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("`{program}` stdout pipe unavailable"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("`{program}` stderr pipe unavailable"))?;
    let stderr_task = tokio::spawn(async move {
        read_capped(&mut stderr, ERROR_LIMIT)
            .await
            .unwrap_or_default()
    });

    let mut out = read_capped(&mut stdout, stdout_limit)
        .await
        .map_err(|error| format!("reading `{program}` output failed: {error}"))?;
    let truncated = out.len() > stdout_limit;
    if truncated {
        out.truncate(stdout_limit);
        let _ = child.start_kill();
    }
    let err = stderr_task.await.unwrap_or_default();
    let status = child
        .wait()
        .await
        .map_err(|error| format!("waiting for `{program}` failed: {error}"))?;
    Ok(BoundedOutput {
        stdout: out,
        stderr: err,
        truncated,
        success: truncated || status.success(),
    })
}

async fn read_capped<R>(reader: &mut R, limit: usize) -> std::io::Result<Vec<u8>>
where
    R: AsyncReadExt + Unpin,
{
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let target = limit.saturating_add(1);
    while buffer.len() < target {
        let remaining = target - buffer.len();
        let read_len = remaining.min(chunk.len());
        let read = reader.read(&mut chunk[..read_len]).await?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    Ok(buffer)
}

fn command_failure(program: &str, args: &[String], output: &BoundedOutput) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    let detail = if detail.is_empty() {
        "command failed without stderr".to_string()
    } else {
        detail.chars().take(2000).collect()
    };
    format!("`{program} {}` failed: {detail}", args.join(" "))
}

async fn confine_under_root(root: &Path, relative: &str) -> Result<PathBuf, String> {
    validate_changed_path(relative)?;
    let root_canon = tokio::fs::canonicalize(root)
        .await
        .map_err(|error| format!("resolving project root `{}`: {error}", root.display()))?;
    let candidate = root_canon.join(relative);
    match tokio::fs::canonicalize(&candidate).await {
        Ok(real) => {
            if !real.starts_with(&root_canon) {
                return Err("changed file path resolves outside the project root".to_string());
            }
            Ok(real)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Deleted files and dangling symlinks may not canonicalize. Reject
            // a symlink entry itself, then check the nearest existing ancestor
            // stays inside the root.
            if let Ok(metadata) = tokio::fs::symlink_metadata(&candidate).await
                && metadata.file_type().is_symlink()
            {
                return Err("changed file path is a symlink that does not resolve".to_string());
            }
            let mut ancestor = candidate.parent();
            while let Some(current) = ancestor {
                if let Ok(canon) = tokio::fs::canonicalize(current).await {
                    if !canon.starts_with(&root_canon) {
                        return Err(
                            "changed file path resolves outside the project root".to_string()
                        );
                    }
                    return Ok(candidate);
                }
                ancestor = current.parent();
            }
            Err("changed file path has no existing parent under the project root".to_string())
        }
        Err(error) => Err(format!("resolving changed file path: {error}")),
    }
}

/// Parse a NUL-separated list of repository paths.
fn parse_nul_paths(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|token| !token.is_empty())
        .map(|token| String::from_utf8_lossy(token).into_owned())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawNameStatus {
    status_code: String,
    old_path: Option<String>,
    path: String,
}

fn parse_name_status_z(bytes: &[u8]) -> Vec<RawNameStatus> {
    let tokens: Vec<&[u8]> = bytes.split(|byte| *byte == 0).collect();
    let mut entries = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index].is_empty() {
            index += 1;
            continue;
        }
        let status_code = String::from_utf8_lossy(tokens[index]).into_owned();
        index += 1;
        let kind = status_code
            .chars()
            .next()
            .unwrap_or('M')
            .to_ascii_uppercase();
        if matches!(kind, 'R' | 'C') {
            if index + 1 >= tokens.len() {
                break;
            }
            let old_path = String::from_utf8_lossy(tokens[index]).into_owned();
            index += 1;
            let path = String::from_utf8_lossy(tokens[index]).into_owned();
            index += 1;
            entries.push(RawNameStatus {
                status_code,
                old_path: Some(old_path),
                path,
            });
        } else {
            if index >= tokens.len() {
                break;
            }
            let path = String::from_utf8_lossy(tokens[index]).into_owned();
            index += 1;
            entries.push(RawNameStatus {
                status_code,
                old_path: None,
                path,
            });
        }
    }
    entries
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawNumstat {
    old_path: Option<String>,
    path: String,
    additions: u32,
    deletions: u32,
    binary: bool,
}

fn parse_numstat_z(bytes: &[u8]) -> Vec<RawNumstat> {
    let tokens: Vec<&[u8]> = bytes.split(|byte| *byte == 0).collect();
    let mut entries = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        if token.is_empty() {
            index += 1;
            continue;
        }
        let mut fields = token.splitn(3, |byte| *byte == b'\t');
        let additions_field = fields.next().unwrap_or(&[]);
        let deletions_field = fields.next().unwrap_or(&[]);
        let third = fields.next().unwrap_or(&[]);
        let binary = additions_field == b"-" || deletions_field == b"-";
        let additions = parse_numstat_count(additions_field);
        let deletions = parse_numstat_count(deletions_field);
        if third.is_empty() {
            // Rename/copy form: `adds\tdels\t\0old\0new\0`.
            if index + 2 >= tokens.len() {
                break;
            }
            let old_path = String::from_utf8_lossy(tokens[index + 1]).into_owned();
            let path = String::from_utf8_lossy(tokens[index + 2]).into_owned();
            entries.push(RawNumstat {
                old_path: Some(old_path),
                path,
                additions,
                deletions,
                binary,
            });
            index += 3;
        } else {
            let path = String::from_utf8_lossy(third).into_owned();
            entries.push(RawNumstat {
                old_path: None,
                path,
                additions,
                deletions,
                binary,
            });
            index += 1;
        }
    }
    entries
}

fn parse_numstat_count(field: &[u8]) -> u32 {
    if field == b"-" {
        return 0;
    }
    std::str::from_utf8(field)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

fn status_from_code(code: &str) -> String {
    match code.chars().next().unwrap_or('M').to_ascii_uppercase() {
        'A' | 'C' => "added",
        'D' => "deleted",
        'R' => "renamed",
        'T' => "typechange",
        _ => "modified",
    }
    .to_string()
}

fn merge_changed_files(
    name_bytes: &[u8],
    numstat_bytes: &[u8],
) -> BTreeMap<String, ChangedFileDto> {
    let mut files = BTreeMap::new();
    for entry in parse_name_status_z(name_bytes) {
        if validate_changed_path(&entry.path).is_err() {
            continue;
        }
        let old_path = entry
            .old_path
            .filter(|old| validate_changed_path(old).is_ok());
        files.insert(
            entry.path.clone(),
            ChangedFileDto {
                path: entry.path,
                old_path,
                status: status_from_code(&entry.status_code),
                additions: 0,
                deletions: 0,
                binary: false,
                truncated: false,
            },
        );
    }
    for entry in parse_numstat_z(numstat_bytes) {
        if validate_changed_path(&entry.path).is_err() {
            continue;
        }
        let old_path = entry
            .old_path
            .filter(|old| validate_changed_path(old).is_ok());
        if let Some(file) = files.get_mut(&entry.path) {
            file.additions = entry.additions;
            file.deletions = entry.deletions;
            file.binary |= entry.binary;
            if file.old_path.is_none() {
                file.old_path = old_path;
            }
        } else {
            files.insert(
                entry.path.clone(),
                ChangedFileDto {
                    path: entry.path,
                    old_path,
                    status: "modified".to_string(),
                    additions: entry.additions,
                    deletions: entry.deletions,
                    binary: entry.binary,
                    truncated: false,
                },
            );
        }
    }
    files
}

#[derive(Debug, Clone, Copy, Default)]
struct UntrackedInfo {
    additions: u32,
    binary: bool,
    truncated: bool,
}

async fn inspect_untracked(root: &Path, relative: &str, budget: usize) -> UntrackedInfo {
    if budget == 0 {
        return UntrackedInfo {
            truncated: true,
            ..Default::default()
        };
    }
    let limit = MAX_FILE_DIFF_BYTES.min(budget);
    let Ok(path) = confine_under_root(root, relative).await else {
        // Keep the path listed so a diff request still gets refused by the
        // confinement check, but never read through an escaping link.
        return UntrackedInfo::default();
    };
    let Ok(metadata) = tokio::fs::metadata(&path).await else {
        return UntrackedInfo::default();
    };
    if !metadata.is_file() {
        return UntrackedInfo::default();
    }
    let truncated = metadata.len() > limit as u64;
    let Ok((bytes, read_truncated)) = read_file_bounded(&path, limit).await else {
        return UntrackedInfo::default();
    };
    if detect_binary(&bytes) {
        return UntrackedInfo {
            additions: 0,
            binary: true,
            truncated: false,
        };
    }
    UntrackedInfo {
        additions: count_text_lines(&bytes),
        binary: false,
        truncated: truncated || read_truncated,
    }
}

async fn read_file_bounded(path: &Path, limit: usize) -> Result<(Vec<u8>, bool), String> {
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|error| format!("opening changed file: {error}"))?;
    let mut buffer = Vec::new();
    file.take((limit as u64).saturating_add(1))
        .read_to_end(&mut buffer)
        .await
        .map_err(|error| format!("reading changed file: {error}"))?;
    let truncated = buffer.len() > limit;
    if truncated {
        buffer.truncate(limit);
    }
    Ok((buffer, truncated))
}

fn detect_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0)
}

fn raw_diff_is_binary(raw: &[u8]) -> bool {
    if detect_binary(raw) {
        return true;
    }
    String::from_utf8_lossy(raw)
        .lines()
        .any(|line| line.starts_with("Binary files ") || line == "GIT binary patch")
}

fn count_text_lines(bytes: &[u8]) -> u32 {
    if bytes.is_empty() {
        return 0;
    }
    let newlines = bytes.iter().filter(|byte| **byte == b'\n').count();
    let trailing = if bytes.ends_with(b"\n") { 0 } else { 1 };
    (newlines + trailing).min(u32::MAX as usize) as u32
}

fn split_text_lines(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = Vec::new();
    for raw_line in text.split_inclusive('\n') {
        let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        lines.push(line.to_string());
    }
    lines
}

fn synthesize_added_hunk(lines: Vec<String>) -> Vec<DiffHunkDto> {
    let count = lines.len();
    if count == 0 {
        return Vec::new();
    }
    let lines = lines
        .into_iter()
        .enumerate()
        .map(|(index, text)| DiffLineDto {
            kind: "added".to_string(),
            old_line: None,
            new_line: Some((index + 1) as u32),
            text,
        })
        .collect();
    vec![DiffHunkDto {
        header: format!("@@ -0,0 +1,{count} @@"),
        old_start: 0,
        old_lines: 0,
        new_start: 1,
        new_lines: count as u32,
        lines,
    }]
}

fn synthesize_deleted_hunk(lines: Vec<String>) -> Vec<DiffHunkDto> {
    let count = lines.len();
    if count == 0 {
        return Vec::new();
    }
    let lines = lines
        .into_iter()
        .enumerate()
        .map(|(index, text)| DiffLineDto {
            kind: "deleted".to_string(),
            old_line: Some((index + 1) as u32),
            new_line: None,
            text,
        })
        .collect();
    vec![DiffHunkDto {
        header: format!("@@ -1,{count} +0,0 @@"),
        old_start: 1,
        old_lines: count as u32,
        new_start: 0,
        new_lines: 0,
        lines,
    }]
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ParsedDiff {
    hunks: Vec<DiffHunkDto>,
    binary: bool,
    truncated: bool,
}

fn parse_unified_diff(raw: &[u8], raw_truncated: bool) -> ParsedDiff {
    parse_unified_diff_limited(raw, raw_truncated, MAX_DIFF_LINES, MAX_DIFF_HUNKS)
}

fn parse_unified_diff_limited(
    raw: &[u8],
    raw_truncated: bool,
    max_lines: usize,
    max_hunks: usize,
) -> ParsedDiff {
    let text = String::from_utf8_lossy(raw);
    let mut hunks: Vec<DiffHunkDto> = Vec::new();
    let mut current: Option<DiffHunkDto> = None;
    let mut old_next = 0u32;
    let mut new_next = 0u32;
    let mut total_lines = 0usize;
    let mut truncated = raw_truncated;
    let mut binary = false;

    for raw_line in text.split_inclusive('\n') {
        let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with("Binary files ") || line == "GIT binary patch" {
            binary = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix("@@ ") {
            if let Some(hunk) = current.take() {
                push_hunk(&mut hunks, hunk, max_hunks, &mut truncated);
            }
            let Some((old_start, old_lines, new_start, new_lines)) = parse_hunk_header(rest) else {
                continue;
            };
            old_next = old_start;
            new_next = new_start;
            current = Some(DiffHunkDto {
                header: line.to_string(),
                old_start,
                old_lines,
                new_start,
                new_lines,
                lines: Vec::new(),
            });
            continue;
        }
        if line.starts_with("diff --git ") {
            if let Some(hunk) = current.take() {
                push_hunk(&mut hunks, hunk, max_hunks, &mut truncated);
            }
            continue;
        }
        let Some(hunk) = current.as_mut() else {
            continue;
        };
        let (kind, content) = if let Some(rest) = line.strip_prefix('+') {
            ("added", rest)
        } else if let Some(rest) = line.strip_prefix('-') {
            ("deleted", rest)
        } else if let Some(rest) = line.strip_prefix(' ') {
            ("context", rest)
        } else {
            // Headers, `\ No newline at end of file`, and partial artifacts.
            continue;
        };
        if total_lines >= max_lines {
            truncated = true;
            break;
        }
        let (old_line, new_line) = match kind {
            "added" => {
                let new_line = Some(new_next);
                new_next += 1;
                (None, new_line)
            }
            "deleted" => {
                let old_line = Some(old_next);
                old_next += 1;
                (old_line, None)
            }
            _ => {
                let old_line = Some(old_next);
                let new_line = Some(new_next);
                old_next += 1;
                new_next += 1;
                (old_line, new_line)
            }
        };
        hunk.lines.push(DiffLineDto {
            kind: kind.to_string(),
            old_line,
            new_line,
            text: content.to_string(),
        });
        total_lines += 1;
    }
    if let Some(hunk) = current.take() {
        push_hunk(&mut hunks, hunk, max_hunks, &mut truncated);
    }
    ParsedDiff {
        hunks,
        binary,
        truncated,
    }
}

fn push_hunk(
    hunks: &mut Vec<DiffHunkDto>,
    hunk: DiffHunkDto,
    max_hunks: usize,
    truncated: &mut bool,
) {
    if hunks.len() >= max_hunks {
        *truncated = true;
        return;
    }
    hunks.push(hunk);
}

fn parse_hunk_header(rest: &str) -> Option<(u32, u32, u32, u32)> {
    let end = rest.find(" @@")?;
    let ranges = &rest[..end];
    let mut parts = ranges.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let parse_range = |value: &str| -> Option<(u32, u32)> {
        match value.split_once(',') {
            Some((start, lines)) => Some((start.parse().ok()?, lines.parse().ok()?)),
            None => Some((value.parse().ok()?, 1)),
        }
    };
    let (old_start, old_lines) = parse_range(old)?;
    let (new_start, new_lines) = parse_range(new)?;
    Some((old_start, old_lines, new_start, new_lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha_validation_requires_lowercase_40_hex() {
        assert!(is_valid_sha(&"a".repeat(40)));
        assert!(is_valid_sha(&format!("0123456789abcdef{}", "0".repeat(24))));
        assert!(!is_valid_sha(&"a".repeat(39)));
        assert!(!is_valid_sha(&"a".repeat(41)));
        assert!(!is_valid_sha(&"A".repeat(40)));
        assert!(!is_valid_sha(&"g".repeat(40)));
        assert!(!is_valid_sha("HEAD"));
    }

    #[test]
    fn changed_path_validation_rejects_traversal_absolute_and_internal_paths() {
        for bad in [
            "",
            " src/lib.rs",
            "src/lib.rs ",
            "/etc/passwd",
            "../secret",
            "src/../secret",
            "src/./lib.rs",
            "src//lib.rs",
            "src\\lib.rs",
            "src/\0lib.rs",
            ".git",
            ".git/config",
            "nested/.git/config",
            ".unicron",
            ".unicron/state.json",
            "nested/.unicron/state.json",
            "src/",
        ] {
            assert!(
                validate_changed_path(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        for good in ["src/lib.rs", "dir/a.txt", "README.md", "a-b_c.txt"] {
            assert!(
                validate_changed_path(good).is_ok(),
                "expected ok for {good:?}"
            );
        }
    }

    #[test]
    fn unified_diff_parser_handles_added_modified_deleted_and_rename() {
        let added = b"diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n";
        let parsed = parse_unified_diff(added, false);
        assert_eq!(parsed.hunks.len(), 1);
        assert_eq!(parsed.hunks[0].old_start, 0);
        assert_eq!(parsed.hunks[0].old_lines, 0);
        assert_eq!(parsed.hunks[0].new_start, 1);
        assert_eq!(parsed.hunks[0].new_lines, 2);
        assert_eq!(parsed.hunks[0].lines.len(), 2);
        assert_eq!(parsed.hunks[0].lines[0].kind, "added");
        assert_eq!(parsed.hunks[0].lines[0].old_line, None);
        assert_eq!(parsed.hunks[0].lines[0].new_line, Some(1));
        assert_eq!(parsed.hunks[0].lines[1].text, "two");

        let modified = b"diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";
        let parsed = parse_unified_diff(modified, false);
        assert_eq!(parsed.hunks.len(), 1);
        assert_eq!(parsed.hunks[0].header, "@@ -1,3 +1,3 @@");
        let lines = &parsed.hunks[0].lines;
        assert_eq!(lines.len(), 4);
        assert_eq!(
            (lines[0].kind.as_str(), lines[0].old_line, lines[0].new_line),
            ("context", Some(1), Some(1))
        );
        assert_eq!(
            (lines[1].kind.as_str(), lines[1].old_line, lines[1].new_line),
            ("deleted", Some(2), None)
        );
        assert_eq!(
            (lines[2].kind.as_str(), lines[2].old_line, lines[2].new_line),
            ("added", None, Some(2))
        );
        assert_eq!(
            (lines[3].kind.as_str(), lines[3].old_line, lines[3].new_line),
            ("context", Some(3), Some(3))
        );

        let deleted = b"diff --git a/old.txt b/old.txt\ndeleted file mode 100644\n--- a/old.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-one\n-two\n";
        let parsed = parse_unified_diff(deleted, false);
        assert_eq!(parsed.hunks[0].old_lines, 2);
        assert_eq!(parsed.hunks[0].new_lines, 0);
        assert_eq!(parsed.hunks[0].lines[0].old_line, Some(1));
        assert_eq!(parsed.hunks[0].lines[0].new_line, None);

        let renamed = b"diff --git a/old.txt b/new.txt\nsimilarity index 80%\nrename from old.txt\nrename to new.txt\n--- a/old.txt\n+++ b/new.txt\n@@ -1,2 +1,2 @@\n same\n-old\n+new\n";
        let parsed = parse_unified_diff(renamed, false);
        assert_eq!(parsed.hunks.len(), 1);
        assert_eq!(parsed.hunks[0].lines[1].kind, "deleted");
        assert_eq!(parsed.hunks[0].lines[2].kind, "added");
        assert_eq!(parsed.hunks[0].lines[2].text, "new");
    }

    #[test]
    fn unified_diff_parser_handles_crlf_and_no_newline_marker() {
        let raw = b"diff --git a/crlf.txt b/crlf.txt\n--- a/crlf.txt\n+++ b/crlf.txt\n@@ -1,2 +1,2 @@\n-a\r\n-b\r\n\\ No newline at end of file\n+c\r\n+d\r\n\\ No newline at end of file\n";
        let parsed = parse_unified_diff(raw, false);
        let lines = &parsed.hunks[0].lines;
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].text, "a");
        assert_eq!(lines[1].text, "b");
        assert_eq!(lines[2].text, "c");
        assert_eq!(lines[3].text, "d");
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.text.starts_with('\\'))
                .count(),
            0
        );
        assert!(!parsed.truncated);
    }

    #[test]
    fn parser_and_synthesis_mark_truncation() {
        let raw = b"@@ -1,3 +1,3 @@\n a\n-b\n+c\n";
        let parsed = parse_unified_diff(raw, true);
        assert!(parsed.truncated);

        let mut many = String::from("@@ -1,5 +1,5 @@\n");
        for index in 0..5 {
            many.push_str(&format!("+line {index}\n"));
        }
        let parsed = parse_unified_diff_limited(many.as_bytes(), false, 3, 100);
        assert!(parsed.truncated);
        assert_eq!(parsed.hunks[0].lines.len(), 3);

        let hunk = synthesize_added_hunk(vec!["one".to_string(), "two".to_string()]);
        assert_eq!(hunk[0].header, "@@ -0,0 +1,2 @@");
        assert_eq!(hunk[0].lines[1].new_line, Some(2));
    }

    #[test]
    fn binary_detection_recognizes_nul_and_git_binary_headers() {
        assert!(detect_binary(b"abc\0def"));
        assert!(!detect_binary(b"plain text\n"));
        assert!(raw_diff_is_binary(b"Binary files a/x and b/x differ\n"));
        assert!(raw_diff_is_binary(b"GIT binary patch\n"));
        assert!(!raw_diff_is_binary(b"@@ -1 +1 @@\n-a\n+b\n"));
    }

    #[test]
    fn name_status_and_numstat_parsers_handle_renames_and_binary() {
        let name = b"D\0gone.txt\0A\0new.txt\0R052\0old.txt\0renamed.txt\0";
        let statuses = parse_name_status_z(name);
        assert_eq!(statuses.len(), 3);
        assert_eq!(statuses[2].old_path.as_deref(), Some("old.txt"));
        assert_eq!(statuses[2].path, "renamed.txt");

        let numstat = b"0\t1\tgone.txt\0-\t-\timage.bin\0";
        let parsed = parse_numstat_z(numstat);
        assert_eq!(parsed.len(), 2);
        assert!(parsed[1].binary);
        assert_eq!(parsed[1].path, "image.bin");

        let rename_numstat = b"2\t1\t\0old.txt\0renamed.txt\0";
        let parsed = parse_numstat_z(rename_numstat);
        assert_eq!(parsed[0].old_path.as_deref(), Some("old.txt"));
        assert_eq!(parsed[0].path, "renamed.txt");
        assert_eq!(parsed[0].additions, 2);
        assert_eq!(parsed[0].deletions, 1);

        let merged = merge_changed_files(name, numstat);
        assert_eq!(merged["gone.txt"].status, "deleted");
        assert_eq!(merged["gone.txt"].deletions, 1);
        assert!(merged["image.bin"].binary);
        assert_eq!(merged["renamed.txt"].status, "renamed");
        assert_eq!(merged["renamed.txt"].old_path.as_deref(), Some("old.txt"));
    }
}
