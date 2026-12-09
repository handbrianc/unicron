//! The [`EscalationStore`] port over Postgres (design D8 `escalations`).
//!
//! The ticket's *current* escalation is part of the ticket (`blocked` and
//! the extracted `blocked_case`/`blocked_reason` columns); this store is the
//! append-only history of every escalation raised per ticket, including
//! resumed ones (design D9: all eight human-in-the-loop cases).

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::escalation::Escalation;
use crate::pg::{case_from_str, case_name, storage_error};
use crate::ports::{EscalationRecord, EscalationStore, StorageError};
use crate::ticket::TicketId;
use crate::time;

#[derive(Debug, Clone)]
pub struct PgEscalationStore {
    pool: PgPool,
}

impl PgEscalationStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl EscalationStore for PgEscalationStore {
    async fn record(
        &self,
        ticket_id: TicketId,
        escalation: &Escalation,
    ) -> Result<(), StorageError> {
        let links = serde_json::to_value(&escalation.evidence)
            .map_err(|error| StorageError::Serde(format!("escalation links: {error}")))?;
        sqlx::query!(
            "INSERT INTO escalations (ticket_id, escalation_case, reason, links, ts)
             VALUES ($1, $2, $3, $4, $5)",
            ticket_id,
            case_name(escalation.case),
            escalation.reason,
            links,
            time::now(),
        )
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        Ok(())
    }

    async fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> Result<Vec<EscalationRecord>, StorageError> {
        let rows = sqlx::query_as!(
            EscalationRow,
            "SELECT ticket_id, escalation_case, reason, links, ts
             FROM escalations WHERE ticket_id = $1 ORDER BY ts, id",
            ticket_id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        rows.into_iter()
            .map(|row| {
                Ok(EscalationRecord {
                    ticket_id: row.ticket_id,
                    case: case_from_str(&row.escalation_case)?,
                    reason: row.reason,
                    evidence: serde_json::from_value(row.links)
                        .map_err(|error| StorageError::Serde(format!("links: {error}")))?,
                    at: row.ts,
                })
            })
            .collect()
    }
}

struct EscalationRow {
    ticket_id: Uuid,
    escalation_case: String,
    reason: String,
    links: Value,
    ts: DateTime<Utc>,
}
