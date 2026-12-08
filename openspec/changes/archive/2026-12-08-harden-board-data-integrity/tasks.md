# Tasks: harden-board-data-integrity

## 1. Core: concurrency contract of the ticket repository

- [x] 1.1 Migration: add `version BIGINT NOT NULL DEFAULT 0` to `tickets`
  in the core `postgres` feature's migrations
- [x] 1.2 `crates/core/src/pg/ticket_repo.rs`: `save` becomes CAS
  (`WHERE id = $1 AND version = $expected`, bump on success); add
  `StorageError::Conflict`; replace the `unwrap_or` clamps (lines 107,
  146, 319) with `StorageError`; `save` errors when an event would be
  dropped by the `sequence <= stored_max` filter; `reassemble`
  `debug_assert!`s gap-free 1-based contiguity
- [x] 1.3 `crates/core/src/memory.rs`: mirror the CAS contract on the
  in-memory store; fix the misleading `record_opened` diagnostic to name
  the disagreeing role; `crates/core/src/pg/session_store.rs`: adopt the
  same ticket-AND-role idempotency rule
- [x] 1.4 Tests: save/conflict/re-apply round-trip, clamp → error, gap-free
  rejection, `record_opened` role mismatch (memory + pg) in
  `crates/core/tests/`

## 2. Orchestrator: conflict re-apply, loud truncation, mirror ordering

- [x] 2.1 `crates/orchestrator/src/runner.rs`: on `StorageError::Conflict`
  from `save`, re-apply the step outcome per design D2 (append events at
  the fresh `next_sequence`; status only if fresh status == trigger
  status; 2 bounded re-applies, then step failure) — verify the
  mid-step-block scenario keeps the block
- [x] 2.2 `crates/orchestrator/src/gateway.rs`: warn on the
  `MAX_TRANSCRIPT_PAGES` cap; surface verdict-unavailable so the runner
  fails the step (D5) instead of parsing a truncated tail
- [x] 2.3 `crates/orchestrator/src/mirror.rs`: `record_closed` before
  un-watch (D6); claim the watched-slot before the store round-trip in
  `watch`/`bind_created`, roll back on failure
- [x] 2.4 Tests: conflict re-apply keeps a human block (unit, with a stub
  repo); cap-trip → step failure; mirror double-bind and un-watch-on-error
  (extend `mirror_common`)

## 3. Server: snapshot keying and trigger guard

- [x] 3.1 `crates/server/src/state.rs`: `store_entry` takes the session id
  from the caller (`stop_sessions` passes `entry.session_id`); snapshots
  land under the session id the fallback reader uses
- [x] 3.2 `crates/server/src/state.rs` `save_and_publish`: propagate the
  prior-status read error as `MutationError`; publish only on
  `Some(prior) != Some(new)` (D3)
- [x] 3.3 Tests: snapshot round-trip across a close (extend the CLI
  round-trip wiring); double-run guard — a storage failure between read
  and publish does not emit a trigger

## 4. Verification

- [x] 4.1 `cargo fmt && cargo clippy --workspace --all-features &&
  cargo test --workspace` green
- [x] 4.2 Postgres integration tests (`crates/core/tests/pg_*`) green
  against a live database, including the new conflict scenarios
- [x] 4.3 Compose e2e suite (`e2e/playwright.compose.config.ts`) green —
  the full-flow ticket lifecycle proves the CAS path end to end
- [x] 4.4 Grep: no remaining silent clamps (`unwrap_or(i32::MAX)` etc.) in
  the pg lane; `store_entry` no longer derives a key from `message.id()`
