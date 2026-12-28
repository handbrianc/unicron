//! Project-local bestpractices memory files and the per-run provider that
//! resolves the current bestpractices library.
//!
//! Each role's memory lives at `<project>/.unicron/memory/<role>.md`, excluded
//! from version control, with a first-line HTML-comment JSON metadata header
//! and verbatim bestpractices pieces in its Markdown body.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::library::SidecarLibrary;
use crate::reachability::{ChildWait, SidecarRef, classify_sidecar, wait_with_deadline};
use crate::sidecar::load_sidecar;

/// Project-relative directory holding per-role memory files.
pub const PROJECT_MEMORY_DIR: &str = ".unicron/memory";
/// Anchored git exclude pattern installed for project memory.
pub const PROJECT_MEMORY_EXCLUDE_ENTRY: &str = "/.unicron/memory/";
/// Current project-memory metadata schema version.
pub const PROJECT_MEMORY_SCHEMA: u32 = 1;

const PROJECT_MEMORY_METADATA_PREFIX: &str = "<!-- unicron:project-memory ";
const PROJECT_MEMORY_METADATA_SUFFIX: &str = " -->";
const UNANCHORED_PROJECT_MEMORY_EXCLUDE_ENTRY: &str = ".unicron/memory/";
const REMOTE_HEAD_TIMEOUT: Duration = Duration::from_secs(15);

/// One kept bestpractices piece recorded in project-memory metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryPiece {
    pub id: String,
    pub document_id: String,
    pub chars: usize,
}

/// First-line metadata of a project memory file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMemoryMetadata {
    pub schema: u32,
    pub role: String,
    pub bestpractices_version: String,
    pub documents: Vec<String>,
    pub pieces: Vec<MemoryPiece>,
}

/// A parsed project memory file: its metadata header and Markdown body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectMemory {
    pub metadata: ProjectMemoryMetadata,
    pub body: String,
}

/// The memory file path for `role` inside `project`.
pub fn memory_path(project: &Path, role: &str) -> PathBuf {
    project.join(PROJECT_MEMORY_DIR).join(format!("{role}.md"))
}

fn piece_marker(piece_id: &str, document_id: &str) -> String {
    format!("<!-- piece {piece_id} | {document_id} -->")
}

/// Renders verbatim pieces into the Markdown memory body. Each piece is
/// rendered as a `---` separator, a stable marker comment identifying the
/// piece and its document, and the verbatim text; multiple pieces are
/// separated by blank lines.
pub fn render_memory_body<'a>(
    pieces: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
) -> String {
    let mut out = String::new();
    for (index, (piece_id, document_id, text)) in pieces.into_iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(&format!(
            "---\n{}\n{text}\n",
            piece_marker(piece_id, document_id)
        ));
    }
    out
}

fn parse_header_json(header: &str) -> Result<&str, String> {
    let line = header.strip_suffix('\r').unwrap_or(header);
    line.strip_prefix(PROJECT_MEMORY_METADATA_PREFIX)
        .and_then(|rest| rest.strip_suffix(PROJECT_MEMORY_METADATA_SUFFIX))
        .ok_or_else(|| "first line must be `<!-- unicron:project-memory <json> -->`".to_string())
}

fn validate_piece_ids(pieces: &[MemoryPiece]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for piece in pieces {
        if piece.id.trim().is_empty() {
            return Err("project memory has an empty piece id".to_string());
        }
        if !seen.insert(piece.id.as_str()) {
            return Err(format!(
                "project memory has duplicate piece id `{}`",
                piece.id
            ));
        }
    }
    Ok(())
}

fn validate_metadata(metadata: &ProjectMemoryMetadata) -> Result<(), String> {
    if metadata.schema != PROJECT_MEMORY_SCHEMA {
        return Err(format!(
            "project memory schema {} does not match expected schema {}",
            metadata.schema, PROJECT_MEMORY_SCHEMA
        ));
    }
    if metadata.role.trim().is_empty() {
        return Err("project memory role must not be empty".to_string());
    }
    if metadata.bestpractices_version.trim().is_empty() {
        return Err("project memory bestpractices_version must not be empty".to_string());
    }
    validate_piece_ids(&metadata.pieces)
}

/// Reads and validates `<project>/.unicron/memory/<role>.md`. Returns
/// `Ok(None)` when the file does not exist; malformed headers/metadata,
/// schema or role mismatches, empty/duplicate ids, or listed piece markers
/// missing from the body are errors.
pub fn read_project_memory(project: &Path, role: &str) -> Result<Option<ProjectMemory>, String> {
    let path = memory_path(project, role);
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "reading project memory `{}`: {error}",
                path.display()
            ));
        }
    };
    let (header, body) = match content.split_once('\n') {
        Some((header, body)) => (header, body),
        None => (content.as_str(), ""),
    };
    let json = parse_header_json(header)
        .map_err(|reason| format!("project memory `{}` is malformed: {reason}", path.display()))?;
    let metadata: ProjectMemoryMetadata = serde_json::from_str(json).map_err(|error| {
        format!(
            "project memory `{}` metadata JSON is malformed: {error}",
            path.display()
        )
    })?;
    validate_metadata(&metadata)
        .map_err(|reason| format!("project memory `{}` is invalid: {reason}", path.display()))?;
    if metadata.role != role {
        return Err(format!(
            "project memory `{}` role mismatch: file role `{}` does not match `{role}`",
            path.display(),
            metadata.role
        ));
    }
    for piece in &metadata.pieces {
        let marker = piece_marker(&piece.id, &piece.document_id);
        if !body.contains(&marker) {
            return Err(format!(
                "project memory `{}` is incomplete: missing marker `{marker}` for piece `{}`",
                path.display(),
                piece.id
            ));
        }
    }
    Ok(Some(ProjectMemory {
        metadata,
        body: body.to_string(),
    }))
}

/// Atomically writes `<project>/.unicron/memory/<role>.md`: validates the
/// metadata, ensures the git exclusion, refuses tracked memory paths, then
/// writes a same-directory temporary file and renames it into place.
pub fn write_project_memory(
    project: &Path,
    metadata: &ProjectMemoryMetadata,
    body: &str,
) -> Result<PathBuf, String> {
    validate_metadata(metadata)?;
    ensure_project_memory_git_exclude(project)?;
    ensure_no_tracked_project_memory(project)?;

    let path = memory_path(project, &metadata.role);
    let directory = project.join(PROJECT_MEMORY_DIR);
    std::fs::create_dir_all(&directory).map_err(|error| {
        format!(
            "creating project memory directory `{}`: {error}",
            directory.display()
        )
    })?;
    let json = serde_json::to_string(metadata)
        .map_err(|error| format!("serializing project memory metadata: {error}"))?;
    let contents =
        format!("{PROJECT_MEMORY_METADATA_PREFIX}{json}{PROJECT_MEMORY_METADATA_SUFFIX}\n{body}");
    write_atomic(&directory, &path, &metadata.role, &contents)?;
    Ok(path)
}

fn write_atomic(directory: &Path, path: &Path, role: &str, contents: &str) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut attempts = 0u64;
    let (temp_path, file) = loop {
        let counter = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp_path = directory.join(format!(".tmp-{role}-{}-{counter}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => break (temp_path, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempts < 128 => {
                attempts += 1;
            }
            Err(error) => {
                return Err(format!(
                    "creating temporary project memory file `{}`: {error}",
                    temp_path.display()
                ));
            }
        }
    };
    if let Err(error) = write_temp_and_rename(file, &temp_path, path, contents) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    Ok(())
}

fn write_temp_and_rename(
    mut file: File,
    temp_path: &Path,
    path: &Path,
    contents: &str,
) -> Result<(), String> {
    file.write_all(contents.as_bytes()).map_err(|error| {
        format!(
            "writing temporary project memory file `{}`: {error}",
            temp_path.display()
        )
    })?;
    file.sync_all().map_err(|error| {
        format!(
            "syncing temporary project memory file `{}`: {error}",
            temp_path.display()
        )
    })?;
    drop(file);
    std::fs::rename(temp_path, path).map_err(|error| {
        format!(
            "renaming project memory file into `{}`: {error}",
            path.display()
        )
    })
}

fn ensure_no_tracked_project_memory(project: &Path) -> Result<(), String> {
    if !project.join(".git").exists() {
        return Ok(());
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(project)
        .args(["ls-files", "--", PROJECT_MEMORY_DIR])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|error| format!("failed to check tracked project memory with git: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "failed to check tracked project memory with git: git ls-files exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let tracked: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if !tracked.is_empty() {
        return Err(format!(
            "project memory path is tracked in git and must not be written: {}",
            tracked.join(", ")
        ));
    }
    Ok(())
}

/// Ensures the project's real git `info/exclude` contains
/// `/.unicron/memory/` (or the unanchored equivalent), preserving existing
/// lines. A missing `.git` is a no-op; worktree `.git` files resolve their
/// exclude path through `git rev-parse --git-path info/exclude`.
pub fn ensure_project_memory_git_exclude(project: &Path) -> Result<(), String> {
    let dot_git = project.join(".git");
    if !dot_git.exists() {
        return Ok(());
    }
    let exclude = resolve_git_exclude(project, &dot_git)?;
    let existing = match std::fs::read_to_string(&exclude) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(format!(
                "reading git exclude file `{}`: {error}",
                exclude.display()
            ));
        }
    };
    let already_present = existing.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == PROJECT_MEMORY_EXCLUDE_ENTRY
            || trimmed == UNANCHORED_PROJECT_MEMORY_EXCLUDE_ENTRY
    });
    if already_present {
        return Ok(());
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(PROJECT_MEMORY_EXCLUDE_ENTRY);
    updated.push('\n');
    if let Some(parent) = exclude.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "creating git exclude directory `{}`: {error}",
                parent.display()
            )
        })?;
    }
    std::fs::write(&exclude, updated)
        .map_err(|error| format!("writing git exclude file `{}`: {error}", exclude.display()))?;
    Ok(())
}

fn resolve_git_exclude(project: &Path, dot_git: &Path) -> Result<PathBuf, String> {
    let output = Command::new("git")
        .current_dir(project)
        .args(["rev-parse", "--git-path", "info/exclude"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let resolved = stdout.trim();
            if !resolved.is_empty() {
                let path = PathBuf::from(resolved);
                return Ok(if path.is_absolute() {
                    path
                } else {
                    project.join(path)
                });
            }
            fallback_or_worktree_error(
                project,
                dot_git,
                "git rev-parse --git-path info/exclude returned no path".to_string(),
            )
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            fallback_or_worktree_error(
                project,
                dot_git,
                if detail.is_empty() {
                    format!("git rev-parse exited with {}", output.status)
                } else {
                    format!("git rev-parse exited with {}: {detail}", output.status)
                },
            )
        }
        Err(error) => fallback_or_worktree_error(
            project,
            dot_git,
            format!("failed to run git rev-parse: {error}"),
        ),
    }
}

fn fallback_or_worktree_error(
    project: &Path,
    dot_git: &Path,
    detail: String,
) -> Result<PathBuf, String> {
    if dot_git.is_dir() {
        return Ok(project.join(".git/info/exclude"));
    }
    Err(format!(
        "could not resolve git info/exclude for worktree project `{}`: {detail}",
        project.display()
    ))
}

/// Resolves the current bestpractices library for a role run.
pub trait BestPracticesProvider: Send + Sync {
    fn current(&self) -> Result<Option<SidecarLibrary>, String>;
}

struct RemoteState {
    head: Option<String>,
    library: Option<SidecarLibrary>,
}

/// Production provider over the configured bestpractices sidecar source:
/// local sources reload Markdown each call; remote sources check the HEAD
/// revision with a bounded `git ls-remote` and cache the loaded library until
/// the revision changes.
pub struct SidecarSourceProvider {
    source: String,
    state: Mutex<RemoteState>,
}

impl SidecarSourceProvider {
    pub fn new(source: impl Into<String>, initial_library: Option<SidecarLibrary>) -> Self {
        Self {
            source: source.into(),
            state: Mutex::new(RemoteState {
                head: None,
                library: initial_library,
            }),
        }
    }
}

impl BestPracticesProvider for SidecarSourceProvider {
    fn current(&self) -> Result<Option<SidecarLibrary>, String> {
        match classify_sidecar(&self.source) {
            SidecarRef::Local(_) => {
                let context = load_sidecar(&self.source)?;
                Ok(Some(context.library))
            }
            SidecarRef::Remote(url) => {
                let head = git_ls_remote_head_hash(&url)?;
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| "project memory provider state lock poisoned".to_string())?;
                if state.head.as_deref() == Some(head.as_str())
                    && let Some(library) = state.library.as_ref()
                {
                    return Ok(Some(library.clone()));
                }
                if state.head.is_none()
                    && let Some(library) = state.library.clone()
                {
                    state.head = Some(head.clone());
                    return Ok(Some(library));
                }
                let context = load_sidecar(&self.source)?;
                let library = context.library;
                state.head = Some(head);
                state.library = Some(library.clone());
                Ok(Some(library))
            }
        }
    }
}

fn git_ls_remote_head_hash(url: &str) -> Result<String, String> {
    let mut command = Command::new("git");
    command
        .args(["ls-remote", url, "HEAD"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new",
        )
        .env("GIT_HTTP_LOW_SPEED_LIMIT", "1000")
        .env("GIT_HTTP_LOW_SPEED_TIME", "10")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command
        .spawn()
        .map_err(|error| format!("failed to run git ls-remote `{url}`: {error}"))?;
    match wait_with_deadline(child, REMOTE_HEAD_TIMEOUT) {
        ChildWait::Done(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let hash = stdout
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string();
            if hash.is_empty() {
                Err(format!("git ls-remote `{url}` returned no HEAD revision"))
            } else {
                Ok(hash)
            }
        }
        ChildWait::Done(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            if detail.is_empty() {
                Err(format!(
                    "git ls-remote `{url}` exited with {}",
                    output.status
                ))
            } else {
                Err(format!("git ls-remote `{url}` failed: {detail}"))
            }
        }
        ChildWait::TimedOut => Err(format!(
            "git ls-remote `{url}` timed out after {}s",
            REMOTE_HEAD_TIMEOUT.as_secs()
        )),
        ChildWait::Failed(error) => Err(format!("git ls-remote `{url}`: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "unicron-memory-test-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn metadata(role: &str, version: &str, pieces: Vec<MemoryPiece>) -> ProjectMemoryMetadata {
        ProjectMemoryMetadata {
            schema: PROJECT_MEMORY_SCHEMA,
            role: role.to_string(),
            bestpractices_version: version.to_string(),
            documents: vec!["vol-01-code".to_string()],
            pieces,
        }
    }

    fn write_raw_memory(project: &Path, file_role: &str, contents: &str) -> PathBuf {
        let directory = project.join(PROJECT_MEMORY_DIR);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("{file_role}.md"));
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn encoded_header(metadata: &ProjectMemoryMetadata, body: &str) -> String {
        format!(
            "{PROJECT_MEMORY_METADATA_PREFIX}{}{PROJECT_MEMORY_METADATA_SUFFIX}\n{body}",
            serde_json::to_string(metadata).unwrap()
        )
    }

    fn git(project: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(project)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn write_and_read_project_memory_round_trip() {
        let project = TempDir::new("roundtrip");
        let pieces = vec![
            MemoryPiece {
                id: "vol-01#clarity".to_string(),
                document_id: "src/vol-01.md".to_string(),
                chars: 9,
            },
            MemoryPiece {
                id: "vol-01#tests".to_string(),
                document_id: "src/vol-01.md".to_string(),
                chars: 12,
            },
        ];
        let metadata = metadata("implementer", "fingerprint-1", pieces);
        let body = render_memory_body([
            ("vol-01#clarity", "src/vol-01.md", "Be clear."),
            ("vol-01#tests", "src/vol-01.md", "Test things."),
        ]);
        assert_eq!(
            body,
            "---\n<!-- piece vol-01#clarity | src/vol-01.md -->\nBe clear.\n\n\
             ---\n<!-- piece vol-01#tests | src/vol-01.md -->\nTest things.\n"
        );

        let path = write_project_memory(project.path(), &metadata, &body).expect("write memory");
        assert_eq!(path, memory_path(project.path(), "implementer"));
        assert_eq!(path, project.path().join(".unicron/memory/implementer.md"));
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(
            contents.starts_with("<!-- unicron:project-memory "),
            "{contents}"
        );
        assert!(contents.contains("\"role\":\"implementer\""), "{contents}");
        assert!(contents.contains("\"schema\":1"), "{contents}");
        assert!(contents.ends_with(&body), "{contents}");

        let loaded = read_project_memory(project.path(), "implementer")
            .expect("read memory")
            .expect("memory present");
        assert_eq!(loaded.metadata, metadata);
        assert_eq!(loaded.body, body);

        let leftovers: Vec<_> = std::fs::read_dir(project.path().join(PROJECT_MEMORY_DIR))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temporary files must be cleaned");
    }

    #[test]
    fn read_missing_project_memory_is_none_and_empty_body_round_trips() {
        let project = TempDir::new("missing");
        assert_eq!(
            read_project_memory(project.path(), "implementer").unwrap(),
            None
        );

        let metadata = metadata("planner", "fingerprint-empty", Vec::new());
        let path = write_project_memory(project.path(), &metadata, "").expect("write empty memory");
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(contents.ends_with(" -->\n"), "{contents}");
        let loaded = read_project_memory(project.path(), "planner")
            .expect("read empty memory")
            .expect("memory present");
        assert_eq!(loaded.metadata, metadata);
        assert_eq!(loaded.body, "");
    }

    #[test]
    fn render_memory_body_renders_markers_and_empty_selection() {
        assert_eq!(
            render_memory_body(std::iter::empty::<(&str, &str, &str)>()),
            ""
        );
        let body = render_memory_body([
            ("a#x", "doc-a", "Line one\nLine two"),
            ("b#y", "doc-b", "Second"),
        ]);
        assert_eq!(
            body,
            "---\n<!-- piece a#x | doc-a -->\nLine one\nLine two\n\n\
             ---\n<!-- piece b#y | doc-b -->\nSecond\n"
        );
    }

    #[test]
    fn malformed_headers_metadata_and_missing_markers_are_rejected() {
        let project = TempDir::new("errors");

        let path = write_raw_memory(project.path(), "implementer", "not a header\nbody\n");
        let error = read_project_memory(project.path(), "implementer").expect_err("header");
        assert!(error.contains("malformed"), "{error}");
        std::fs::remove_file(path).unwrap();

        let path = write_raw_memory(
            project.path(),
            "implementer",
            "<!-- unicron:project-memory {not json} -->\n",
        );
        let error = read_project_memory(project.path(), "implementer").expect_err("json");
        assert!(error.contains("JSON"), "{error}");
        std::fs::remove_file(path).unwrap();

        let mut wrong_schema = metadata("implementer", "v1", Vec::new());
        wrong_schema.schema = PROJECT_MEMORY_SCHEMA + 1;
        let path = write_raw_memory(
            project.path(),
            "implementer",
            &encoded_header(&wrong_schema, ""),
        );
        let error = read_project_memory(project.path(), "implementer").expect_err("schema");
        assert!(error.contains("schema"), "{error}");
        std::fs::remove_file(path).unwrap();

        let wrong_role = metadata("planner", "v1", Vec::new());
        let path = write_raw_memory(
            project.path(),
            "implementer",
            &encoded_header(&wrong_role, ""),
        );
        let error = read_project_memory(project.path(), "implementer").expect_err("role");
        assert!(error.contains("role mismatch"), "{error}");
        std::fs::remove_file(path).unwrap();

        let empty_version = metadata("implementer", "", Vec::new());
        let path = write_raw_memory(
            project.path(),
            "implementer",
            &encoded_header(&empty_version, ""),
        );
        let error = read_project_memory(project.path(), "implementer").expect_err("version");
        assert!(error.contains("bestpractices_version"), "{error}");
        std::fs::remove_file(path).unwrap();

        let pieces = vec![MemoryPiece {
            id: "doc#piece".to_string(),
            document_id: "doc".to_string(),
            chars: 3,
        }];
        let missing_marker = metadata("implementer", "v1", pieces);
        let path = write_raw_memory(
            project.path(),
            "implementer",
            &encoded_header(&missing_marker, "---\nno marker here\n"),
        );
        let error = read_project_memory(project.path(), "implementer").expect_err("marker");
        assert!(error.contains("marker"), "{error}");
        assert!(error.contains("doc#piece"), "{error}");
        std::fs::remove_file(path).unwrap();

        let duplicate = metadata(
            "implementer",
            "v1",
            vec![
                MemoryPiece {
                    id: "doc#piece".to_string(),
                    document_id: "doc".to_string(),
                    chars: 3,
                },
                MemoryPiece {
                    id: "doc#piece".to_string(),
                    document_id: "doc".to_string(),
                    chars: 3,
                },
            ],
        );
        let path = write_raw_memory(
            project.path(),
            "implementer",
            &encoded_header(&duplicate, ""),
        );
        let error = read_project_memory(project.path(), "implementer").expect_err("duplicate");
        assert!(error.contains("duplicate"), "{error}");
        std::fs::remove_file(path).unwrap();

        let empty_id = metadata(
            "implementer",
            "v1",
            vec![MemoryPiece {
                id: "  ".to_string(),
                document_id: "doc".to_string(),
                chars: 1,
            }],
        );
        let path = write_raw_memory(
            project.path(),
            "implementer",
            &encoded_header(&empty_id, ""),
        );
        let error = read_project_memory(project.path(), "implementer").expect_err("empty id");
        assert!(error.contains("empty piece id"), "{error}");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn write_validates_metadata_before_creating_memory() {
        let project = TempDir::new("write-validation");

        let mut wrong_schema = metadata("implementer", "v1", Vec::new());
        wrong_schema.schema = PROJECT_MEMORY_SCHEMA + 1;
        let error = write_project_memory(project.path(), &wrong_schema, "").expect_err("schema");
        assert!(error.contains("schema"), "{error}");

        let empty_role = metadata("   ", "v1", Vec::new());
        let error = write_project_memory(project.path(), &empty_role, "").expect_err("role");
        assert!(error.contains("role"), "{error}");

        let duplicate = metadata(
            "implementer",
            "v1",
            vec![
                MemoryPiece {
                    id: "doc#piece".to_string(),
                    document_id: "doc".to_string(),
                    chars: 1,
                },
                MemoryPiece {
                    id: "doc#piece".to_string(),
                    document_id: "doc".to_string(),
                    chars: 1,
                },
            ],
        );
        let error = write_project_memory(project.path(), &duplicate, "").expect_err("duplicate");
        assert!(error.contains("duplicate"), "{error}");

        assert!(
            !project.path().join(PROJECT_MEMORY_DIR).exists(),
            "invalid writes must not create memory files"
        );
    }

    #[test]
    fn ensure_project_memory_git_exclude_preserves_existing_and_is_idempotent() {
        let project = TempDir::new("exclude");
        ensure_project_memory_git_exclude(project.path()).expect("no .git is a no-op");
        assert!(!project.path().join(".git").exists());

        std::fs::create_dir_all(project.path().join(".git/info")).unwrap();
        let exclude = project.path().join(".git/info/exclude");
        std::fs::write(&exclude, "# existing\n*.log").unwrap();
        ensure_project_memory_git_exclude(project.path()).expect("first ensure");
        let first = std::fs::read_to_string(&exclude).unwrap();
        assert_eq!(first, "# existing\n*.log\n/.unicron/memory/\n");
        assert_eq!(first.matches(PROJECT_MEMORY_EXCLUDE_ENTRY).count(), 1);

        ensure_project_memory_git_exclude(project.path()).expect("second ensure");
        assert_eq!(std::fs::read_to_string(&exclude).unwrap(), first);

        std::fs::write(&exclude, ".unicron/memory/\n").unwrap();
        ensure_project_memory_git_exclude(project.path()).expect("alternate entry");
        assert_eq!(
            std::fs::read_to_string(&exclude).unwrap(),
            ".unicron/memory/\n"
        );
    }

    #[test]
    fn ensure_project_memory_git_exclude_uses_resolved_git_exclude_in_real_repo() {
        let project = TempDir::new("git-exclude");
        git(project.path(), &["init", "--quiet"]);
        ensure_project_memory_git_exclude(project.path()).expect("ensure exclude");
        let output = Command::new("git")
            .current_dir(project.path())
            .args(["rev-parse", "--git-path", "info/exclude"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let resolved = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
        let resolved = if resolved.is_absolute() {
            resolved
        } else {
            project.path().join(resolved)
        };
        let contents = std::fs::read_to_string(resolved).unwrap();
        assert!(
            contents
                .lines()
                .any(|line| line.trim() == PROJECT_MEMORY_EXCLUDE_ENTRY),
            "{contents}"
        );
    }

    #[test]
    fn ensure_project_memory_git_exclude_supports_git_worktrees() {
        let root = TempDir::new("worktree");
        let main = root.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        git(&main, &["init", "--quiet"]);
        git(&main, &["config", "user.email", "test@example.invalid"]);
        git(&main, &["config", "user.name", "Unicron Test"]);
        std::fs::write(main.join("README.md"), "hi\n").unwrap();
        git(&main, &["add", "README.md"]);
        git(&main, &["commit", "--quiet", "-m", "init"]);
        let worktree = root.path().join("worktree");
        git(
            &main,
            &[
                "worktree",
                "add",
                "--quiet",
                worktree.to_str().unwrap(),
                "-b",
                "wt",
            ],
        );
        assert!(worktree.join(".git").is_file());

        ensure_project_memory_git_exclude(&worktree).expect("ensure worktree exclude");
        let output = Command::new("git")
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
        let contents = std::fs::read_to_string(resolved).unwrap();
        assert!(
            contents
                .lines()
                .any(|line| line.trim() == PROJECT_MEMORY_EXCLUDE_ENTRY),
            "{contents}"
        );
        let status = Command::new("git")
            .current_dir(&worktree)
            .args(["check-ignore", "-q", ".unicron/memory/implementer.md"])
            .status()
            .unwrap();
        assert!(status.success(), "memory path must be ignored in worktree");
    }

    #[test]
    fn write_project_memory_refuses_tracked_memory_paths() {
        let project = TempDir::new("tracked");
        git(project.path(), &["init", "--quiet"]);
        let directory = project.path().join(PROJECT_MEMORY_DIR);
        std::fs::create_dir_all(&directory).unwrap();
        let tracked = directory.join("implementer.md");
        std::fs::write(&tracked, "tracked content\n").unwrap();
        git(
            project.path(),
            &["add", "-f", ".unicron/memory/implementer.md"],
        );

        let metadata = metadata("implementer", "v1", Vec::new());
        let error = write_project_memory(project.path(), &metadata, "")
            .expect_err("tracked memory must be refused");
        assert!(error.contains("tracked"), "{error}");
        assert!(error.contains(".unicron/memory/implementer.md"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&tracked).unwrap(),
            "tracked content\n"
        );
    }

    #[test]
    fn local_sidecar_provider_reloads_changed_markdown() {
        let root = TempDir::new("local-provider");
        let src = root.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let document = src.join("vol-01-code.md");
        std::fs::write(&document, "# 1. Scope\n\nFirst guidance.\n").unwrap();
        let source = root.path().to_str().unwrap().to_string();
        let provider = SidecarSourceProvider::new(source, None);

        let first = provider.current().expect("first").expect("library");
        assert!(first.sections()[0].text.contains("First guidance."));
        let first_fingerprint = first.fingerprint();

        let same = provider.current().expect("same").expect("library");
        assert_eq!(same.fingerprint(), first_fingerprint);

        std::fs::write(&document, "# 1. Scope\n\nSecond guidance.\n").unwrap();
        let second = provider.current().expect("second").expect("library");
        assert!(second.sections()[0].text.contains("Second guidance."));
        assert_ne!(second.fingerprint(), first_fingerprint);

        let missing = root.path().join("does-not-exist");
        let missing_provider =
            SidecarSourceProvider::new(missing.to_str().unwrap().to_string(), None);
        assert!(missing_provider.current().is_err());
    }

    #[test]
    fn remote_sidecar_provider_reuses_cached_head_and_reloads_on_change() {
        let root = TempDir::new("remote-provider");
        let repo = root.path().join("sidecar");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(
            repo.join("src/vol-01-code.md"),
            "# 1. Scope\n\nStartup guidance.\n",
        )
        .unwrap();
        git(&repo, &["init", "--quiet"]);
        git(&repo, &["config", "user.email", "test@example.invalid"]);
        git(&repo, &["config", "user.name", "Unicron Test"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "--quiet", "-m", "initial"]);

        let startup = SidecarLibrary::from_documents([(
            "src/startup.md".to_string(),
            "# Startup\n\nCached startup guidance.\n".to_string(),
        )]);
        let source = format!("file://{}", repo.display());
        let provider = SidecarSourceProvider::new(source, Some(startup.clone()));

        let first = provider.current().expect("first").expect("library");
        assert_eq!(
            first.fingerprint(),
            startup.fingerprint(),
            "unchanged HEAD reuses the cached startup library"
        );

        std::fs::write(
            repo.join("src/vol-01-code.md"),
            "# 1. Scope\n\nUpdated guidance.\n",
        )
        .unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "--quiet", "-m", "update"]);

        let second = provider.current().expect("second").expect("library");
        assert_ne!(second.fingerprint(), startup.fingerprint());
        assert!(
            second
                .sections()
                .iter()
                .any(|piece| piece.text.contains("Updated guidance."))
        );

        let third = provider.current().expect("third").expect("library");
        assert_eq!(third.fingerprint(), second.fingerprint());
    }
}
