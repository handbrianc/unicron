//! Task 5.2 integration test: the [`TranscriptMirror`] replays a scripted
//! OpenCode event stream (wiremock stub SSE server) and the persisted
//! transcript is queryable — with the in-memory stores.
//!
//! Covered: session binding from `session.created` (gateway title
//! convention), event filtering (tracked sessions only, deltas folded into
//! completed messages, unknown kinds ignored, heartbeats ignored),
//! explicit watch/close, session deletion closing the binding, reconnection
//! after a failed subscribe, and clean shutdown.

mod mirror_common;

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;
use unicron_core::{
    ActorRole, SessionHandle, SessionStore, TranscriptStore,
    memory::{InMemorySessionStore, InMemoryTranscriptStore},
};
use unicron_opencode_client::OpenCodeClient;
use unicron_orchestrator::TranscriptMirror;

use mirror_common::{mount_stream, sse_body, until};

const STOP: Duration = Duration::from_secs(2);

fn mirror(
    server: &wiremock::MockServer,
) -> Arc<TranscriptMirror<InMemorySessionStore, InMemoryTranscriptStore>> {
    let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
    Arc::new(TranscriptMirror::new(
        client,
        InMemorySessionStore::new(),
        InMemoryTranscriptStore::new(),
    ))
}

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
async fn a_scripted_stream_binds_sessions_and_mirrors_transcripts() {
    let server = wiremock::MockServer::start().await;
    let ticket = uuid::Uuid::now_v7();

    // The scripted stream: a ticket session (created, streamed with deltas,
    // completed), an unknown future event kind, a non-ticket session, and a
    // heartbeat (built into `sse_body`).
    let body = sse_body(&[
        json!({"id":"e0","type":"server.connected","data":{"stream":"s"}}),
        session_created("ses_a", format!("unicron planner for ticket {ticket}")),
        json!({"id":"e2","created":1.0,"type":"session.text.delta","data":{"sessionID":"ses_a","assistantMessageID":"m1","ordinal":0,"delta":"he"}}),
        json!({"id":"e3","created":1.0,"type":"session.text.delta","data":{"sessionID":"ses_a","assistantMessageID":"m1","ordinal":1,"delta":"llo"}}),
        json!({"id":"e4","created":1.0,"type":"session.text.ended","data":{"sessionID":"ses_a","assistantMessageID":"m1","ordinal":1,"text":"hello"}}),
        json!({"id":"e5","created":1.0,"type":"brand-new-future-kind","data":{"sessionID":"ses_a","payload":42}}),
        session_created("ses_b", "a plain chat".to_string()),
        text_ended("ses_b", "not a ticket session"),
        json!({"id":"e8","created":1.0,"type":"session.execution.succeeded","data":{"sessionID":"ses_a"}}),
    ]);
    mount_stream(&server, &body, 1).await;

    let mirror = mirror(&server);
    let (shutdown, receiver) = watch::channel(false);
    let task = mirror.clone().spawn(receiver);

    until(|| async { mirror.transcripts().read("ses_a").await.unwrap().len() == 2 }).await;

    // Binding: exactly the ticket session was recorded, with the role,
    // model, and open time from the event.
    let bound = mirror.sessions().list_for_ticket(ticket).await.unwrap();
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].session_id, "ses_a");
    assert_eq!(bound[0].role, ActorRole::Planner);
    assert_eq!(bound[0].model.as_deref(), Some("test-provider/test-model"));
    assert_eq!(
        bound[0].opened_at,
        chrono::DateTime::from_timestamp_millis(1_796_462_399_842).unwrap()
    );
    assert!(
        mirror
            .sessions()
            .list_for_ticket(uuid::Uuid::now_v7())
            .await
            .unwrap()
            .is_empty(),
        "non-ticket sessions are not bound"
    );

    // Mirror: the deltas were folded into one completed entry (no per-delta
    // spam), the run outcome is a marker, and nothing leaked in from the
    // unknown kind or the non-ticket session.
    let transcript = mirror.transcripts().read("ses_a").await.unwrap();
    assert_eq!(transcript.len(), 2);
    assert_eq!(transcript[0].speaker, "assistant");
    assert_eq!(transcript[0].content, "hello");
    assert_eq!(transcript[1].speaker, "idle");
    assert_eq!(transcript[1].content, "run succeeded");
    assert!(
        mirror.transcripts().read("ses_b").await.unwrap().is_empty(),
        "non-ticket sessions are not mirrored"
    );

    shutdown.send(true).unwrap();
    tokio::time::timeout(STOP, task)
        .await
        .expect("mirror stops on shutdown")
        .expect("no panic");
}

#[tokio::test]
async fn a_failed_subscribe_is_retried_and_the_mirror_survives() {
    let server = wiremock::MockServer::start().await;
    // First subscribe attempt fails (server not ready); the next one streams.
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/api/event"))
        .respond_with(wiremock::ResponseTemplate::new(503).set_body_string("not ready yet"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let ticket = uuid::Uuid::now_v7();
    let body = sse_body(&[
        session_created("ses_a", format!("unicron verifier for ticket {ticket}")),
        text_ended("ses_a", "suites pass"),
    ]);
    mount_stream(&server, &body, 1).await;

    let mirror = mirror(&server);
    let (shutdown, receiver) = watch::channel(false);
    let task = mirror.clone().spawn(receiver);

    until(|| async { mirror.transcripts().read("ses_a").await.unwrap().len() == 1 }).await;
    assert_eq!(
        mirror
            .sessions()
            .list_for_ticket(ticket)
            .await
            .unwrap()
            .len(),
        1,
        "the binding was recorded on the successful attempt"
    );

    // After the stream ends, the exhausted mock answers 404 to every retry:
    // the mirror must keep (re)trying instead of dying, then stop cleanly.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !task.is_finished(),
        "the mirror keeps retrying after stream loss"
    );
    shutdown.send(true).unwrap();
    tokio::time::timeout(STOP, task)
        .await
        .expect("mirror stops on shutdown")
        .expect("no panic");
}

#[tokio::test]
async fn watch_and_close_drive_the_registry_and_the_session_store() {
    let server = wiremock::MockServer::start().await;
    let ticket = uuid::Uuid::now_v7();

    // A session bound explicitly (its session.created is long past), which
    // the stream later reports as deleted; and a session closed explicitly
    // whose events the stream still carries afterwards.
    let body = sse_body(&[
        text_ended("ses_deleted", "before deletion"),
        json!({"id":"d1","type":"session.deleted","data":{"sessionID":"ses_deleted"}}),
        text_ended("ses_deleted", "after deletion"),
        text_ended("ses_closed", "should never be mirrored"),
    ]);
    mount_stream(&server, &body, 1).await;

    let mirror = mirror(&server);
    let watch_handle = SessionHandle {
        session_id: "ses_deleted".to_string(),
        ticket_id: ticket,
        role: ActorRole::Implementer,
        model: None,
        opened_at: unicron_core::time::now(),
    };
    mirror.watch(&watch_handle).await.unwrap();
    assert_eq!(mirror.watched().len(), 1);

    let close_handle = SessionHandle {
        session_id: "ses_closed".to_string(),
        ticket_id: ticket,
        role: ActorRole::Planner,
        model: None,
        opened_at: unicron_core::time::now(),
    };
    mirror.watch(&close_handle).await.unwrap();
    // Explicit close: the binding is recorded closed and mirroring stops.
    mirror.close_session("ses_closed").await.unwrap();
    assert!(mirror.close_session("ses_closed").await.is_err());

    let (shutdown, receiver) = watch::channel(false);
    let task = mirror.clone().spawn(receiver);

    until(|| async {
        mirror
            .transcripts()
            .read("ses_deleted")
            .await
            .unwrap()
            .len()
            == 1
    })
    .await;

    let transcript = mirror.transcripts().read("ses_deleted").await.unwrap();
    assert_eq!(transcript[0].content, "before deletion");

    // Give the loop a beat to process the rest of the body, then assert the
    // filtered events stayed filtered.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        mirror
            .transcripts()
            .read("ses_deleted")
            .await
            .unwrap()
            .len(),
        1,
        "entries after the deletion are ignored"
    );
    assert!(
        mirror
            .transcripts()
            .read("ses_closed")
            .await
            .unwrap()
            .is_empty(),
        "a closed session is not mirrored"
    );
    assert!(
        mirror.watched().is_empty(),
        "both sessions left the registry"
    );

    shutdown.send(true).unwrap();
    tokio::time::timeout(STOP, task)
        .await
        .expect("mirror stops on shutdown")
        .expect("no panic");
}
