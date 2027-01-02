//! The [`SessionStore`] port over Postgres (design D8 `sessions`).
//!
//! Session rows are the ticket↔session links: the drill-down's session list
//! and the anchors for persisted transcripts (the `transcripts` foreign key
//! points here).

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use sqlx::Row;
use uuid::Uuid;

use crate::pg::{
    SESSION_STATE_CLOSED, SESSION_STATE_OPEN, role_from_str, role_name, storage_error,
};
use crate::ports::{SessionHandle, SessionStore, StorageError, StoredSession};
use crate::ticket::TicketId;
use crate::time::now;

#[derive(Debug, Clone)]
pub struct PgSessionStore {
    pool: PgPool,
}

impl PgSessionStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Open session bindings, used to restore the live registry after a
    /// server restart.
    pub async fn list_open_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> Result<Vec<SessionHandle>, StorageError> {
        let rows = sqlx::query(
            "SELECT id, ticket_id, role, model, opened_at
             FROM sessions WHERE ticket_id = $1 AND state = $2
             ORDER BY opened_at, id",
        )
        .bind(ticket_id)
        .bind(SESSION_STATE_OPEN)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        rows.into_iter()
            .map(|row| {
                let role: String = row.try_get("role").map_err(storage_error)?;
                Ok(SessionHandle {
                    session_id: row.try_get("id").map_err(storage_error)?,
                    ticket_id: row.try_get("ticket_id").map_err(storage_error)?,
                    role: role_from_str(&role)?,
                    model: row.try_get("model").map_err(storage_error)?,
                    opened_at: row.try_get("opened_at").map_err(storage_error)?,
                })
            })
            .collect()
    }
}

impl SessionStore for PgSessionStore {
    async fn record_opened(&self, handle: &SessionHandle) -> Result<(), StorageError> {
        let result = sqlx::query(
            "INSERT INTO sessions (id, ticket_id, role, model, state, opened_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&handle.session_id)
        .bind(handle.ticket_id)
        .bind(role_name(handle.role))
        .bind(&handle.model)
        .bind(SESSION_STATE_OPEN)
        .bind(handle.opened_at)
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        if result.rows_affected() == 0 {
            // The insert was skipped because the session row exists.
            // Idempotent only for an identical binding — same ticket AND
            // same role (design D7, one contract with the in-memory
            // store); anything else is a double bind and refused.
            let existing = sqlx::query("SELECT ticket_id, role FROM sessions WHERE id = $1")
                .bind(&handle.session_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(storage_error)?;
            let Some(existing) = existing else {
                return Err(StorageError::Backend(format!(
                    "session {} is recorded but its binding could not be re-read",
                    handle.session_id
                )));
            };
            let ticket_id: Uuid = existing.try_get("ticket_id").map_err(storage_error)?;
            if ticket_id != handle.ticket_id {
                return Err(StorageError::Backend(format!(
                    "session {} is already bound to ticket {ticket_id}, not ticket {}",
                    handle.session_id, handle.ticket_id
                )));
            }
            let role: String = existing.try_get("role").map_err(storage_error)?;
            let role = role_from_str(&role)?;
            if role != handle.role {
                return Err(StorageError::Backend(format!(
                    "session {} is already bound to the {role} role, not the {} role",
                    handle.session_id, handle.role
                )));
            }
        }
        Ok(())
    }

    async fn record_closed(&self, session_id: &str) -> Result<(), StorageError> {
        let result = sqlx::query(
            "UPDATE sessions SET state = $1, closing = FALSE, closing_phase = NULL,
             closed_at = COALESCE(closed_at, $2) WHERE id = $3",
        )
        .bind(SESSION_STATE_CLOSED)
        .bind(now())
        .bind(session_id)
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

    async fn mark_closing(&self, session_id: &str) -> Result<(), StorageError> {
        let result = sqlx::query(
            "UPDATE sessions SET closing = TRUE, closing_phase = 'snapshot_saved'
             WHERE id = $1 AND state = $2",
        )
        .bind(session_id)
        .bind(SESSION_STATE_OPEN)
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        if result.rows_affected() == 0 {
            return Err(StorageError::Backend(format!(
                "session {session_id} not found or already closed"
            )));
        }
        Ok(())
    }

    async fn mark_remote_closed(&self, session_id: &str) -> Result<(), StorageError> {
        let result = sqlx::query(
            "UPDATE sessions SET closing = TRUE, closing_phase = 'remote_closed'
             WHERE id = $1 AND state = $2",
        )
        .bind(session_id)
        .bind(SESSION_STATE_OPEN)
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        if result.rows_affected() == 0 {
            return Err(StorageError::Backend(format!(
                "session {session_id} not found or already closed"
            )));
        }
        Ok(())
    }

    async fn mark_step_started(
        &self,
        session_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), StorageError> {
        let result = sqlx::query(
            "UPDATE sessions SET last_step_at = $1
             WHERE id = $2 AND state = $3 AND closing = FALSE",
        )
        .bind(at)
        .bind(session_id)
        .bind(SESSION_STATE_OPEN)
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        if result.rows_affected() == 0 {
            return Err(StorageError::Backend(format!(
                "session {session_id} not found, closing, or already closed"
            )));
        }
        Ok(())
    }

    async fn latest_open_for_ticket_role(
        &self,
        ticket_id: TicketId,
        role: crate::event::ActorRole,
    ) -> Result<Option<StoredSession>, StorageError> {
        let row = sqlx::query(
            "SELECT id, ticket_id, role, model, opened_at, state, closed_at, closing,
                    closing_phase, last_step_at
             FROM sessions
             WHERE ticket_id = $1 AND role = $2 AND state = $3 AND closing = FALSE
             ORDER BY opened_at DESC, id DESC
             LIMIT 1",
        )
        .bind(ticket_id)
        .bind(role_name(role))
        .bind(SESSION_STATE_OPEN)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage_error)?;
        row.map(|row| stored_session_from_row(&row)).transpose()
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

    async fn list_session_records_for_ticket(
        &self,
        ticket_id: TicketId,
    ) -> Result<Vec<StoredSession>, StorageError> {
        let rows = sqlx::query(
            "SELECT id, ticket_id, role, model, opened_at, state, closed_at, closing,
                    closing_phase, last_step_at
             FROM sessions WHERE ticket_id = $1 ORDER BY opened_at, id",
        )
        .bind(ticket_id)
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        rows.iter().map(stored_session_from_row).collect()
    }
}

fn stored_session_from_row(row: &sqlx::postgres::PgRow) -> Result<StoredSession, StorageError> {
    let role: String = row.try_get("role").map_err(storage_error)?;
    let state: String = row.try_get("state").map_err(storage_error)?;
    let closed = match state.as_str() {
        SESSION_STATE_OPEN => false,
        SESSION_STATE_CLOSED => true,
        other => {
            return Err(StorageError::Serde(format!(
                "unknown session state: {other}"
            )));
        }
    };
    let closed_at: Option<DateTime<Utc>> = row.try_get("closed_at").map_err(storage_error)?;
    let closing: bool = row.try_get("closing").map_err(storage_error)?;
    let last_step_at: Option<DateTime<Utc>> = row.try_get("last_step_at").map_err(storage_error)?;
    Ok(StoredSession {
        handle: SessionHandle {
            session_id: row.try_get("id").map_err(storage_error)?,
            ticket_id: row.try_get("ticket_id").map_err(storage_error)?,
            role: role_from_str(&role)?,
            model: row.try_get("model").map_err(storage_error)?,
            opened_at: row.try_get("opened_at").map_err(storage_error)?,
        },
        closed,
        closed_at,
        closing,
        closing_phase: row.try_get("closing_phase").map_err(storage_error)?,
        last_step_at,
    })
}

struct SessionRow {
    id: String,
    ticket_id: Uuid,
    role: String,
    model: Option<String>,
    opened_at: DateTime<Utc>,
}
