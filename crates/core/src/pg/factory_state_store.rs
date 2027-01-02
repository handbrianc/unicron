//! The [`FactoryStateStore`] port over Postgres (design D6): the active
//! project binding lives in the one-row `factory_state` table (migration
//! 0004), so a restart rebinds to the project the operator left active.

use sqlx::{PgPool, Row};

use crate::pg::storage_error;
use crate::ports::{FactoryStateStore, StorageError};

/// The active project binding over `factory_state` (design D6). The table
/// carries exactly one row (`id = 1`, created unbound by the migration);
/// reads and writes both address it by that id, `set_active` upserting so
/// the store also works against a database missing the seed row.
#[derive(Debug, Clone)]
pub struct PgFactoryStateStore {
    pool: PgPool,
}

impl PgFactoryStateStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl FactoryStateStore for PgFactoryStateStore {
    async fn get_active(&self) -> Result<Option<String>, StorageError> {
        let row = sqlx::query!("SELECT active_project FROM factory_state WHERE id = 1")
            .fetch_optional(&self.pool)
            .await
            .map_err(storage_error)?;
        Ok(row.and_then(|row| row.active_project))
    }

    async fn set_active(&self, path: Option<&str>) -> Result<(), StorageError> {
        sqlx::query!(
            r#"
            INSERT INTO factory_state (id, active_project, updated_at)
            VALUES (1, $1, now())
            ON CONFLICT (id) DO UPDATE SET
                active_project = EXCLUDED.active_project,
                updated_at = now()
            "#,
            path,
        )
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        Ok(())
    }

    async fn get_auto_approve_proposals(&self) -> Result<bool, StorageError> {
        // Runtime query (not the offline `query!` cache) so this setting works
        // against any migrated database without regenerating `.sqlx` metadata.
        let row = sqlx::query("SELECT auto_approve_proposals FROM factory_state WHERE id = 1")
            .fetch_optional(&self.pool)
            .await
            .map_err(storage_error)?;
        match row {
            Some(row) => row
                .try_get::<bool, _>("auto_approve_proposals")
                .map_err(storage_error),
            None => Ok(false),
        }
    }

    async fn set_auto_approve_proposals(&self, enabled: bool) -> Result<(), StorageError> {
        // Upsert only the setting column and timestamp: an existing row keeps
        // its active_project binding.
        sqlx::query(
            r#"
            INSERT INTO factory_state (id, auto_approve_proposals, updated_at)
            VALUES (1, $1, now())
            ON CONFLICT (id) DO UPDATE SET
                auto_approve_proposals = EXCLUDED.auto_approve_proposals,
                updated_at = now()
            "#,
        )
        .bind(enabled)
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        Ok(())
    }

    async fn get_terminal_opt_out(&self) -> Result<bool, StorageError> {
        // Runtime query (not the offline `query!` cache) so this setting works
        // against any migrated database without regenerating `.sqlx` metadata.
        let row = sqlx::query("SELECT terminal_opt_out FROM factory_state WHERE id = 1")
            .fetch_optional(&self.pool)
            .await
            .map_err(storage_error)?;
        match row {
            Some(row) => row
                .try_get::<bool, _>("terminal_opt_out")
                .map_err(storage_error),
            None => Ok(false),
        }
    }

    async fn set_terminal_opt_out(&self, opt_out: bool) -> Result<(), StorageError> {
        // Upsert only the setting column and timestamp: an existing row keeps
        // its active_project binding.
        sqlx::query(
            r#"
            INSERT INTO factory_state (id, terminal_opt_out, updated_at)
            VALUES (1, $1, now())
            ON CONFLICT (id) DO UPDATE SET
                terminal_opt_out = EXCLUDED.terminal_opt_out,
                updated_at = now()
            "#,
        )
        .bind(opt_out)
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;
        Ok(())
    }
}
