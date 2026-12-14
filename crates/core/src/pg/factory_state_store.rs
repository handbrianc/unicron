//! The [`FactoryStateStore`] port over Postgres (design D6): the active
//! project binding lives in the one-row `factory_state` table (migration
//! 0004), so a restart rebinds to the project the operator left active.

use sqlx::PgPool;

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
}
