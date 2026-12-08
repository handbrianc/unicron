//! Task 5.2 Postgres integration test: the mirror persists ticket↔session
//! bindings and mirrored transcript entries into the real `sessions` and
//! `transcripts` tables, and the persisted transcript is queryable —
//! mirroring the stub event stream of the in-memory variant against
//! [`PgSessionStore`]/[`PgTranscriptStore`].
//!
//! Runs against the Compose Postgres but only in scratch databases (see
//! `mirror_common::pg`); requires the crate's `postgres` feature:
//!
//! ```text
//! cargo test -p unicron-orchestrator --features postgres
//! ```

#![cfg(feature = "postgres")]

mod mirror_common;

use std::sync::Arc;

use serde_json::json;
use sqlx::Row;
use tokio::sync::watch;
use unicron_core::{
    SessionStore, Ticket, TicketRepository, TranscriptStore,
    pg::{PgSessionStore, PgTicketRepository, PgTranscriptStore, run_migrations},
};
use unicron_opencode_client::OpenCodeClient;
use unicron_orchestrator::TranscriptMirror;

use mirror_common::{mount_stream, pg::ScratchDb, sse_body, until};

fn session_created(session_id: &str, title: String) -> serde_json::Value {
    json!({
        "id": "evt_created",
        "created": 1_796_462_399_842.0f64,
        "type": "session.created",
        "data": {
            "sessionID": session_id,
            "projectID": "proj",
            "location": {"directory": "/w"},
            "slug": "unicron",
            "version": "1",
            "title": title,
            "agent": "planner",
            "model": {"id": "test-model", "providerID": "test-provider"}
        }
    })
}

fn text_ended(session_id: &str, text: &str) -> serde_json::Value {
    json!({
        "id": "evt_text",
        "created": 1_796_462_399_900.0f64,
        "type": "session.text.ended",
        "data": {
            "sessionID": session_id,
            "assistantMessageID": "msg_1",
            "ordinal": 0,
            "text": text
        }
    })
}

#[tokio::test]
async fn the_mirror_persists_bindings_and_transcripts_that_are_queryable() {
    let Some((db, pool)) = ScratchDb::create("mirror").await else {
        return;
    };
    run_migrations(&pool)
        .await
        .expect("embedded migrations run in the scratch database");

    // The session foreign key requires a recorded ticket.
    let repo = PgTicketRepository::new(pool.clone());
    let mut ticket = Ticket::new("Ship cookie login");
    repo.save(&mut ticket).await.expect("ticket saved");

    // The scripted stream: a binding attempt for an unknown ticket (the
    // foreign key refuses it — the mirror must survive), then a real ticket
    // session that streams, completes, and is deleted.
    let server = wiremock::MockServer::start().await;
    let ghost_ticket = uuid::Uuid::now_v7();
    let body = sse_body(&[
        session_created(
            "ses_ghost",
            format!("unicron planner for ticket {ghost_ticket}"),
        ),
        session_created("ses_a", format!("unicron planner for ticket {}", ticket.id)),
        text_ended("ses_a", "on it: drafting the proposal"),
        json!({"id":"e3","created":1.0,"type":"session.execution.succeeded","data":{"sessionID":"ses_a"}}),
        json!({"id":"e4","type":"session.deleted","data":{"sessionID":"ses_a"}}),
    ]);
    mount_stream(&server, &body, 1).await;

    let sessions = PgSessionStore::new(pool.clone());
    let transcripts = PgTranscriptStore::new(pool.clone());
    let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
    let mirror = Arc::new(TranscriptMirror::new(client, sessions, transcripts));
    let (shutdown, receiver) = watch::channel(false);
    let task = mirror.clone().spawn(receiver);

    // The deletion is the last event: once the session row reads `closed`,
    // the whole stream was processed.
    until(|| async {
        sqlx::query("SELECT state FROM sessions WHERE id = 'ses_a'")
            .fetch_optional(&pool)
            .await
            .expect("query sessions")
            .map(|row| row.get::<String, _>("state") == "closed")
            .unwrap_or(false)
    })
    .await;

    // Binding: the ticket session is recorded and queryable per ticket,
    // with role and model from the event; the ghost session is not.
    let bound = mirror.sessions().list_for_ticket(ticket.id).await.unwrap();
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].session_id, "ses_a");
    assert_eq!(bound[0].role, unicron_core::ActorRole::Planner);
    assert_eq!(bound[0].model.as_deref(), Some("test-provider/test-model"));
    assert!(
        mirror
            .sessions()
            .list_for_ticket(ghost_ticket)
            .await
            .unwrap()
            .is_empty(),
        "the foreign key refused the ghost binding and the mirror survived"
    );
    let counted = sqlx::query("SELECT count(*) AS n FROM sessions")
        .fetch_one(&pool)
        .await
        .expect("count sessions")
        .get::<i64, _>("n");
    assert_eq!(counted, 1, "only the ticket session has a row");

    // Persisted transcript: queryable through the store...
    let transcript = mirror.transcripts().read("ses_a").await.unwrap();
    assert_eq!(transcript.len(), 2);
    assert_eq!(transcript[0].speaker, "assistant");
    assert_eq!(transcript[0].content, "on it: drafting the proposal");
    assert_eq!(transcript[1].speaker, "idle");
    assert_eq!(transcript[1].content, "run succeeded");
    assert!(
        mirror
            .transcripts()
            .read("ses_ghost")
            .await
            .unwrap()
            .is_empty(),
        "nothing is persisted for the refused binding"
    );

    // ...and directly in the table: gap-free per-session ordinals.
    let ordinals: Vec<i64> =
        sqlx::query("SELECT ordinal FROM transcripts WHERE session_id = 'ses_a' ORDER BY ordinal")
            .fetch_all(&pool)
            .await
            .expect("query transcripts")
            .into_iter()
            .map(|row| row.get::<i64, _>("ordinal"))
            .collect();
    assert_eq!(ordinals, vec![1, 2]);

    shutdown.send(true).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), task)
        .await
        .expect("mirror stops on shutdown")
        .expect("no panic");

    db.dispose(pool).await;
}
