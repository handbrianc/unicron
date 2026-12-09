//! Shared helpers for the Postgres integration tests.
//!
//! Tests run against the Compose Postgres (DATABASE_URL, defaulting to
//! `postgres://unicron:unicron@localhost:5432/unicron`) but never touch the
//! `unicron` database itself: each test creates a uniquely-named scratch
//! database, runs the embedded migrations in it, and drops it afterwards.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, PgPool, Row};

/// The test server: DATABASE_URL (default: the Compose Postgres). Only the
/// server endpoint is used; scratch databases carry all test data.
pub fn server_options() -> PgConnectOptions {
    server_url()
        .parse()
        .expect("DATABASE_URL is a valid Postgres URL")
}

fn scratch_url(options: PgConnectOptions, database: &str) -> String {
    let options = options.database(database);
    let mut url = options.to_url_lossy();
    {
        let mut query = url.query_pairs_mut();
        if let Some(application_name) = options.get_application_name() {
            query.append_pair("application_name", application_name);
        }
        if let Some(options) = options.get_options() {
            query.append_pair("options", options);
        }
    }
    url.to_string()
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
        scratch_url(server_options(), &self.name)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_url_preserves_connection_options() {
        let options: PgConnectOptions =
            "postgres://db.example:5432?sslmode=require&statement-cache-capacity=37&application_name=unicron_test&options=-c%20search_path%3Dcustom"
                .parse()
                .expect("parse connection options");
        let url = scratch_url(
            options.username("testuser").password("testpass"),
            "unicron_test_scratch",
        );
        let parsed: PgConnectOptions = url.parse().expect("parse scratch URL");

        assert!(url.contains("testuser:testpass@"), "{url}");
        assert_eq!(parsed.get_username(), "testuser");
        assert_eq!(parsed.get_host(), "db.example");
        assert_eq!(parsed.get_port(), 5432);
        assert_eq!(parsed.get_database(), Some("unicron_test_scratch"));
        assert!(matches!(
            parsed.get_ssl_mode(),
            sqlx::postgres::PgSslMode::Require
        ));
        assert_eq!(parsed.get_application_name(), Some("unicron_test"));
        assert_eq!(parsed.get_options(), Some("-c search_path=custom"));
    }
}
