//! Shared helpers for the Postgres integration tests.
//!
//! Tests run against the Compose Postgres (DATABASE_URL, defaulting to
//! `postgres://unicron:unicron@localhost:5432/unicron`) but never touch the
//! `unicron` database itself: each test creates a uniquely-named scratch
//! database, runs the embedded migrations in it, and drops it afterwards.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Row};

/// The test server: DATABASE_URL (default: the Compose Postgres). Only the
/// server endpoint is used; scratch databases carry all test data.
pub fn server_options() -> PgConnectOptions {
    server_url()
        .parse()
        .expect("DATABASE_URL is a valid Postgres URL")
}

/// DATABASE_URL as a plain string, for the skip message.
fn server_url() -> String {
    std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://unicron:unicron@localhost:5432/unicron".to_string())
}

/// A uniquely-named scratch database plus its pool. Call [`ScratchDb::dispose`]
/// at the end of the test (a test that panics before that leaks its scratch
/// database; names are unique per run so nothing collides).
pub struct ScratchDb {
    name: String,
}

impl ScratchDb {
    /// Create `unicron_test_<label>_<uuid>` and a connected pool. `None`
    /// when Postgres is unreachable: the caller skips (plain
    /// `cargo test --workspace` compiles and runs these binaries — the
    /// server crate enables the `postgres` feature workspace-wide — and
    /// they must also pass on machines without the stack).
    pub async fn create(label: &str) -> Option<(Self, PgPool)> {
        let name = format!("unicron_test_{}_{}", label, uuid::Uuid::now_v7().simple());
        let Some(admin) = admin_pool().await else {
            eprintln!(
                "skipping `{label}`: PostgreSQL unreachable at {} (start the \
                 stack with: docker compose up -d postgres)",
                server_url()
            );
            return None;
        };
        // The identifier is `[a-z0-9_]` only (fixed prefix + label + uuid
        // simple), so the dynamic DDL cannot carry injected SQL.
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .expect("create the scratch database");
        admin.close().await;

        let pool = PgPoolOptions::new()
            .max_connections(5)
            .connect_with(server_options().database(&name))
            .await
            .expect("connect to the scratch database");
        Some((Self { name }, pool))
    }

    /// Close the pool and drop the scratch database.
    pub async fn dispose(self, pool: PgPool) {
        pool.close().await;
        let admin = admin_pool()
            .await
            .expect("connect to drop the scratch database");
        // Identifier is `[a-z0-9_]` only; see `create`.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&admin)
        .await
        .expect("drop the scratch database");
        admin.close().await;
    }

    /// The scratch database's connection URL (DATABASE_URL with the scratch
    /// database as the path), for tests that open their own pool. Shared
    /// module, so this compiles into every pg test binary; only the pool
    /// passthrough test currently opens a pool of its own.
    #[allow(dead_code)]
    pub fn url(&self) -> String {
        match server_url().rsplit_once('/') {
            Some((prefix, last)) if !last.is_empty() => format!("{prefix}/{}", self.name),
            _ => format!("{}/{}", server_url(), self.name),
        }
    }
}

/// Connect to the admin database, `None` when Postgres is unreachable. The
/// short acquire timeout keeps the skip decision fast on dead endpoints.
async fn admin_pool() -> Option<PgPool> {
    PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(2))
        .connect_with(server_options().database("postgres"))
        .await
        .ok()
}

// Some of the test crates that include this module do not use every helper.
#[allow(dead_code)]
pub async fn table_exists(pool: &PgPool, table: &str) -> bool {
    sqlx::query(
        "SELECT 1 FROM information_schema.tables
         WHERE table_schema = 'public' AND table_name = $1",
    )
    .bind(table)
    .fetch_optional(pool)
    .await
    .expect("query information_schema")
    .is_some()
}

// Some of the test crates that include this module do not use every helper.
#[allow(dead_code)]
pub async fn columns(pool: &PgPool, table: &str) -> Vec<String> {
    sqlx::query(
        "SELECT column_name FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = $1 ORDER BY ordinal_position",
    )
    .bind(table)
    .fetch_all(pool)
    .await
    .expect("query information_schema")
    .into_iter()
    .map(|row| row.get::<String, _>("column_name"))
    .collect()
}
