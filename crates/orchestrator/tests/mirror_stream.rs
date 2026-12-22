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
async fn session_created_preserves_model_variants_in_history() {
    let server = wiremock::MockServer::start().await;
    let ticket = uuid::Uuid::now_v7();
    let mut low = session_created("ses_low", format!("unicron planner for ticket {ticket}"));
    low["data"]["model"]["variant"] = json!("low");
    let mut high = session_created("ses_high", format!("unicron planner for ticket {ticket}"));
    high["data"]["model"]["variant"] = json!("high");
    mount_stream(&server, &sse_body(&[low, high]), 1).await;

    let mirror = mirror(&server);
    let (shutdown, receiver) = watch::channel(false);
    let task = mirror.clone().spawn(receiver);
    until(|| async {
        mirror
            .sessions()
            .list_for_ticket(ticket)
            .await
            .unwrap()
            .len()
            == 2
    })
    .await;

    let bound = mirror.sessions().list_for_ticket(ticket).await.unwrap();
    for (session_id, model) in [
        ("ses_low", "test-provider/test-model#low"),
        ("ses_high", "test-provider/test-model#high"),
    ] {
        assert_eq!(
            bound
                .iter()
                .find(|session| session.session_id == session_id)
                .unwrap()
                .model
                .as_deref(),
            Some(model)
        );
    }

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

/// A binding remains pending until `record_opened` succeeds. Transcript
/// events wait on that claim instead of mirroring into an uncommitted bind.
#[tokio::test]
async fn pending_bind_waits_before_mirroring_transcript() {
    let server = wiremock::MockServer::start().await;
    mount_stream(
        &server,
        &sse_body(&[text_ended("ses_pending", "wait for commit")]),
        1,
    )
    .await;

    let store = mirror_common::GatedSessionStore::new();
    let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
    let mirror = Arc::new(TranscriptMirror::new(
        client,
        store.clone(),
        InMemoryTranscriptStore::new(),
    ));
    let handle = SessionHandle {
        session_id: "ses_pending".to_string(),
        ticket_id: uuid::Uuid::now_v7(),
        role: ActorRole::Planner,
        model: None,
        opened_at: unicron_core::time::now(),
    };

    let binding_mirror = mirror.clone();
    let binding_handle = handle.clone();
    let binding = tokio::spawn(async move { binding_mirror.watch(&binding_handle).await });
    store.opening_started().await;
    assert!(
        mirror.watched().is_empty(),
        "pending binds are not committed"
    );

    let (shutdown, receiver) = watch::channel(false);
    let task = mirror.clone().spawn(receiver);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        mirror
            .transcripts()
            .read("ses_pending")
            .await
            .unwrap()
            .is_empty()
    );
    store.finish_opening(false);
    binding.await.unwrap().unwrap();
    until(|| async {
        mirror
            .transcripts()
            .read("ses_pending")
            .await
            .unwrap()
            .len()
            == 1
    })
    .await;

    shutdown.send(true).unwrap();
    tokio::time::timeout(STOP, task)
        .await
        .expect("mirror stops on shutdown")
        .expect("no panic");
}

#[tokio::test]
async fn competing_watch_waits_and_retries_after_rollback() {
    let server = wiremock::MockServer::start().await;
    for cancel in [false, true] {
        let store = mirror_common::GatedSessionStore::new();
        let mirror = Arc::new(TranscriptMirror::new(
            OpenCodeClient::new(&server.uri()).unwrap(),
            store.clone(),
            InMemoryTranscriptStore::new(),
        ));
        let handle = SessionHandle {
            session_id: "ses_retry".to_string(),
            ticket_id: uuid::Uuid::now_v7(),
            role: ActorRole::Planner,
            model: None,
            opened_at: unicron_core::time::now(),
        };
        let first_mirror = mirror.clone();
        let first_handle = handle.clone();
        let first = tokio::spawn(async move { first_mirror.watch(&first_handle).await });
        store.opening_started().await;
        let second_mirror = mirror.clone();
        let second_handle = handle.clone();
        let mut second = tokio::spawn(async move { second_mirror.watch(&second_handle).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut second)
                .await
                .is_err(),
            "a competing watch cannot report success while the binding is pending"
        );
        if cancel {
            first.abort();
            assert!(first.await.unwrap_err().is_cancelled());
        } else {
            store.finish_opening(true);
            assert!(first.await.unwrap().is_err());
        }
        store.opening_started().await;
        assert!(mirror.watched().is_empty());
        store.finish_opening(false);
        second.await.unwrap().unwrap();
        assert_eq!(mirror.watched(), vec![handle]);
    }
}

#[tokio::test]
async fn transcript_events_retry_a_pending_bind_that_rolls_back() {
    let server = wiremock::MockServer::start().await;
    for retry_fails in [false, true] {
        mount_stream(
            &server,
            &sse_body(&[text_ended("ses_failed", "not committed")]),
            1,
        )
        .await;
        let store = mirror_common::GatedSessionStore::new();
        let mirror = Arc::new(TranscriptMirror::new(
            OpenCodeClient::new(&server.uri()).unwrap(),
            store.clone(),
            InMemoryTranscriptStore::new(),
        ));
        let handle = SessionHandle {
            session_id: "ses_failed".to_string(),
            ticket_id: uuid::Uuid::now_v7(),
            role: ActorRole::Planner,
            model: None,
            opened_at: unicron_core::time::now(),
        };
        let binding_mirror = mirror.clone();
        let binding = tokio::spawn(async move { binding_mirror.watch(&handle).await });
        store.opening_started().await;
        let (shutdown, receiver) = watch::channel(false);
        let task = mirror.clone().spawn(receiver);
        tokio::time::sleep(Duration::from_millis(50)).await;
        store.finish_opening(true);
        assert!(binding.await.unwrap().is_err());
        store.opening_started().await;
        assert!(mirror.watched().is_empty());
        assert!(
            mirror
                .transcripts()
                .read("ses_failed")
                .await
                .unwrap()
                .is_empty()
        );
        store.finish_opening(retry_fails);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(mirror.watched().is_empty(), retry_fails);
        assert_eq!(
            mirror.transcripts().read("ses_failed").await.unwrap().len(),
            usize::from(!retry_fails)
        );
        shutdown.send(true).unwrap();
        tokio::time::timeout(STOP, task).await.unwrap().unwrap();
        server.reset().await;
    }
}

#[tokio::test]
async fn concurrent_wrong_role_watch_waits_then_refuses_the_committed_binding() {
    let server = wiremock::MockServer::start().await;
    let store = mirror_common::GatedSessionStore::new();
    let mirror = Arc::new(TranscriptMirror::new(
        OpenCodeClient::new(&server.uri()).unwrap(),
        store.clone(),
        InMemoryTranscriptStore::new(),
    ));
    let handle = SessionHandle {
        session_id: "ses_wrong_role".to_string(),
        ticket_id: uuid::Uuid::now_v7(),
        role: ActorRole::Planner,
        model: None,
        opened_at: unicron_core::time::now(),
    };
    let first_mirror = mirror.clone();
    let first_handle = handle.clone();
    let first = tokio::spawn(async move { first_mirror.watch(&first_handle).await });
    store.opening_started().await;
    let wrong_role = SessionHandle {
        role: ActorRole::Verifier,
        ..handle.clone()
    };
    let second_mirror = mirror.clone();
    let mut second = tokio::spawn(async move { second_mirror.watch(&wrong_role).await });
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut second)
            .await
            .is_err()
    );
    store.finish_opening(false);
    first.await.unwrap().unwrap();
    let error = second.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("planner"));
    assert!(error.to_string().contains("verifier"));
    assert_eq!(mirror.watched(), vec![handle.clone()]);
    assert_eq!(
        store.list_for_ticket(handle.ticket_id).await.unwrap(),
        vec![handle]
    );
}

#[tokio::test]
async fn shutdown_cancels_a_pending_stream_binding() {
    let server = wiremock::MockServer::start().await;
    mount_stream(
        &server,
        &sse_body(&[session_created(
            "ses_shutdown",
            format!("unicron planner for ticket {}", uuid::Uuid::now_v7()),
        )]),
        1,
    )
    .await;
    let store = mirror_common::GatedSessionStore::new();
    let mirror = Arc::new(TranscriptMirror::new(
        OpenCodeClient::new(&server.uri()).unwrap(),
        store.clone(),
        InMemoryTranscriptStore::new(),
    ));
    let binding_mirror = mirror.clone();
    let binding = tokio::spawn(async move {
        binding_mirror
            .watch(&SessionHandle {
                session_id: "ses_shutdown".to_string(),
                ticket_id: uuid::Uuid::now_v7(),
                role: ActorRole::Planner,
                model: None,
                opened_at: unicron_core::time::now(),
            })
            .await
    });
    store.opening_started().await;
    let (shutdown, receiver) = watch::channel(false);
    let task = mirror.clone().spawn(receiver);
    tokio::time::sleep(Duration::from_millis(50)).await;
    shutdown.send(true).unwrap();
    tokio::time::timeout(STOP, task).await.unwrap().unwrap();
    assert!(mirror.watched().is_empty());
    binding.abort();
    assert!(binding.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn shutdown_finishes_in_flight_transcript_and_close_writes() {
    for close in [false, true] {
        let server = wiremock::MockServer::start().await;
        let store = mirror_common::GatedSessionStore::new();
        let transcripts = mirror_common::GatedTranscriptStore::new();
        let mirror = Arc::new(TranscriptMirror::new(
            OpenCodeClient::new(&server.uri()).unwrap(),
            store.clone(),
            transcripts.clone(),
        ));
        let handle = SessionHandle {
            session_id: "ses_persist".to_string(),
            ticket_id: uuid::Uuid::now_v7(),
            role: ActorRole::Planner,
            model: None,
            opened_at: unicron_core::time::now(),
        };
        store.finish_opening(false);
        mirror.watch(&handle).await.unwrap();
        store.opening_started().await;
        store.gate_closes();
        let event = if close {
            json!({"id":"delete","type":"session.deleted","data":{"sessionID":"ses_persist"}})
        } else {
            text_ended("ses_persist", "persist before shutdown")
        };
        mount_stream(&server, &sse_body(&[event]), 1).await;
        let (shutdown, receiver) = watch::channel(false);
        let mut task = mirror.clone().spawn(receiver);
        if close {
            store.opening_started().await;
        } else {
            tokio::time::timeout(STOP, transcripts.started.acquire())
                .await
                .unwrap()
                .unwrap()
                .forget();
        }
        shutdown.send(true).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut task)
                .await
                .is_err(),
            "shutdown must not cancel in-flight persistence"
        );
        if close {
            store.finish_opening(false);
        } else {
            transcripts.release.add_permits(1);
        }
        tokio::time::timeout(STOP, task).await.unwrap().unwrap();
        if close {
            assert!(mirror.watched().is_empty());
        } else {
            assert_eq!(
                mirror.transcripts().read("ses_persist").await.unwrap()[0].content,
                "persist before shutdown"
            );
        }
    }
}

#[tokio::test]
async fn session_created_retries_a_pending_watch_that_rolls_back() {
    let server = wiremock::MockServer::start().await;
    let store = mirror_common::GatedSessionStore::new();
    let mirror = Arc::new(TranscriptMirror::new(
        OpenCodeClient::new(&server.uri()).unwrap(),
        store.clone(),
        InMemoryTranscriptStore::new(),
    ));
    let handle = SessionHandle {
        session_id: "ses_created_retry".to_string(),
        ticket_id: uuid::Uuid::now_v7(),
        role: ActorRole::Planner,
        model: None,
        opened_at: unicron_core::time::now(),
    };
    mount_stream(
        &server,
        &sse_body(&[
            session_created(
                &handle.session_id,
                format!("unicron planner for ticket {}", handle.ticket_id),
            ),
            text_ended(&handle.session_id, "after committed retry"),
        ]),
        1,
    )
    .await;
    let binding_mirror = mirror.clone();
    let binding_handle = handle.clone();
    let binding = tokio::spawn(async move { binding_mirror.watch(&binding_handle).await });
    store.opening_started().await;
    let (shutdown, receiver) = watch::channel(false);
    let task = mirror.clone().spawn(receiver);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(mirror.watched().is_empty());
    store.finish_opening(true);
    assert!(binding.await.unwrap().is_err());
    store.opening_started().await;
    assert!(
        mirror
            .transcripts()
            .read(&handle.session_id)
            .await
            .unwrap()
            .is_empty()
    );
    store.finish_opening(false);
    until(|| async {
        mirror
            .transcripts()
            .read(&handle.session_id)
            .await
            .unwrap()
            .len()
            == 1
    })
    .await;
    assert_eq!(mirror.watched().len(), 1);
    shutdown.send(true).unwrap();
    tokio::time::timeout(STOP, task).await.unwrap().unwrap();
}

/// Concurrent bind attempts (two explicit watches here; the session-created
/// path shares the same claim) reach the store exactly once — the
/// claim-then-await mirror (design D6) closes the check-then-act race that
/// spanned the store round-trip.
#[tokio::test]
async fn concurrent_binds_record_the_session_once() {
    let server = wiremock::MockServer::start().await;
    // The store round-trip is delayed so both binds would overlap without
    // the watched-slot claim.
    let store = mirror_common::CountingSessionStore::new(Duration::from_millis(100));
    let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
    let mirror = Arc::new(TranscriptMirror::new(
        client,
        store.clone(),
        InMemoryTranscriptStore::new(),
    ));

    let handle = SessionHandle {
        session_id: "ses_race".to_string(),
        ticket_id: uuid::Uuid::now_v7(),
        role: ActorRole::Planner,
        model: None,
        opened_at: unicron_core::time::now(),
    };
    let (first, second) = tokio::join!(mirror.watch(&handle), mirror.watch(&handle));
    first.unwrap();
    second.unwrap();

    assert_eq!(
        store.opens(),
        1,
        "the concurrent binds recorded the session once"
    );
    assert_eq!(mirror.watched().len(), 1);
    assert_eq!(
        mirror
            .sessions()
            .list_for_ticket(handle.ticket_id)
            .await
            .unwrap()
            .len(),
        1
    );
}

/// A store failure while closing must not sever the mirror (design D6):
/// the session stays watched, its events keep mirroring, and the close
/// lands on a later attempt.
#[tokio::test]
async fn a_failed_close_keeps_the_session_watched() {
    let server = wiremock::MockServer::start().await;
    let ticket = uuid::Uuid::now_v7();
    let store = mirror_common::FlakySessionStore::new();
    let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
    let mirror = Arc::new(TranscriptMirror::new(
        client,
        store.clone(),
        InMemoryTranscriptStore::new(),
    ));

    let handle = SessionHandle {
        session_id: "ses_flaky".to_string(),
        ticket_id: ticket,
        role: ActorRole::Implementer,
        model: None,
        opened_at: unicron_core::time::now(),
    };
    mirror.watch(&handle).await.unwrap();

    // The close fails (transient store error): the session stays watched.
    store.arm_close_failures();
    assert!(mirror.close_session("ses_flaky").await.is_err());
    assert_eq!(
        mirror.watched().len(),
        1,
        "a failed close does not un-watch the session"
    );

    // Its events keep mirroring on the live stream.
    let body = sse_body(&[text_ended("ses_flaky", "still mirroring")]);
    mount_stream(&server, &body, 1).await;
    let (shutdown, receiver) = watch::channel(false);
    let task = mirror.clone().spawn(receiver);
    until(|| async { mirror.transcripts().read("ses_flaky").await.unwrap().len() == 1 }).await;

    // The close lands once the store recovers (the deletion event or the
    // explicit close retries).
    store.heal();
    mirror.close_session("ses_flaky").await.unwrap();
    assert!(
        mirror.watched().is_empty(),
        "the recovered close un-watches the session"
    );

    shutdown.send(true).unwrap();
    tokio::time::timeout(STOP, task)
        .await
        .expect("mirror stops on shutdown")
        .expect("no panic");
}

/// A store refusal while binding rolls the watched-slot claim back (design
/// D6): the mirror does not believe a binding the store does not hold, so a
/// retry can bind cleanly.
#[tokio::test]
async fn a_failed_bind_rolls_the_claim_back() {
    let server = wiremock::MockServer::start().await;
    let store = mirror_common::FlakySessionStore::new();
    let client = OpenCodeClient::new(&server.uri()).expect("valid base URL");
    let mirror = TranscriptMirror::new(client, store.clone(), InMemoryTranscriptStore::new());

    let handle = SessionHandle {
        session_id: "ses_rollback".to_string(),
        ticket_id: uuid::Uuid::now_v7(),
        role: ActorRole::Planner,
        model: None,
        opened_at: unicron_core::time::now(),
    };
    store.fail_next_open();
    assert!(mirror.watch(&handle).await.is_err());
    assert!(
        mirror.watched().is_empty(),
        "the failed bind does not leave a claimed watched slot"
    );

    // The retry binds cleanly.
    mirror.watch(&handle).await.unwrap();
    assert_eq!(mirror.watched().len(), 1);
    assert_eq!(
        mirror
            .sessions()
            .list_for_ticket(handle.ticket_id)
            .await
            .unwrap()
            .len(),
        1
    );
}
