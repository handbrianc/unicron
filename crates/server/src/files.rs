//! Serving the factory project's OpenSpec documents over HTTP.
//!
//! The board links factory rules here instead of `file://` paths — browsers
//! refuse `file://` navigation from an http page, and the file lives on the
//! server's filesystem anyway (spec: the dashboard serves the factory's
//! OpenSpec documents). Read-only and confined to the project's `openspec/`
//! directory: a request whose target resolves outside it (traversal, or a
//! symlink escaping the subtree) is refused.

use std::path::Path as StdPath;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::state::AppServices;

/// The served subtree under the factory project root.
const OPENSPEC_DIR: &str = "openspec";

/// `GET /api/files/openspec/{*path}` — a file from the factory project's
/// `openspec/` directory. Anything outside the subtree (or missing) is 404;
/// the response never reveals whether a refused path exists.
pub async fn openspec_file(
    State(services): State<AppServices>,
    Path(path): Path<String>,
) -> Response {
    // No binding, no `openspec/` tree to serve (design D7): the same 404
    // style as a missing root, with the reason spelled out.
    let Some(project) = services.project.get() else {
        return not_bound();
    };
    let root = project.join(OPENSPEC_DIR);
    let target = root.join(&path);

    // `canonicalize` resolves symlinks and `..`; the target must stay inside
    // the subtree it claims to be in. A missing path fails here too.
    let result = tokio::task::spawn_blocking(move || {
        let root = std::fs::canonicalize(root).ok()?;
        let target = std::fs::canonicalize(target).ok()?;
        if !target.starts_with(&root) || !target.is_file() {
            return None;
        }
        let content = std::fs::read(&target).ok()?;
        Some((target, content))
    })
    .await;
    let (served, content) = match result {
        Ok(Some(file)) => file,
        _ => return not_found(),
    };

    // Only document formats are named; everything else — including HTML —
    // renders as plain text, so nothing under openspec/ can execute on the
    // dashboard's origin.
    let content_type = match extension(&served) {
        Some("yaml" | "yml") => "application/yaml",
        Some("md") => "text/markdown; charset=utf-8",
        Some("json") => "application/json",
        Some("txt") | None => "text/plain; charset=utf-8",
        Some(_) => "text/plain; charset=utf-8",
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Body::from(content),
    )
        .into_response()
}

fn extension(path: &StdPath) -> Option<&str> {
    path.extension().and_then(|e| e.to_str())
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        "no such file under the factory project's openspec/ directory",
    )
        .into_response()
}

/// The unbound answer: same style as [`not_found`], with the reason the
/// subtree does not exist (design D7 — the instance has no project yet).
fn not_bound() -> Response {
    (
        StatusCode::NOT_FOUND,
        "no factory project bound — create a project first",
    )
        .into_response()
}
