//! The [`TranscriptStore`] port over Postgres (design D8 `transcripts`).
//!
//! Transcript entries are mirrored from the OpenCode event stream and
//! ordered by a per-session ordinal, so the persisted transcript survives
//! the session and is queryable later (tasks 4.1/5.2). The session-id
//! foreign key enforces that only recorded sessions get transcripts.

use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::PgPool;

use crate::pg::storage_error;
use crate::ports::{StorageError, TranscriptEntry, TranscriptStore};

#[derive(Debug, Clone)]
pub struct PgTranscriptStore {
    pool: PgPool,
}

impl PgTranscriptStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl TranscriptStore for PgTranscriptStore {
    async fn append(&self, session_id: &str, entry: &TranscriptEntry) -> Result<(), StorageError> {
        let payload = serde_json::to_value(entry)
            .map_err(|error| StorageError::Serde(format!("transcript entry: {error}")))?;

        // Lock the parent so every appender for this session allocates its
        // ordinal after the previous transaction has committed.
        let mut tx = self.pool.begin().await.map_err(storage_error)?;
        let session_exists = sqlx::query("SELECT id FROM sessions WHERE id = $1 FOR UPDATE")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?;
        if session_exists.is_none() {
            return Err(StorageError::Backend(format!(
                "session {session_id} not found"
            )));
        }
        let next_ordinal = sqlx::query!(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 AS next_ordinal
             FROM transcripts WHERE session_id = $1",
            session_id,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(storage_error)?
        .next_ordinal;
        let next_ordinal = next_ordinal.unwrap_or(1);
        sqlx::query!(
            "INSERT INTO transcripts (session_id, ordinal, payload, ts)
             VALUES ($1, $2, $3, $4)",
            session_id,
            next_ordinal,
            payload,
            entry.at,
        )
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
        tx.commit().await.map_err(storage_error)?;
        Ok(())
    }

    async fn replace(
        &self,
        session_id: &str,
        expected: &[TranscriptEntry],
        entries: &[TranscriptEntry],
    ) -> Result<bool, StorageError> {
        let mut tx = self.pool.begin().await.map_err(storage_error)?;
        let session_exists = sqlx::query("SELECT id FROM sessions WHERE id = $1 FOR UPDATE")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage_error)?;
        if session_exists.is_none() {
            return Err(StorageError::Backend(format!(
                "session {session_id} not found"
            )));
        }
        let rows = sqlx::query_as!(
            EntryRow,
            "SELECT payload FROM transcripts
             WHERE session_id = $1 ORDER BY ordinal",
            session_id,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(storage_error)?;
        let current: Vec<TranscriptEntry> = rows
            .into_iter()
            .map(|row| from_json(row.payload, "transcript entry"))
            .collect::<Result<_, _>>()?;
        if current != expected {
            return Ok(false);
        }
        sqlx::query("DELETE FROM transcripts WHERE session_id = $1")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
        for (index, entry) in entries.iter().enumerate() {
            let ordinal = i64::try_from(index)
                .ok()
                .and_then(|index| index.checked_add(1))
                .ok_or_else(|| StorageError::Backend("too many transcript entries".to_string()))?;
            let payload = serde_json::to_value(entry)
                .map_err(|error| StorageError::Serde(format!("transcript entry: {error}")))?;
            sqlx::query(
                "INSERT INTO transcripts (session_id, ordinal, payload, ts) VALUES ($1, $2, $3, $4)",
            )
            .bind(session_id)
            .bind(ordinal)
            .bind(payload)
            .bind(entry.at)
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
        }
        tx.commit().await.map_err(storage_error)?;
        Ok(true)
    }

    async fn read(&self, session_id: &str) -> Result<Vec<TranscriptEntry>, StorageError> {
        let rows = sqlx::query_as!(
            EntryRow,
            "SELECT payload FROM transcripts
             WHERE session_id = $1 ORDER BY ordinal",
            session_id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;

        rows.into_iter()
            .map(|row| from_json(row.payload, "transcript entry"))
            .collect()
    }
}

struct EntryRow {
    payload: Value,
}

fn from_json<T: DeserializeOwned>(value: Value, field: &'static str) -> Result<T, StorageError> {
    serde_json::from_value(value).map_err(|error| StorageError::Serde(format!("{field}: {error}")))
}
