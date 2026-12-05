//! The [`SessionStore`] port over Postgres (design D8 `sessions`).
//!
//! Session rows are the ticket↔session links: the drill-down's session list
//! and the anchors for persisted transcripts (the `transcripts` foreign key
//! points here).

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::pg::{role_from_str, role_name, storage_error};
use crate::ports::{SessionHandle, SessionStore, StorageError};
use crate::ticket::TicketId;

#[derive(Debug, Clone)]
pub struct PgSessionStore {
    pool: PgPool,
}

impl PgSessionStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl SessionStore for PgSessionStore {
    async fn record_opened(&self, handle: &SessionHandle) -> Result<(), StorageError> {
        sqlx::query!(
            "INSERT INTO sessions (id, ticket_id, role, model, state, opened_at)
             VALUES ($1, $2, $3, $4, 'open', $5)",
            handle.session_id,
            handle.ticket_id,
            role_name(handle.role),
            handle.model,
            handle.opened_at,
        )
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        Ok(())
    }

    async fn record_closed(&self, session_id: &str) -> Result<(), StorageError> {
        let result = sqlx::query!(
            "UPDATE sessions SET state = 'closed', closed_at = $2 WHERE id = $1",
            session_id,
            Utc::now(),
        )
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        if result.rows_affected() == 0 {
            return Err(StorageError::Backend(format!(
                "session {session_id} not found"
            )));
        }
        Ok(())
    }

    async fn list_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> Result<Vec<SessionHandle>, StorageError> {
        let rows = sqlx::query_as!(
            SessionRow,
            "SELECT id, ticket_id, role, model, opened_at
             FROM sessions WHERE ticket_id = $1 ORDER BY opened_at, id",
            ticket_id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        rows.into_iter()
            .map(|row| {
                Ok(SessionHandle {
                    session_id: row.id,
                    ticket_id: row.ticket_id,
                    role: role_from_str(&row.role)?,
                    model: row.model,
                    opened_at: row.opened_at,
                })
            })
            .collect()
    }
}

struct SessionRow {
    id: String,
    ticket_id: Uuid,
    role: String,
    model: Option<String>,
    opened_at: DateTime<Utc>,
}
