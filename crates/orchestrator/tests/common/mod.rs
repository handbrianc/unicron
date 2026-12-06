//! Shared helpers for the orchestrator's integration tests (live NATS
//! required at `nats://localhost:4222` or `UNICRON_TEST_NATS`).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The broker the tests run against.
pub fn nats_url() -> String {
    std::env::var("UNICRON_TEST_NATS").unwrap_or_else(|_| "nats://localhost:4222".into())
}

/// True when the broker answers within a short timeout. Live-NATS tests
/// skip (with a notice) when it is not, so plain `cargo test --workspace`
/// passes on machines without the Compose stack.
#[allow(dead_code)] // used by the live test binaries, not all of them
pub async fn nats_available() -> bool {
    match tokio::time::timeout(Duration::from_secs(2), async_nats::connect(&nats_url())).await {
        Ok(Ok(_)) => true,
        _ => {
            eprintln!(
                "skipping: NATS unreachable at {} (start it with: docker compose up -d nats)",
                nats_url()
            );
            false
        }
    }
}

/// A value unique to this test PROCESS (pid + process-start nanos): durable
/// consumer names built from it never collide across runs, so leftover
/// state from earlier (possibly failed) runs is never touched again.
fn run_seed() -> u64 {
    static SEED: OnceLock<u64> = OnceLock::new();
    *SEED.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .subsec_nanos() as u64;
        (nanos << 32) ^ (std::process::id() as u64)
    })
}

/// A collision-free suffix for per-test durable consumer names, unique
/// across runs AND across tests within a run: the tests share one broker,
/// so every run scopes its consumers to unique names and exact ticket
/// filters instead of purging the stream.
pub fn unique_suffix() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    run_seed().wrapping_add(COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// Polls `check` until it returns `true` (or 5 s elapse) — JetStream
/// bookkeeping (ack processing, consumer info) is eventually consistent.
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

/// Deletes a shared (production-named) durable consumer if it exists, so a
/// test that uses one starts from a fresh cursor (`DeliverPolicy::New`
/// applies at creation). Old stream messages stay; only new publishes are
/// delivered to the recreated consumer.
#[allow(dead_code)] // used by the nats_queue test binary, not this one
pub async fn reset_shared_consumer(name: &str) {
    let client = async_nats::connect(&nats_url()).await.expect("connect");
    let js = async_nats::jetstream::new(client);
    let stream = js
        .get_stream(unicron_orchestrator::STREAM_NAME)
        .await
        .expect("stream exists");
    if let Err(error) = stream.delete_consumer(name).await {
        // 404: the consumer did not exist — nothing to reset.
        println!("reset_shared_consumer({name}): {error}");
    }
}
