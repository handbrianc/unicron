//! Task 4.1: the embedded migrations run against the Compose Postgres and
//! create the design-D8 schema. Scratch databases only — the `unicron`
//! database itself is never written.

#![cfg(feature = "postgres")]

mod pg_common;

use pg_common::{ScratchDb, columns, table_exists};
use unicron_core::pg;

#[tokio::test]
async fn migrations_create_the_baseline_schema() {
    let Some((db, pool)) = ScratchDb::create("migrations").await else {
        return;
    };

    pg::run_migrations(&pool)
        .await
        .expect("embedded migrations run against the Compose Postgres");

    // Every design-D8 table exists.
    for table in [
        "tickets",
        "ticket_events",
        "sessions",
        "escalations",
        "transcripts",
        "factory_state",
    ] {
        assert!(table_exists(&pool, table).await, "table {table} missing");
    }

    // Column spot checks against the domain contract (crate::ticket::Ticket
    // and friends): gate state, blocked case/reason, failure counters, the
    // audit columns, and the project stamp.
    let ticket_columns = columns(&pool, "tickets").await;
    for column in [
        "id",
        "title",
        "status",
        "created_at",
        "updated_at",
        "version",
        "openspec",
        "openspec_change",
        "approval",
        "atomicity",
        "current_state_doc",
        "project",
        "dashboard_facing",
        "test_results",
        "intent_proof",
        "blocked",
        "blocked_case",
        "blocked_reason",
        "consecutive_failures",
        "failure_history",
        "gate_results",
    ] {
        assert!(
            ticket_columns.contains(&column.to_string()),
            "tickets.{column} missing"
        );
    }

    let event_columns = columns(&pool, "ticket_events").await;
    for column in [
        "ticket_id",
        "sequence",
        "ts",
        "role",
        "actor_name",
        "event",
        "action",
        "outcome",
        "payload",
    ] {
        assert!(
            event_columns.contains(&column.to_string()),
            "ticket_events.{column} missing"
        );
    }

    let session_columns = columns(&pool, "sessions").await;
    for column in [
        "id",
        "ticket_id",
        "role",
        "model",
        "state",
        "opened_at",
        "closed_at",
        "closing",
        "closing_phase",
    ] {
        assert!(
            session_columns.contains(&column.to_string()),
            "sessions.{column} missing"
        );
    }

    let escalation_columns = columns(&pool, "escalations").await;
    for column in ["ticket_id", "escalation_case", "reason", "links", "ts"] {
        assert!(
            escalation_columns.contains(&column.to_string()),
            "escalations.{column} missing"
        );
    }

    let transcript_columns = columns(&pool, "transcripts").await;
    for column in ["session_id", "ordinal", "payload", "ts"] {
        assert!(
            transcript_columns.contains(&column.to_string()),
            "transcripts.{column} missing"
        );
    }

    // The status column is constrained to the nineteen role-backed domain
    // statuses.
    let accepted = sqlx::query(
        "INSERT INTO tickets (id, title, status, created_at, updated_at,
             consecutive_failures, failure_history, gate_results)
         VALUES ($1, 'role lane', 'ux_researcher', now(), now(), 0, '[]'::jsonb, '[]'::jsonb)",
    )
    .bind(uuid::Uuid::now_v7())
    .execute(&pool)
    .await;
    assert!(
        accepted.is_ok(),
        "the status CHECK constraint must accept role-backed statuses: {accepted:?}"
    );

    let bogus = sqlx::query(
        "INSERT INTO tickets (id, title, status, created_at, updated_at,
             consecutive_failures, failure_history, gate_results)
         VALUES ($1, 'flying', 'flying', now(), now(), 0, '[]'::jsonb, '[]'::jsonb)",
    )
    .bind(uuid::Uuid::now_v7())
    .execute(&pool)
    .await;
    assert!(
        bogus.is_err(),
        "the status CHECK constraint must refuse statuses outside the domain enum"
    );

    // Running the migrations again is a no-op (they are recorded).
    pg::run_migrations(&pool)
        .await
        .expect("migrations are idempotent");

    db.dispose(pool).await;
}
