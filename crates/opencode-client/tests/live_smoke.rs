//! Live smoke tests against a real OpenCode server.
//!
//! Ignored by default so CI and parallel lanes never touch the live server:
//!
//! ```text
//! cargo test -p unicron-opencode-client --test live_smoke -- --ignored --nocapture
//! ```
//!
//! Configuration (all optional):
//! - `OPENCODE_BASE_URL` — server base URL (default `http://localhost:4096`)
//! - `OPENCODE_USERNAME` — basic-auth user (default `opencode`)
//! - `OPENCODE_PASSWORD` / `OPENCODE_SERVER_PASSWORD` — basic-auth password
//!   (needed when the server was started with a password, e.g. by OpenChamber)
//!
//! `live_read_only_smoke` only issues GETs and one event-stream subscription.
//! `live_session_create_delete_smoke` creates exactly ONE clearly-named
//! session and deletes it before asserting, per the task's smoke-test budget.

use std::time::Duration;

use futures_util::StreamExt;
use unicron_opencode_client::{
    CreateSessionRequest, MessageListQuery, OpenCodeClient, SessionListQuery,
};

const TIMEOUT: Duration = Duration::from_secs(10);

fn live_client() -> OpenCodeClient {
    let base =
        std::env::var("OPENCODE_BASE_URL").unwrap_or_else(|_| "http://localhost:4096".into());
    let mut client = OpenCodeClient::new(&base).expect("valid base URL");
    let password = std::env::var("OPENCODE_SERVER_PASSWORD")
        .or_else(|_| std::env::var("OPENCODE_PASSWORD"))
        .ok();
    if let Some(password) = password {
        let username = std::env::var("OPENCODE_USERNAME").unwrap_or_else(|_| "opencode".into());
        client = client.with_basic_auth(username, password);
    }
    client
}

#[tokio::test]
#[ignore = "touches a live OpenCode server; run explicitly with --ignored"]
async fn live_read_only_smoke() {
    let client = live_client();

    // GET /api/session — proves real-response decode of Session.Info.
    let sessions =
        tokio::time::timeout(TIMEOUT, client.list_sessions(&SessionListQuery::default()))
            .await
            .expect("list_sessions within timeout")
            .expect("live list sessions decodes");
    println!(
        "live GET /api/session: decoded {} sessions (first: {:?})",
        sessions.data.len(),
        sessions.data.first().map(|s| (&s.id, s.title.as_deref()))
    );
    assert!(
        !sessions.data.is_empty(),
        "expected at least one live session"
    );

    // Spot-check one session against its transcript endpoint.
    let first = &sessions.data[0];
    let page = client
        .list_messages(&first.id, &MessageListQuery::default())
        .await
        .expect("live transcript decodes");
    println!(
        "live GET /api/session/{}/message: decoded {} messages (kinds: {:?})",
        first.id,
        page.data.len(),
        page.data
            .iter()
            .take(5)
            .map(|m| m.kind().to_string())
            .collect::<Vec<_>>()
    );

    // GET /api/session/active — proves the map shape.
    let active = client
        .list_active_sessions()
        .await
        .expect("live active decodes");
    println!(
        "live GET /api/session/active: {} active sessions",
        active.len()
    );

    // GET /api/event — first event must arrive and decode within the window.
    let mut stream = client.subscribe().await.expect("live subscribe");
    let first_event = tokio::time::timeout(Duration::from_secs(15), stream.next())
        .await
        .expect("first event within timeout")
        .expect("stream open")
        .expect("event decodes");
    println!(
        "live GET /api/event: first event kind={} session={:?}",
        first_event.kind(),
        first_event.session_id()
    );
}

#[tokio::test]
#[ignore = "creates and deletes one clearly-named session on the live server; run explicitly with --ignored"]
async fn live_session_create_delete_smoke() {
    let client = live_client();
    let title = "unicron-opencode-client smoke test (deleted by test)";

    // The single permitted mutation: one clearly-named smoke session.
    let created = client
        .create_session(&CreateSessionRequest::new(title))
        .await
        .expect("live create session decodes");
    println!("live POST /api/session: created {}", created.id);
    assert_eq!(created.title.as_deref(), Some(title));

    client
        .delete_session(&created.id)
        .await
        .expect("live delete session");
    println!("live DELETE /api/session: deleted {}", created.id);

    // Gone: the follow-up GET must 404.
    let err = client
        .get_session(&created.id)
        .await
        .expect_err("deleted session 404s");
    assert_eq!(
        err.status(),
        Some(404),
        "expected 404 after delete, got {err:?}"
    );
}
