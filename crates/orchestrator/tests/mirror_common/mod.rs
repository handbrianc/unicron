//! Shared helpers for the mirror tests: a scripted OpenCode SSE stub
//! (wiremock) for replaying event streams, and — for the Postgres variant —
//! the scratch-database pattern from core's pg tests (never touch the
//! `unicron` database itself).

use std::time::Duration;

use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Builds one SSE frame: `data: {json}\n\n`.
pub fn frame(event: Value) -> String {
    format!("data: {event}\n\n")
}

/// Builds a full SSE body (frames plus a heartbeat comment, which the
/// event stream must ignore).
pub fn sse_body(events: &[Value]) -> String {
    let mut body = String::new();
    for (index, event) in events.iter().enumerate() {
        if index == 1 {
            body.push_str(": heartbeat\n\n");
        }
        body.push_str(&frame(event.clone()));
    }
    body
}

/// Mounts a `GET /api/event` response that serves `body` exactly `times`
/// times. After exhaustion wiremock answers 404 — the mirror must keep
/// retrying without dying (that is part of what the tests assert).
pub async fn mount_stream(server: &MockServer, body: &str, times: u64) {
    Mock::given(method("GET"))
        .and(path("/api/event"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body.to_string()),
        )
        .up_to_n_times(times)
        .mount(server)
        .await;
}

/// Polls `check` until it returns `true` (or 5 s elapse) — event delivery
/// over the stub stream is asynchronous with respect to the test.
pub async fn until<F>(mut check: F)
where
    F: AsyncFnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !check().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "condition not reached within 5s"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// --- Postgres scratch database (mirrors core's tests/pg_common) -------------

// The stream-test binary includes this module but never touches Postgres,
// so everything here would be dead code in that crate.
#[allow(dead_code)]
#[cfg(feature = "postgres")]
pub mod pg {
    use sqlx::PgPool;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    /// The test server: DATABASE_URL (default: the Compose Postgres). Only
    /// the server endpoint is used; scratch databases carry all test data.
    pub fn server_options() -> PgConnectOptions {
        let url = std::env::var("DATABASE_URL")
            .unwrap_or_else(|_| "postgres://unicron:unicron@localhost:5432/unicron".to_string());
        url.parse().expect("DATABASE_URL is a valid Postgres URL")
    }

    async fn admin_pool() -> PgPool {
        PgPoolOptions::new()
            .max_connections(1)
            .connect_with(server_options().database("postgres"))
            .await
            .expect("connect to the Compose Postgres admin database")
    }

    /// A uniquely-named scratch database plus its pool. Call
    /// [`ScratchDb::dispose`] at the end of the test (a test that panics
    /// before that leaks its scratch database; names are unique per run so
    /// nothing collides).
    pub struct ScratchDb {
        name: String,
    }

    impl ScratchDb {
        /// Create `unicron_test_<label>_<uuid>` and a connected pool.
        pub async fn create(label: &str) -> (Self, PgPool) {
            let name = format!("unicron_test_{}_{}", label, uuid::Uuid::now_v7().simple());
            let admin = admin_pool().await;
            // The identifier is `[a-z0-9_]` only (fixed prefix + label +
            // uuid simple), so the dynamic DDL cannot carry injected SQL.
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
            (Self { name }, pool)
        }

        /// Close the pool and drop the scratch database.
        pub async fn dispose(self, pool: PgPool) {
            pool.close().await;
            let admin = admin_pool().await;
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
    }
}
