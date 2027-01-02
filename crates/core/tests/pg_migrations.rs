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
        "last_step_at",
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

    let factory_state_columns = columns(&pool, "factory_state").await;
    for column in [
        "id",
        "active_project",
        "auto_approve_proposals",
        "terminal_opt_out",
        "updated_at",
    ] {
        assert!(
            factory_state_columns.contains(&column.to_string()),
            "factory_state.{column} missing"
        );
    }

    // The status column is constrained to the nineteen role-backed domain
    // statuses.
    let role_lane_id = uuid::Uuid::now_v7();
    let accepted = sqlx::query(
        "INSERT INTO tickets (id, title, status, created_at, updated_at,
             consecutive_failures, failure_history, gate_results)
         VALUES ($1, 'role lane', 'ux_researcher', now(), now(), 0, '[]'::jsonb, '[]'::jsonb)",
    )
    .bind(role_lane_id)
    .execute(&pool)
    .await;
    assert!(
        accepted.is_ok(),
        "the status CHECK constraint must accept role-backed statuses: {accepted:?}"
    );

    // Migration 0009 widens the role constraints on ticket_events and sessions
    // to every domain actor role and accepts the skipped action outcome.
    for (index, role) in unicron_core::ActorRole::ALL.into_iter().enumerate() {
        let slug = role.as_str();
        sqlx::query(
            "INSERT INTO sessions (id, ticket_id, role, model, state, opened_at)
             VALUES ($1, $2, $3, NULL, 'open', now())",
        )
        .bind(format!("role-session-{index}"))
        .bind(role_lane_id)
        .bind(slug)
        .execute(&pool)
        .await
        .unwrap_or_else(|error| {
            panic!("sessions.role must accept `{slug}` after migration 0009: {error}")
        });

        let sequence = i64::try_from(index + 1).unwrap();
        let outcome = (index == 0).then_some("skipped");
        sqlx::query(
            "INSERT INTO ticket_events
                 (ticket_id, sequence, ts, role, actor_name, event, action, outcome, payload)
             VALUES ($1, $2, now(), $3, $4, 'agent_action', 'role work', $5, '{}'::jsonb)",
        )
        .bind(role_lane_id)
        .bind(sequence)
        .bind(slug)
        .bind(format!("actor-{index}"))
        .bind(outcome)
        .execute(&pool)
        .await
        .unwrap_or_else(|error| {
            panic!("ticket_events role/outcome must accept `{slug}`/skipped: {error}")
        });
    }

    let bogus_role = sqlx::query(
        "INSERT INTO sessions (id, ticket_id, role, model, state, opened_at)
         VALUES ('bogus-role', $1, 'manager', NULL, 'open', now())",
    )
    .bind(role_lane_id)
    .execute(&pool)
    .await;
    assert!(
        bogus_role.is_err(),
        "the sessions role CHECK must refuse roles outside the domain enum"
    );
    let bogus_outcome = sqlx::query(
        "INSERT INTO ticket_events
             (ticket_id, sequence, ts, role, actor_name, event, action, outcome, payload)
         VALUES ($1, 100, now(), 'system', 'outside', 'agent_action', NULL, 'vanished', '{}'::jsonb)",
    )
    .bind(role_lane_id)
    .execute(&pool)
    .await;
    assert!(
        bogus_outcome.is_err(),
        "the ticket_events outcome CHECK must refuse outcomes outside the domain enum"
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
