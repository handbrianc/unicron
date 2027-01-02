//! Integration tests for ticket changed-file provenance, path confinement,
//! bounded diffs, and the `/api/tickets/{id}/changes` routes.

#![cfg(feature = "ssr")]

use std::path::Path;
use std::process::Command;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;
use unicron_config::{Config, EndpointsConfig, ProjectConfig};
use unicron_core::{LifecycleReport, OpenSpecLink, Status, Ticket};
use unicron_server::dto::{ChangedFileDto, TicketChangesDto};
use unicron_server::serve::build_router;
use unicron_server::state::AppServices;

struct TestApp {
    router: axum::Router,
    services: AppServices,
}

fn test_app(project: &Path) -> TestApp {
    let config = Config {
        project: ProjectConfig {
            path: Some(project.to_path_buf()),
        },
        endpoints: EndpointsConfig {
            opencode: Some("http://127.0.0.1:1".to_string()),
            ..Default::default()
        },
        resolved_terminal_env_override: Some(false),
        ..Config::default()
    };
    let services = AppServices::in_memory(&config, None).expect("in-memory services");
    let router = build_router(services.clone());
    TestApp { router, services }
}

async fn get(app: &TestApp, uri: &str) -> (StatusCode, Value) {
    let response = app
        .router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, value)
}

fn git(project: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .current_dir(project)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run git")
}

fn git_ok(project: &Path, args: &[&str]) -> String {
    let output = git(project, args);
    assert!(
        output.status.success(),
        "git {:?} failed: {}\n{}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn init_repo(project: &Path) {
    std::fs::create_dir_all(project).unwrap();
    git_ok(project, &["init", "-q"]);
    git_ok(project, &["config", "user.name", "Unicron Test"]);
    git_ok(project, &["config", "user.email", "unicron@localhost"]);
}

fn commit_all(project: &Path, message: &str) -> String {
    git_ok(project, &["add", "-A"]);
    git_ok(
        project,
        &[
            "-c",
            "user.name=Unicron",
            "-c",
            "user.email=unicron@localhost",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
    git_ok(project, &["rev-parse", "HEAD"])
}

fn write(project: &Path, relative: &str, content: &str) {
    let path = project.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

async fn seed_ticket(
    app: &TestApp,
    project: &Path,
    change_id: &str,
    status: Status,
    lifecycle: Option<LifecycleReport>,
) -> unicron_core::TicketId {
    let mut ticket = Ticket::new("changed files fixture");
    ticket.openspec = Some(OpenSpecLink {
        change_id: change_id.to_string(),
        proposal: Some("# Proposal\n".to_string()),
        supplemental_docs: Vec::new(),
    });
    ticket.project = Some(project.to_string_lossy().into_owned());
    ticket.status = status;
    ticket.lifecycle = lifecycle;
    app.services.tickets.save(&mut ticket).await.unwrap();
    ticket.id
}

fn file<'a>(changes: &'a TicketChangesDto, path: &str) -> &'a ChangedFileDto {
    changes
        .files
        .iter()
        .find(|file| file.path == path)
        .unwrap_or_else(|| panic!("missing changed file {path}: {changes:?}"))
}

#[tokio::test]
async fn completed_ticket_lists_committed_base_to_head_files_and_diff() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    init_repo(&project);
    write(&project, "src/lib.rs", "fn one() {}\n");
    write(&project, "docs.md", "line1\nline2\n");
    let base = commit_all(&project, "baseline");

    write(&project, "src/lib.rs", "fn one() {}\nfn two() {}\n");
    let checkpoint = commit_all(&project, "unicron: checkpoint add-feature");
    assert_ne!(base, checkpoint);

    std::fs::remove_file(project.join("docs.md")).unwrap();
    write(
        &project,
        "src/lib.rs",
        "fn one() {}\nfn two() {}\nfn three() {}\n",
    );
    let head = commit_all(&project, "unicron: complete add-feature");
    assert_ne!(checkpoint, head);

    // Uncommitted/untracked work after Done must not appear in base..head.
    write(&project, "untracked.txt", "not part of done\n");

    let app = test_app(&project);
    let mut lifecycle = LifecycleReport::completed("add-feature");
    lifecycle.committed = true;
    lifecycle.commit_sha = Some(head.clone());
    lifecycle.base_commit_sha = Some(base.clone());
    let id = seed_ticket(&app, &project, "add-feature", Status::Done, Some(lifecycle)).await;

    let changes = app.services.ticket_changes(id).await.unwrap();
    assert_eq!(changes.baseline_sha.as_deref(), Some(base.as_str()));
    assert_eq!(changes.head_sha.as_deref(), Some(head.as_str()));
    assert!(changes.error.is_none(), "{changes:?}");
    assert!(!changes.truncated);
    assert!(
        changes
            .files
            .iter()
            .all(|file| file.path != "untracked.txt")
    );
    let lib = file(&changes, "src/lib.rs");
    assert_eq!(lib.status, "modified");
    assert_eq!(lib.additions, 2);
    assert_eq!(lib.deletions, 0);
    assert!(!lib.binary);
    let docs = file(&changes, "docs.md");
    assert_eq!(docs.status, "deleted");
    assert_eq!(docs.additions, 0);
    assert_eq!(docs.deletions, 2);
    // Deterministic path ordering.
    let paths: Vec<&str> = changes
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted);

    let diff = app
        .services
        .ticket_file_diff(id, "src/lib.rs")
        .await
        .unwrap();
    assert_eq!(diff.path, "src/lib.rs");
    assert_eq!(diff.status, "modified");
    assert!(!diff.binary);
    assert!(!diff.truncated);
    assert_eq!(diff.hunks.len(), 1);
    let added: Vec<&str> = diff
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .filter(|line| line.kind == "added")
        .map(|line| line.text.as_str())
        .collect();
    assert_eq!(added, vec!["fn two() {}", "fn three() {}"]);

    let deleted_diff = app.services.ticket_file_diff(id, "docs.md").await.unwrap();
    assert!(
        deleted_diff
            .hunks
            .iter()
            .flat_map(|hunk| hunk.lines.iter())
            .all(|line| line.kind == "deleted" && line.new_line.is_none())
    );

    // API routes: listing, nested file path, missing path, and invalid path.
    let (status, body) = get(&app, &format!("/api/tickets/{id}/changes")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["baseline_sha"], base);
    assert_eq!(body["head_sha"], head);
    assert!(body["error"].is_null(), "{body}");
    assert!(
        body["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == "src/lib.rs")
    );

    let (status, body) = get(&app, &format!("/api/tickets/{id}/changes/src/lib.rs")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["path"], "src/lib.rs");
    assert!(
        body["hunks"]
            .as_array()
            .is_some_and(|hunks| !hunks.is_empty())
    );
    assert_eq!(body["hunks"][0]["lines"][1]["kind"], "added");
    assert_eq!(body["hunks"][0]["lines"][1]["new_line"], 2);

    let (status, body) = get(&app, &format!("/api/tickets/{id}/changes/missing.txt")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "not_found");

    let (status, body) = get(&app, &format!("/api/tickets/{id}/changes/.git/config")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_input");
}

#[tokio::test]
async fn legacy_done_ticket_derives_baseline_and_head_from_change_commits() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    init_repo(&project);
    write(&project, "README.md", "base\n");
    let base = commit_all(&project, "baseline");

    write(&project, "README.md", "base\ncheckpoint\n");
    let checkpoint = commit_all(&project, "unicron: checkpoint legacy-change");
    write(&project, "extra.txt", "extra\n");
    let complete = commit_all(&project, "unicron: complete legacy-change");
    assert_ne!(checkpoint, complete);

    // A later unrelated commit must not become the ticket head.
    write(&project, "later.txt", "later\n");
    let later = commit_all(&project, "unrelated later commit");
    assert_ne!(later, complete);

    let app = test_app(&project);
    let mut legacy_lifecycle = LifecycleReport::completed("legacy-change");
    legacy_lifecycle.commit_sha = Some(complete.clone());
    let id = seed_ticket(
        &app,
        &project,
        "legacy-change",
        Status::Done,
        Some(legacy_lifecycle),
    )
    .await;

    let changes = app.services.ticket_changes(id).await.unwrap();
    assert_eq!(changes.baseline_sha.as_deref(), Some(base.as_str()));
    assert_eq!(changes.head_sha.as_deref(), Some(complete.as_str()));
    assert!(changes.error.is_none(), "{changes:?}");
    assert_eq!(file(&changes, "README.md").status, "modified");
    assert_eq!(file(&changes, "extra.txt").status, "added");
    assert!(changes.files.iter().all(|file| file.path != "later.txt"));

    // Done status with no lifecycle at all still derives from matching commits.
    let id2 = seed_ticket(&app, &project, "legacy-change", Status::Done, None).await;
    let changes2 = app.services.ticket_changes(id2).await.unwrap();
    assert_eq!(changes2.baseline_sha.as_deref(), Some(base.as_str()));
    assert_eq!(changes2.head_sha.as_deref(), Some(complete.as_str()));
}

#[tokio::test]
async fn active_ticket_includes_working_tree_staged_and_untracked_files() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    init_repo(&project);
    write(&project, "src/a.txt", "a\n");
    write(&project, ".gitignore", "ignored.txt\n");
    let baseline = commit_all(&project, "baseline");

    let app = test_app(&project);
    let id = seed_ticket(&app, &project, "active-change", Status::Implementing, None).await;

    write(&project, "src/a.txt", "a\nb\n");
    write(&project, "staged.txt", "staged\n");
    git_ok(&project, &["add", "staged.txt"]);
    write(&project, "untracked.txt", "u1\nu2\n");
    write(&project, "ignored.txt", "ignored\n");
    write(&project, ".unicron/secret.txt", "secret\n");

    let changes = app.services.ticket_changes(id).await.unwrap();
    assert_eq!(changes.baseline_sha.as_deref(), Some(baseline.as_str()));
    assert_eq!(changes.head_sha, None, "working tree has no head sha");
    assert!(changes.error.is_none(), "{changes:?}");
    let modified = file(&changes, "src/a.txt");
    assert_eq!(modified.status, "modified");
    assert_eq!(modified.additions, 1);
    assert_eq!(modified.deletions, 0);
    assert_eq!(file(&changes, "staged.txt").status, "added");
    let untracked = file(&changes, "untracked.txt");
    assert_eq!(untracked.status, "added");
    assert_eq!(untracked.additions, 2);
    assert!(changes.files.iter().all(|file| file.path != "ignored.txt"));
    assert!(
        changes
            .files
            .iter()
            .all(|file| !file.path.starts_with(".unicron/"))
    );

    let diff = app
        .services
        .ticket_file_diff(id, "src/a.txt")
        .await
        .unwrap();
    assert!(
        diff.hunks
            .iter()
            .flat_map(|hunk| hunk.lines.iter())
            .any(|line| line.kind == "added" && line.new_line == Some(2) && line.text == "b")
    );
    let untracked_diff = app
        .services
        .ticket_file_diff(id, "untracked.txt")
        .await
        .unwrap();
    let lines = &untracked_diff.hunks[0].lines;
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].kind, "added");
    assert_eq!(lines[0].old_line, None);
    assert_eq!(lines[0].new_line, Some(1));
    assert_eq!(lines[1].text, "u2");
    assert_eq!(lines[1].new_line, Some(2));
}

#[tokio::test]
async fn active_blocked_ticket_uses_earliest_change_commit_parent_or_head() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    init_repo(&project);
    write(&project, "base.txt", "base\n");
    let baseline = commit_all(&project, "baseline");

    // No matching change commits yet: baseline is current HEAD.
    let app = test_app(&project);
    let id = seed_ticket(&app, &project, "blocked-change", Status::Blocked, None).await;
    let changes = app.services.ticket_changes(id).await.unwrap();
    assert_eq!(changes.baseline_sha.as_deref(), Some(baseline.as_str()));
    assert_eq!(changes.head_sha, None);

    // A checkpoint commit for the change moves the baseline to its parent,
    // so committed checkpoint work stays visible on the active ticket.
    write(&project, "base.txt", "base\ncheckpoint\n");
    commit_all(&project, "unicron: checkpoint blocked-change");
    let changes = app.services.ticket_changes(id).await.unwrap();
    assert_eq!(changes.baseline_sha.as_deref(), Some(baseline.as_str()));
    assert_eq!(changes.head_sha, None);
    assert_eq!(file(&changes, "base.txt").additions, 1);
}

#[tokio::test]
async fn path_validation_and_symlink_escapes_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    init_repo(&project);
    write(&project, "README.md", "base\n");
    commit_all(&project, "baseline");
    write(&project, "untracked.txt", "ok\n");
    let outside = root.path().join("outside.txt");
    std::fs::write(&outside, "outside secret\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, project.join("link-escape.txt")).unwrap();
    }

    let app = test_app(&project);
    let id = seed_ticket(&app, &project, "path-change", Status::Implementing, None).await;
    let changes = app.services.ticket_changes(id).await.unwrap();
    assert!(
        changes
            .files
            .iter()
            .any(|file| file.path == "untracked.txt")
    );

    assert!(
        app.services
            .ticket_file_diff(id, "untracked.txt")
            .await
            .is_ok()
    );
    for bad in [
        "",
        "../outside.txt",
        "src/../../outside.txt",
        "/etc/passwd",
        "src\\lib.rs",
        ".git/config",
        ".unicron/state.json",
        "nested/.git/config",
        "has\0nul",
    ] {
        let error = app
            .services
            .ticket_file_diff(id, bad)
            .await
            .expect_err("invalid path must be refused");
        assert_eq!(error.code, "invalid_input", "path {bad:?}: {error}");
    }
    let missing = app
        .services
        .ticket_file_diff(id, "not-changed.txt")
        .await
        .expect_err("path outside listing must be refused");
    assert_eq!(missing.code, "not_found", "{missing}");

    #[cfg(unix)]
    {
        let error = app
            .services
            .ticket_file_diff(id, "link-escape.txt")
            .await
            .expect_err("symlink escape must be refused");
        assert_eq!(error.code, "invalid_input", "{error}");
        assert!(error.message.contains("project root"), "{error}");
    }
}

#[tokio::test]
async fn binary_and_truncated_files_are_marked() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    init_repo(&project);
    write(&project, "base.txt", "base\n");
    commit_all(&project, "baseline");

    let app = test_app(&project);
    let id = seed_ticket(&app, &project, "binary-change", Status::Implementing, None).await;

    std::fs::write(project.join("image.bin"), [0u8, 1, 2, 3, 0]).unwrap();
    let mut big = String::new();
    for index in 1..=2500 {
        big.push_str(&format!("line {index}\n"));
    }
    write(&project, "big.txt", &big);
    let huge = format!("{}\n", "x".repeat(600 * 1024));
    write(&project, "huge.txt", &huge);

    let changes = app.services.ticket_changes(id).await.unwrap();
    let image = file(&changes, "image.bin");
    assert!(image.binary);
    assert_eq!(image.additions, 0);
    assert_eq!(image.deletions, 0);
    let big_entry = file(&changes, "big.txt");
    assert!(!big_entry.binary);
    assert_eq!(big_entry.additions, 2500);
    assert!(file(&changes, "huge.txt").truncated);

    let binary_diff = app
        .services
        .ticket_file_diff(id, "image.bin")
        .await
        .unwrap();
    assert!(binary_diff.binary);
    assert!(binary_diff.hunks.is_empty());

    let big_diff = app.services.ticket_file_diff(id, "big.txt").await.unwrap();
    assert!(big_diff.truncated);
    let shown_lines: usize = big_diff.hunks.iter().map(|hunk| hunk.lines.len()).sum();
    assert_eq!(shown_lines, 2000);
    assert_eq!(big_diff.hunks[0].lines[0].new_line, Some(1));

    let huge_diff = app.services.ticket_file_diff(id, "huge.txt").await.unwrap();
    assert!(huge_diff.truncated);
    let shown: usize = huge_diff
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter())
        .map(|line| line.text.len())
        .sum();
    assert!(shown <= 512 * 1024, "bounded diff text: {shown}");
}

#[tokio::test]
async fn changed_file_list_caps_at_200_and_marks_truncated() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    init_repo(&project);
    write(&project, "base.txt", "base\n");
    commit_all(&project, "baseline");
    for index in 0..205 {
        write(
            &project,
            &format!("files/file-{index:03}.txt"),
            &format!("content {index}\n"),
        );
    }

    let app = test_app(&project);
    let id = seed_ticket(&app, &project, "many-files", Status::Implementing, None).await;
    let changes = app.services.ticket_changes(id).await.unwrap();
    assert!(changes.truncated);
    assert_eq!(changes.files.len(), 200);
    assert_eq!(changes.files[0].path, "files/file-000.txt");
    assert!(changes.files.iter().all(|file| !file.path.is_empty()));
}

#[tokio::test]
async fn missing_change_wrong_project_and_empty_repo_are_handled_gracefully() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let other = root.path().join("other");
    init_repo(&project);
    init_repo(&other);

    let app = test_app(&project);
    // No linked OpenSpec change: listing reports error in the DTO.
    let mut plain = Ticket::new("no change");
    plain.project = Some(project.to_string_lossy().into_owned());
    app.services.tickets.save(&mut plain).await.unwrap();
    let changes = app.services.ticket_changes(plain.id).await.unwrap();
    assert!(changes.files.is_empty());
    assert!(
        changes
            .error
            .as_deref()
            .is_some_and(|error| error.contains("linked OpenSpec change")),
        "{changes:?}"
    );
    let error = app
        .services
        .ticket_file_diff(plain.id, "any.txt")
        .await
        .expect_err("no linked change has no file diff");
    assert_eq!(error.code, "not_found");

    // Wrong project is refused by the active-project check.
    let wrong_id = seed_ticket(&app, &other, "wrong-project", Status::Implementing, None).await;
    let error = app
        .services
        .ticket_changes(wrong_id)
        .await
        .expect_err("ticket from another project is refused");
    assert_eq!(error.code, "wrong_project");
    let (status, body) = get(&app, &format!("/api/tickets/{wrong_id}/changes")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "wrong_project");

    // Unknown ticket id.
    let unknown: unicron_core::TicketId = "00000000-0000-0000-0000-000000000000".parse().unwrap();
    let (status, body) = get(&app, &format!("/api/tickets/{unknown}/changes")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // Empty git repository (no commits yet): graceful error in the DTO.
    let empty_id = seed_ticket(&app, &project, "empty-repo", Status::Implementing, None).await;
    let changes = app.services.ticket_changes(empty_id).await.unwrap();
    assert!(changes.files.is_empty());
    assert!(changes.baseline_sha.is_none());
    assert!(changes.error.is_some(), "{changes:?}");

    // Non-git directory: graceful error too.
    let non_git = root.path().join("plain-dir");
    std::fs::create_dir_all(&non_git).unwrap();
    let non_git_id = seed_ticket(&app, &project, "non-git", Status::Implementing, None).await;
    // Point this ticket at the non-git directory while keeping it active is
    // impossible (wrong_project wins), so exercise the module directly.
    let mut non_git_ticket = app
        .services
        .tickets
        .get(non_git_id)
        .await
        .unwrap()
        .expect("ticket saved");
    non_git_ticket.project = Some(non_git.to_string_lossy().into_owned());
    let dto = unicron_server::changes::list_ticket_changes(&non_git, &non_git_ticket).await;
    assert!(dto.error.is_some(), "{dto:?}");
}
