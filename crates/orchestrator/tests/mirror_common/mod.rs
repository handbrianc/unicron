//! Shared helpers for the mirror tests: a scripted OpenCode SSE stub
//! (wiremock) for replaying event streams, and — for the Postgres variant —
//! the scratch-database pattern from core's pg tests (never touch the
//! `unicron` database itself).
//!
//! Each including test uses a subset of these helpers; the rest are dead
//! code from that test's point of view.
#![allow(dead_code)]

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

// --- session-store test doubles ---------------------------------------------

/// Controls each opening's completion independently to exercise pending binds.
#[derive(Clone)]
pub struct GatedSessionStore {
    inner: std::sync::Arc<unicron_core::memory::InMemorySessionStore>,
    started: std::sync::Arc<tokio::sync::Semaphore>,
    release: std::sync::Arc<tokio::sync::Semaphore>,
    fail_next: std::sync::Arc<std::sync::atomic::AtomicBool>,
    gate_closes: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl GatedSessionStore {
    pub fn new() -> Self {
        Self {
            inner: std::sync::Arc::new(unicron_core::memory::InMemorySessionStore::new()),
            started: std::sync::Arc::new(tokio::sync::Semaphore::new(0)),
            release: std::sync::Arc::new(tokio::sync::Semaphore::new(0)),
            fail_next: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            gate_closes: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub async fn opening_started(&self) {
        tokio::time::timeout(Duration::from_secs(2), self.started.acquire())
            .await
            .expect("an opening starts")
            .unwrap()
            .forget();
    }

    pub fn finish_opening(&self, fail: bool) {
        self.fail_next
            .store(fail, std::sync::atomic::Ordering::SeqCst);
        self.release.add_permits(1);
    }

    pub fn gate_closes(&self) {
        self.gate_closes
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl unicron_core::SessionStore for GatedSessionStore {
    async fn record_opened(
        &self,
        handle: &unicron_core::SessionHandle,
    ) -> Result<(), unicron_core::StorageError> {
        self.started.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        if self
            .fail_next
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(unicron_core::StorageError::Backend(
                "injected open failure".to_string(),
            ));
        }
        self.inner.record_opened(handle).await
    }

    async fn record_closed(&self, session_id: &str) -> Result<(), unicron_core::StorageError> {
        if self.gate_closes.load(std::sync::atomic::Ordering::SeqCst) {
            self.started.add_permits(1);
            self.release.acquire().await.unwrap().forget();
        }
        self.inner.record_closed(session_id).await
    }

    async fn mark_closing(&self, session_id: &str) -> Result<(), unicron_core::StorageError> {
        self.inner.mark_closing(session_id).await
    }

    async fn mark_remote_closed(&self, session_id: &str) -> Result<(), unicron_core::StorageError> {
        self.inner.mark_remote_closed(session_id).await
    }

    async fn list_for_ticket(
        &self,
        ticket_id: unicron_core::TicketId,
    ) -> Result<Vec<unicron_core::SessionHandle>, unicron_core::StorageError> {
        self.inner.list_for_ticket(ticket_id).await
    }
}

#[derive(Clone)]
pub struct GatedTranscriptStore {
    inner: std::sync::Arc<unicron_core::memory::InMemoryTranscriptStore>,
    pub started: std::sync::Arc<tokio::sync::Semaphore>,
    pub release: std::sync::Arc<tokio::sync::Semaphore>,
}

impl GatedTranscriptStore {
    pub fn new() -> Self {
        Self {
            inner: std::sync::Arc::new(unicron_core::memory::InMemoryTranscriptStore::new()),
            started: std::sync::Arc::new(tokio::sync::Semaphore::new(0)),
            release: std::sync::Arc::new(tokio::sync::Semaphore::new(0)),
        }
    }
}

impl unicron_core::TranscriptStore for GatedTranscriptStore {
    async fn append(
        &self,
        session_id: &str,
        entry: &unicron_core::TranscriptEntry,
    ) -> Result<(), unicron_core::StorageError> {
        self.started.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        self.inner.append(session_id, entry).await
    }

    async fn replace(
        &self,
        session_id: &str,
        expected: &[unicron_core::TranscriptEntry],
        entries: &[unicron_core::TranscriptEntry],
    ) -> Result<bool, unicron_core::StorageError> {
        self.inner.replace(session_id, expected, entries).await
    }

    async fn read(
        &self,
        session_id: &str,
    ) -> Result<Vec<unicron_core::TranscriptEntry>, unicron_core::StorageError> {
        self.inner.read(session_id).await
    }
}

/// A session store that delays and counts `record_opened` calls, making the
/// bind race (explicit watch vs the session-created stream) observable: the
/// claim-then-await mirror (design D6) must reach the store exactly once.
#[derive(Clone, Default)]
pub struct CountingSessionStore {
    inner: std::sync::Arc<unicron_core::memory::InMemorySessionStore>,
    opens: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    delay: Duration,
}

impl CountingSessionStore {
    pub fn new(delay: Duration) -> Self {
        Self {
            inner: std::sync::Arc::new(unicron_core::memory::InMemorySessionStore::new()),
            opens: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            delay,
        }
    }

    /// How many times the store was asked to record an opening.
    pub fn opens(&self) -> usize {
        self.opens.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl unicron_core::SessionStore for CountingSessionStore {
    async fn record_opened(
        &self,
        handle: &unicron_core::SessionHandle,
    ) -> Result<(), unicron_core::StorageError> {
        self.opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        self.inner.record_opened(handle).await
    }

    async fn record_closed(&self, session_id: &str) -> Result<(), unicron_core::StorageError> {
        self.inner.record_closed(session_id).await
    }

    async fn mark_closing(&self, session_id: &str) -> Result<(), unicron_core::StorageError> {
        self.inner.mark_closing(session_id).await
    }

    async fn mark_remote_closed(&self, session_id: &str) -> Result<(), unicron_core::StorageError> {
        self.inner.mark_remote_closed(session_id).await
    }

    async fn list_for_ticket(
        &self,
        ticket_id: unicron_core::TicketId,
    ) -> Result<Vec<unicron_core::SessionHandle>, unicron_core::StorageError> {
        self.inner.list_for_ticket(ticket_id).await
    }
}

/// A session store whose `record_opened`/`record_closed` fail while armed —
/// the transient database error of the mirror-ordering scenarios (design
/// D6): a failed close must leave the session watched.
#[derive(Clone, Default)]
pub struct FlakySessionStore {
    inner: std::sync::Arc<unicron_core::memory::InMemorySessionStore>,
    fail_opens: std::sync::Arc<std::sync::Mutex<bool>>,
    fail_closes: std::sync::Arc<std::sync::Mutex<bool>>,
}

impl FlakySessionStore {
    pub fn new() -> Self {
        Self {
            inner: std::sync::Arc::new(unicron_core::memory::InMemorySessionStore::new()),
            ..Self::default()
        }
    }

    /// The next `record_opened` call fails (once).
    pub fn fail_next_open(&self) {
        *self.fail_opens.lock().expect("flaky store poisoned") = true;
    }

    /// `record_closed` calls fail while armed (once per call).
    pub fn arm_close_failures(&self) {
        *self.fail_closes.lock().expect("flaky store poisoned") = true;
    }

    pub fn heal(&self) {
        *self.fail_opens.lock().expect("flaky store poisoned") = false;
        *self.fail_closes.lock().expect("flaky store poisoned") = false;
    }
}

impl unicron_core::SessionStore for FlakySessionStore {
    async fn record_opened(
        &self,
        handle: &unicron_core::SessionHandle,
    ) -> Result<(), unicron_core::StorageError> {
        let failing = {
            let mut flag = self.fail_opens.lock().expect("flaky store poisoned");
            std::mem::take(&mut *flag)
        };
        if failing {
            return Err(unicron_core::StorageError::Backend(
                "injected open failure".to_string(),
            ));
        }
        self.inner.record_opened(handle).await
    }

    async fn record_closed(&self, session_id: &str) -> Result<(), unicron_core::StorageError> {
        let failing = {
            let mut flag = self.fail_closes.lock().expect("flaky store poisoned");
            std::mem::take(&mut *flag)
        };
        if failing {
            return Err(unicron_core::StorageError::Backend(
                "injected close failure".to_string(),
            ));
        }
        self.inner.record_closed(session_id).await
    }

    async fn mark_closing(&self, session_id: &str) -> Result<(), unicron_core::StorageError> {
        self.inner.mark_closing(session_id).await
    }

    async fn mark_remote_closed(&self, session_id: &str) -> Result<(), unicron_core::StorageError> {
        self.inner.mark_remote_closed(session_id).await
    }

    async fn list_for_ticket(
        &self,
        ticket_id: unicron_core::TicketId,
    ) -> Result<Vec<unicron_core::SessionHandle>, unicron_core::StorageError> {
        self.inner.list_for_ticket(ticket_id).await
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

    async fn admin_pool() -> Option<PgPool> {
        PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(std::time::Duration::from_secs(2))
            .connect_with(server_options().database("postgres"))
            .await
            .ok()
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
        /// `None` when Postgres is unreachable: the caller skips (these
        /// binaries must also pass on machines without the stack).
        pub async fn create(label: &str) -> Option<(Self, PgPool)> {
            let name = format!("unicron_test_{}_{}", label, uuid::Uuid::now_v7().simple());
            let Some(admin) = admin_pool().await else {
                eprintln!(
                    "skipping `{label}`: PostgreSQL unreachable at {} (start \
                     the stack with: docker compose up -d postgres)",
                    std::env::var("DATABASE_URL").unwrap_or_else(|_| {
                        "postgres://unicron:unicron@localhost:5432/unicron".to_string()
                    })
                );
                return None;
            };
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
    }
}
