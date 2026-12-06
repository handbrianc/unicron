//! The [`TicketRepository`] port over Postgres (design D8).
//!
//! `save` upserts the ticket row and appends its new audit events in one
//! transaction (only events with sequence numbers greater than what is
//! already stored — the port contract). `get`/`list` reassemble the
//! aggregate from the row plus its events in sequence order. Structural
//! domain objects (gate inputs, block info) ride in JSONB columns; extracted
//! text columns (`openspec_change`, `blocked_case`, `blocked_reason`) exist
//! for querying and are derived at save time.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::event::{DomainEvent, EventKind};
use crate::gate::GateResult;
use crate::pg::{case_name, outcome_name, role_name, status_from_str, status_name, storage_error};
use crate::ports::{StorageError, TicketRepository};
use crate::ticket::{
    AtomicityVerdict, BlockInfo, FailureRecord, HumanApproval, OpenSpecLink, TestResults, Ticket,
    TicketId,
};

/// The ticket aggregate repository over `tickets` + `ticket_events`.
#[derive(Debug, Clone)]
pub struct PgTicketRepository {
    pool: PgPool,
}

impl PgTicketRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl TicketRepository for PgTicketRepository {
    async fn save(&self, ticket: &Ticket) -> Result<(), StorageError> {
        let openspec = ticket
            .openspec
            .as_ref()
            .map(|link| to_json(link, "openspec"))
            .transpose()?;
        let openspec_change = ticket.openspec.as_ref().map(|link| link.change_id.clone());
        let approval = optional_json(ticket.approval.as_ref(), "approval")?;
        let atomicity = optional_json(ticket.atomicity.as_ref(), "atomicity")?;
        let test_results = optional_json(ticket.test_results.as_ref(), "test_results")?;
        let (blocked, blocked_case, blocked_reason) = match &ticket.blocked {
            Some(info) => (
                Some(to_json(info, "blocked")?),
                Some(case_name(info.case).to_string()),
                Some(info.reason.clone()),
            ),
            None => (None, None, None),
        };
        let failure_history = to_json(&ticket.failure_history, "failure_history")?;
        let gate_results = to_json(&ticket.gate_results, "gate_results")?;

        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        sqlx::query!(
            r#"
            INSERT INTO tickets (
                id, title, status, created_at, updated_at,
                openspec, openspec_change, approval, atomicity,
                current_state_doc, dashboard_facing, test_results,
                blocked, blocked_case, blocked_reason, consecutive_failures,
                failure_history, gate_results
            ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)
            ON CONFLICT (id) DO UPDATE SET
                title = EXCLUDED.title,
                status = EXCLUDED.status,
                updated_at = EXCLUDED.updated_at,
                openspec = EXCLUDED.openspec,
                openspec_change = EXCLUDED.openspec_change,
                approval = EXCLUDED.approval,
                atomicity = EXCLUDED.atomicity,
                current_state_doc = EXCLUDED.current_state_doc,
                dashboard_facing = EXCLUDED.dashboard_facing,
                test_results = EXCLUDED.test_results,
                blocked = EXCLUDED.blocked,
                blocked_case = EXCLUDED.blocked_case,
                blocked_reason = EXCLUDED.blocked_reason,
                consecutive_failures = EXCLUDED.consecutive_failures,
                failure_history = EXCLUDED.failure_history,
                gate_results = EXCLUDED.gate_results
            "#,
            ticket.id,
            ticket.title,
            status_name(ticket.status),
            ticket.created_at,
            ticket.updated_at,
            openspec,
            openspec_change,
            approval,
            atomicity,
            ticket.current_state_doc,
            ticket.dashboard_facing,
            test_results,
            blocked,
            blocked_case,
            blocked_reason,
            i32::try_from(ticket.consecutive_failures).unwrap_or(i32::MAX),
            failure_history,
            gate_results,
        )
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;

        // Append only the events the database does not have yet (the port
        // contract; sequences are per-ticket, gap-free, 1-based).
        let stored_max = sqlx::query!(
            "SELECT COALESCE(MAX(sequence), 0) AS max_sequence
             FROM ticket_events WHERE ticket_id = $1",
            ticket.id,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?
        .max_sequence;
        let stored_max = u64::try_from(stored_max.unwrap_or(0)).unwrap_or(0);

        for event in ticket
            .events
            .iter()
            .filter(|event| event.sequence > stored_max)
        {
            let payload = to_json(event, "event payload")?;
            let (action, outcome) = match &event.kind {
                EventKind::AgentAction { action, outcome } => (
                    Some(action.clone()),
                    Some(outcome_name(*outcome).to_string()),
                ),
                _ => (None, None),
            };
            sqlx::query!(
                "INSERT INTO ticket_events
                    (ticket_id, sequence, ts, role, actor_name, event, action, outcome, payload)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                event.ticket_id,
                i64::try_from(event.sequence).unwrap_or(i64::MAX),
                event.at,
                role_name(event.actor.role),
                event.actor.name,
                event.kind.name(),
                action,
                outcome,
                payload,
            )
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
        }

        tx.commit().await.map_err(storage_error)?;
        Ok(())
    }

    async fn get(&self, id: TicketId) -> Result<Option<Ticket>, StorageError> {
        let Some(row) = sqlx::query_as!(
            TicketRow,
            r#"
            SELECT id, title, status, created_at, updated_at,
                   openspec, openspec_change, approval, atomicity,
                   current_state_doc, dashboard_facing, test_results,
                   blocked, blocked_case, blocked_reason, consecutive_failures,
                   failure_history, gate_results
            FROM tickets WHERE id = $1
            "#,
            id,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error)?
        else {
            return Ok(None);
        };

        let events = self.load_events(id).await?;
        Ok(Some(row.into_ticket(events)?))
    }

    async fn list(&self) -> Result<Vec<Ticket>, StorageError> {
        let rows = sqlx::query_as!(
            TicketRow,
            r#"
            SELECT id, title, status, created_at, updated_at,
                   openspec, openspec_change, approval, atomicity,
                   current_state_doc, dashboard_facing, test_results,
                   blocked, blocked_case, blocked_reason, consecutive_failures,
                   failure_history, gate_results
            FROM tickets ORDER BY id
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        // One events query for the whole board instead of per-ticket loads.
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let event_rows = sqlx::query_as!(
            EventRow,
            "SELECT ticket_id, payload FROM ticket_events
             WHERE ticket_id = ANY($1) ORDER BY ticket_id, sequence",
            &ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        let mut events_by_ticket: HashMap<Uuid, Vec<DomainEvent>> = HashMap::new();
        for row in event_rows {
            let event: DomainEvent = from_json(row.payload, "event payload")?;
            events_by_ticket
                .entry(row.ticket_id)
                .or_default()
                .push(event);
        }

        rows.into_iter()
            .map(|row| {
                let events = events_by_ticket.remove(&row.id).unwrap_or_default();
                row.into_ticket(events)
            })
            .collect()
    }
}

impl PgTicketRepository {
    async fn load_events(&self, ticket_id: TicketId) -> Result<Vec<DomainEvent>, StorageError> {
        let rows = sqlx::query_as!(
            EventRow,
            "SELECT ticket_id, payload FROM ticket_events
             WHERE ticket_id = $1 ORDER BY sequence",
            ticket_id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        rows.into_iter()
            .map(|row| from_json(row.payload, "event payload"))
            .collect()
    }
}

struct TicketRow {
    id: Uuid,
    title: String,
    status: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    openspec: Option<Value>,
    openspec_change: Option<String>,
    approval: Option<Value>,
    atomicity: Option<Value>,
    current_state_doc: Option<String>,
    dashboard_facing: bool,
    test_results: Option<Value>,
    blocked: Option<Value>,
    blocked_case: Option<String>,
    blocked_reason: Option<String>,
    consecutive_failures: i32,
    failure_history: Value,
    gate_results: Value,
}

struct EventRow {
    ticket_id: Uuid,
    payload: Value,
}

impl TicketRow {
    fn into_ticket(self, events: Vec<DomainEvent>) -> Result<Ticket, StorageError> {
        let status = status_from_str(&self.status)?;
        let openspec: Option<OpenSpecLink> = from_optional_json(self.openspec, "openspec")?;
        extracted_matches(
            openspec.as_ref().map(|link| link.change_id.as_str()),
            self.openspec_change.as_deref(),
        )?;
        let approval: Option<HumanApproval> = from_optional_json(self.approval, "approval")?;
        let atomicity: Option<AtomicityVerdict> = from_optional_json(self.atomicity, "atomicity")?;
        let test_results: Option<TestResults> =
            from_optional_json(self.test_results, "test_results")?;
        let blocked: Option<BlockInfo> = from_optional_json(self.blocked, "blocked")?;
        let blocked_case_reason = blocked
            .as_ref()
            .map(|info| (case_name(info.case), info.reason.as_str()));
        extracted_matches(
            blocked_case_reason.as_ref().map(|(case, _)| *case),
            self.blocked_case.as_deref(),
        )?;
        extracted_matches(
            blocked_case_reason.as_ref().map(|(_, reason)| *reason),
            self.blocked_reason.as_deref(),
        )?;
        let failure_history: Vec<FailureRecord> =
            from_json(self.failure_history, "failure_history")?;
        let gate_results: Vec<GateResult> = from_json(self.gate_results, "gate_results")?;

        Ok(Ticket::reassemble(
            self.id,
            self.title,
            status,
            self.created_at,
            self.updated_at,
            openspec,
            approval,
            atomicity,
            self.current_state_doc,
            self.dashboard_facing,
            test_results,
            blocked,
            u32::try_from(self.consecutive_failures).unwrap_or(0),
            failure_history,
            gate_results,
            events,
        ))
    }
}

/// The extracted columns are derived from their JSONB object at save time; a
/// disagreement means the row was written by something else and must not
/// surface as domain data.
fn extracted_matches(json: Option<&str>, column: Option<&str>) -> Result<(), StorageError> {
    if json == column {
        Ok(())
    } else {
        Err(StorageError::Serde(
            "extracted column disagrees with its JSONB object".to_string(),
        ))
    }
}

fn to_json<T: Serialize + ?Sized>(value: &T, field: &'static str) -> Result<Value, StorageError> {
    serde_json::to_value(value).map_err(|error| StorageError::Serde(format!("{field}: {error}")))
}

fn optional_json<T: Serialize>(
    value: Option<&T>,
    field: &'static str,
) -> Result<Option<Value>, StorageError> {
    value.map(|value| to_json(value, field)).transpose()
}

fn from_json<T: DeserializeOwned>(value: Value, field: &'static str) -> Result<T, StorageError> {
    serde_json::from_value(value).map_err(|error| StorageError::Serde(format!("{field}: {error}")))
}

fn from_optional_json<T: DeserializeOwned>(
    value: Option<Value>,
    field: &'static str,
) -> Result<Option<T>, StorageError> {
    value.map(|value| from_json(value, field)).transpose()
}
