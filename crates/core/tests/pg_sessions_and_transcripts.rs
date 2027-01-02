//! Task 4.2: session links and persisted transcripts against real Postgres
//! (design D8 `sessions`/`transcripts`). Scratch databases only.

#![cfg(feature = "postgres")]

mod pg_common;

use chrono::{Duration, Utc};
use sqlx::Row;
use unicron_core::pg::{PgSessionStore, PgTicketRepository, PgTranscriptStore};
use unicron_core::ports::{SessionStore, TicketRepository, TranscriptStore};
use unicron_core::{ActorRole, SessionHandle, StorageError, Ticket};

async fn scratch(label: &str) -> Option<(pg_common::ScratchDb, sqlx::PgPool, Ticket)> {
    let (db, pool) = pg_common::ScratchDb::create(label).await?;
    unicron_core::pg::run_migrations(&pool)
        .await
        .expect("embedded migrations run in the scratch database");
    let repo = PgTicketRepository::new(pool.clone());
    let mut ticket = Ticket::new("Ship cookie login");
    repo.save(&mut ticket).await.expect("ticket saved");
    Some((db, pool, ticket))
}

fn handle(
    ticket_id: uuid::Uuid,
    role: ActorRole,
    session_id: &str,
    opened_at: chrono::DateTime<Utc>,
) -> SessionHandle {
    SessionHandle {
        session_id: session_id.to_string(),
        ticket_id,
        role,
        model: Some("anthropic/claude-opus-4".to_string()),
        opened_at,
    }
}

fn entry(speaker: &str, content: &str) -> unicron_core::TranscriptEntry {
    unicron_core::TranscriptEntry {
        speaker: speaker.to_string(),
        content: content.to_string(),
        at: Utc::now(),
        model: None,
        previous_model: None,
        tools: Vec::new(),
    }
}

#[tokio::test]
async fn sessions_are_linked_to_tickets_and_listable() {
    let Some((db, pool, ticket)) = scratch("sessions").await else {
        return;
    };
    let store = PgSessionStore::new(pool.clone());

    let planner = handle(ticket.id, ActorRole::Planner, "sess-planner", Utc::now());
    let opened_later = planner.opened_at + Duration::seconds(5);
    let verifier = handle(
        ticket.id,
        ActorRole::Verifier,
        "sess-verifier",
        opened_later,
    );
    store.record_opened(&planner).await.unwrap();
    store.record_opened(&planner).await.unwrap();
    store.record_opened(&verifier).await.unwrap();

    let listed = store.list_for_ticket(ticket.id).await.unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].session_id, "sess-planner", "oldest first");
    assert_eq!(listed[1].session_id, "sess-verifier");
    assert_eq!(listed[1].role, ActorRole::Verifier);
    assert_eq!(listed[1].model.as_deref(), Some("anthropic/claude-opus-4"));

    let other_ticket = Ticket::new("other ticket");
    let conflicting = handle(
        other_ticket.id,
        ActorRole::Planner,
        "sess-planner",
        Utc::now(),
    );
    assert!(matches!(
        store.record_opened(&conflicting).await,
        Err(StorageError::Backend(_))
    ));

    // A different role on the same session is a double bind too (design D7:
    // one idempotency contract in every store, matching on ticket AND role).
    let hijacked_role = handle(ticket.id, ActorRole::Verifier, "sess-planner", Utc::now());
    let error = store
        .record_opened(&hijacked_role)
        .await
        .expect_err("refused");
    assert!(
        error.to_string().contains("verifier"),
        "the refusal names the disagreeing role: {error}"
    );
    assert_eq!(
        store.list_for_ticket(ticket.id).await.unwrap().len(),
        2,
        "the refused bind recorded nothing"
    );

    // Sessions of other tickets do not leak in.
    assert!(
        store
            .list_for_ticket(other_ticket.id)
            .await
            .unwrap()
            .is_empty()
    );

    // Closing is recorded and idempotent; unknown sessions are refused.
    store.record_closed("sess-verifier").await.unwrap();
    store.record_closed("sess-verifier").await.unwrap();
    let result = store.record_closed("sess-unknown").await;
    assert!(matches!(result, Err(StorageError::Backend(_))));
    let open = store.list_open_for_ticket(ticket.id).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].session_id, "sess-planner");

    // The state column is queryable for the active-work indicator.
    let states = sqlx::query("SELECT id, state FROM sessions ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(states.len(), 2);
    for row in states {
        let state = row.get::<String, _>("state");
        if row.get::<String, _>("id") == "sess-verifier" {
            assert_eq!(state, "closed");
        } else {
            assert_eq!(state, "open");
        }
    }

    db.dispose(pool).await;
}

#[tokio::test]
async fn session_step_marker_and_latest_open_lookup_follow_reuse_rules() {
    let Some((db, pool, ticket)) = scratch("session_step_marker").await else {
        return;
    };
    let store = PgSessionStore::new(pool.clone());
    let now = Utc::now();

    let older = handle(
        ticket.id,
        ActorRole::Planner,
        "sess-planner-older",
        now - Duration::seconds(30),
    );
    let newer = handle(
        ticket.id,
        ActorRole::Planner,
        "sess-planner-newer",
        now - Duration::seconds(10),
    );
    let verifier = handle(
        ticket.id,
        ActorRole::Verifier,
        "sess-verifier",
        now - Duration::seconds(5),
    );
    store.record_opened(&older).await.unwrap();
    store.record_opened(&newer).await.unwrap();
    store.record_opened(&verifier).await.unwrap();

    // New rows default to a NULL step marker; latest-open selects the newest
    // open non-closing session for the exact ticket+role pair.
    let records = store
        .list_session_records_for_ticket(ticket.id)
        .await
        .unwrap();
    assert_eq!(records.len(), 3);
    assert!(records.iter().all(|record| record.last_step_at.is_none()));
    let latest = store
        .latest_open_for_ticket_role(ticket.id, ActorRole::Planner)
        .await
        .unwrap()
        .expect("latest open planner session");
    assert_eq!(latest.handle.session_id, "sess-planner-newer");

    // Claiming a step persists the marker and exposes it on read. Postgres
    // stores timestamps at microsecond precision, so compare a microsecond-
    // aligned timestamp.
    let claimed_at =
        chrono::DateTime::from_timestamp_micros((now + Duration::seconds(1)).timestamp_micros())
            .unwrap();
    store
        .mark_step_started("sess-planner-newer", claimed_at)
        .await
        .unwrap();
    let stored = store
        .list_session_records_for_ticket(ticket.id)
        .await
        .unwrap()
        .into_iter()
        .find(|record| record.handle.session_id == "sess-planner-newer")
        .expect("recorded session");
    assert_eq!(stored.last_step_at, Some(claimed_at));
    let row = sqlx::query("SELECT last_step_at FROM sessions WHERE id = $1")
        .bind("sess-planner-newer")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        row.try_get::<Option<chrono::DateTime<Utc>>, _>("last_step_at")
            .unwrap(),
        Some(claimed_at)
    );

    // Closed sessions are skipped by latest-open (falling back to the older
    // open planner session); closing sessions are skipped too.
    store.record_closed("sess-planner-newer").await.unwrap();
    let latest = store
        .latest_open_for_ticket_role(ticket.id, ActorRole::Planner)
        .await
        .unwrap()
        .expect("older planner session remains open");
    assert_eq!(latest.handle.session_id, "sess-planner-older");
    assert_eq!(latest.last_step_at, None);

    store.mark_closing("sess-planner-older").await.unwrap();
    assert_eq!(
        store
            .latest_open_for_ticket_role(ticket.id, ActorRole::Planner)
            .await
            .unwrap(),
        None,
        "closing sessions are not reusable"
    );

    // Closed and unknown sessions cannot claim a step marker.
    assert!(
        store
            .mark_step_started("sess-planner-newer", claimed_at)
            .await
            .is_err()
    );
    assert!(
        store
            .mark_step_started("sess-unknown", claimed_at)
            .await
            .is_err()
    );
    // Other roles expose only their own sessions.
    let latest_verifier = store
        .latest_open_for_ticket_role(ticket.id, ActorRole::Verifier)
        .await
        .unwrap()
        .expect("verifier session");
    assert_eq!(latest_verifier.handle.session_id, "sess-verifier");

    db.dispose(pool).await;
}

#[tokio::test]
async fn sessions_track_directory_current_role_and_switch_history() {
    let Some((db, pool, ticket)) = scratch("sessions_ticket_scope").await else {
        return;
    };
    let store = PgSessionStore::new(pool.clone());
    let opened = handle(ticket.id, ActorRole::Planner, "sess-shared", Utc::now());
    store
        .record_opened_in(&opened, Some("/projects/alpha"))
        .await
        .unwrap();
    // Idempotent re-bind with the same opening role fills/keeps directory.
    store
        .record_opened_in(&opened, Some("/projects/other"))
        .await
        .unwrap();
    store
        .record_switch("sess-shared", ActorRole::Implementer, Some("p/impl#low"))
        .await
        .unwrap();
    let latest = store
        .latest_open_for_ticket(ticket.id)
        .await
        .unwrap()
        .expect("open ticket session");
    assert_eq!(latest.directory.as_deref(), Some("/projects/alpha"));
    assert_eq!(latest.handle.role, ActorRole::Planner, "opening role stays");
    assert_eq!(latest.current_role(), ActorRole::Implementer);
    assert_eq!(latest.handle.model.as_deref(), Some("p/impl#low"));
    let roles: Vec<ActorRole> = latest.role_history.iter().map(|s| s.role).collect();
    assert_eq!(roles, vec![ActorRole::Planner, ActorRole::Implementer]);
    assert_eq!(latest.role_history[1].model.as_deref(), Some("p/impl#low"));

    // Listing attaches history for every ticket session.
    let records = store
        .list_session_records_for_ticket(ticket.id)
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].role_history.len(), 2);

    // A second role session for the same ticket is refused as a double bind.
    let conflicting_role = handle(ticket.id, ActorRole::Verifier, "sess-shared", Utc::now());
    assert!(
        store.record_opened(&conflicting_role).await.is_err(),
        "opening role mismatch remains refused"
    );

    store.record_closed("sess-shared").await.unwrap();
    assert!(
        store
            .latest_open_for_ticket(ticket.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .record_switch("sess-shared", ActorRole::Verifier, None)
            .await
            .is_err()
    );

    db.dispose(pool).await;
}

#[tokio::test]
async fn sessions_require_a_known_ticket() {
    let Some((db, pool, _ticket)) = scratch("sessions_fk").await else {
        return;
    };
    let store = PgSessionStore::new(pool.clone());

    let ghost = handle(
        Ticket::new("ghost").id,
        ActorRole::Planner,
        "sess-ghost",
        Utc::now(),
    );
    let result = store.record_opened(&ghost).await;
    assert!(
        matches!(result, Err(StorageError::Backend(_))),
        "the ticket foreign key enforces session links"
    );

    db.dispose(pool).await;
}

#[tokio::test]
async fn transcripts_persist_in_ordinal_order() {
    let Some((db, pool, ticket)) = scratch("transcripts").await else {
        return;
    };
    let sessions = PgSessionStore::new(pool.clone());
    let transcripts = PgTranscriptStore::new(pool.clone());

    let opened = handle(ticket.id, ActorRole::Implementer, "sess-impl", Utc::now());
    sessions.record_opened(&opened).await.unwrap();

    transcripts
        .append("sess-impl", &entry("user", "implement the change"))
        .await
        .unwrap();
    transcripts
        .append(
            "sess-impl",
            &entry("assistant", "on it: editing src/auth.rs"),
        )
        .await
        .unwrap();

    // Appends to another session do not interleave the ordinals.
    let verifier = handle(ticket.id, ActorRole::Verifier, "sess-verifier", Utc::now());
    sessions.record_opened(&verifier).await.unwrap();
    transcripts
        .append("sess-verifier", &entry("user", "run the suites"))
        .await
        .unwrap();

    let transcript = transcripts.read("sess-impl").await.unwrap();
    assert_eq!(transcript.len(), 2);
    assert_eq!(transcript[0].speaker, "user");
    assert_eq!(transcript[0].content, "implement the change");
    assert_eq!(transcript[1].speaker, "assistant");
    assert_eq!(transcript[1].content, "on it: editing src/auth.rs");

    // Later appends continue the per-session ordering.
    transcripts
        .append(
            "sess-impl",
            &entry("assistant", "done, requesting verification"),
        )
        .await
        .unwrap();
    let transcript = transcripts.read("sess-impl").await.unwrap();
    assert_eq!(transcript.len(), 3);
    assert_eq!(transcript[2].content, "done, requesting verification");
    assert_eq!(transcripts.read("sess-verifier").await.unwrap().len(), 1);
    assert!(transcripts.read("sess-absent").await.unwrap().is_empty());

    let snapshot = vec![entry("user", "prompt"), entry("assistant", "reply")];
    assert!(
        transcripts
            .replace("sess-impl", &transcript, &snapshot)
            .await
            .unwrap()
    );
    assert!(
        !transcripts
            .replace("sess-impl", &transcript, &[])
            .await
            .unwrap()
    );
    assert_eq!(transcripts.read("sess-impl").await.unwrap(), snapshot);
    assert_eq!(transcripts.read("sess-verifier").await.unwrap().len(), 1);
    transcripts
        .append("sess-impl", &entry("assistant", "later"))
        .await
        .unwrap();
    let before_failure = transcripts.read("sess-impl").await.unwrap();
    assert_eq!(before_failure.len(), 3);
    sqlx::query(
        "ALTER TABLE transcripts ADD CONSTRAINT reject_snapshot CHECK (payload->>'content' <> 'rejected')",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        transcripts
            .replace(
                "sess-impl",
                &before_failure,
                &[entry("user", "new"), entry("assistant", "rejected")],
            )
            .await
            .is_err()
    );
    assert_eq!(transcripts.read("sess-impl").await.unwrap(), before_failure);
    assert!(
        transcripts
            .replace("sess-impl", &before_failure, &[])
            .await
            .unwrap()
    );
    assert!(transcripts.read("sess-impl").await.unwrap().is_empty());
    assert!(transcripts.replace("sess-absent", &[], &[]).await.is_err());

    db.dispose(pool).await;
}

#[tokio::test]
async fn transcripts_require_a_known_session() {
    let Some((db, pool, _ticket)) = scratch("transcripts_fk").await else {
        return;
    };
    let transcripts = PgTranscriptStore::new(pool.clone());

    let result = transcripts
        .append("sess-ghost", &entry("user", "hello"))
        .await;
    assert!(
        matches!(result, Err(StorageError::Backend(_))),
        "the session foreign key ties transcripts to recorded sessions"
    );

    db.dispose(pool).await;
}

#[tokio::test]
async fn concurrent_transcript_appends_receive_distinct_ordinals() {
    let Some((db, pool, ticket)) = scratch("concurrent_transcripts").await else {
        return;
    };
    let sessions = PgSessionStore::new(pool.clone());
    let transcripts = PgTranscriptStore::new(pool.clone());
    sessions
        .record_opened(&handle(
            ticket.id,
            ActorRole::Implementer,
            "sess-concurrent",
            Utc::now(),
        ))
        .await
        .unwrap();

    let mut tasks = Vec::new();
    for index in 0..24 {
        let transcripts = transcripts.clone();
        tasks.push(tokio::spawn(async move {
            transcripts
                .append(
                    "sess-concurrent",
                    &entry("assistant", &format!("entry {index}")),
                )
                .await
        }));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    let saved = transcripts.read("sess-concurrent").await.unwrap();
    assert_eq!(saved.len(), 24);

    db.dispose(pool).await;
}
