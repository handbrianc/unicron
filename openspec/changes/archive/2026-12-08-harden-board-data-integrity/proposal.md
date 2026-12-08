# Proposal

## Why

A four-lane code review of the workspace found a small set of real
data-integrity bugs in an otherwise disciplined codebase: transcript
snapshots are stored under the wrong key (silently lost when a session
closes), a swallowed storage error can double-publish work triggers, the
runner's whole-ticket save can silently clobber a concurrent human write
mid-step, and several failure modes fail silently (a truncated transcript
can flip a verification verdict, a transient store error makes the mirror
drop a live session's events). Each of these loses or corrupts board state
in exactly the situations the design says must not happen.

## What Changes

- Transcript snapshots survive a session close: `stop_sessions` keys
  snapshots by the real session id, not the message id (the current code
  writes them under `msg_…` keys the fallback reader never looks up).
- Work triggers publish only when the prior status is known and different:
  `save_and_publish` propagates storage errors instead of treating a failed
  read as "status changed". The reconcile loop remains the re-derivation
  safety net.
- Concurrent ticket writes are not silently lost: the Postgres ticket
  repository persists with optimistic concurrency (a version column and a
  compare-and-swap save), and the runner re-applies its step outcome onto
  the current aggregate on conflict instead of overwriting it wholesale —
  a human blocking a ticket mid-step is no longer silently un-blocked.
- Silent numeric clamps in the ticket repository (`i32`/`i64`/`u32`
  `unwrap_or` conversions) become storage errors.
- The gap-free, 1-based event invariant is enforced: `save` rejects a
  save that would silently drop events, instead of discarding them.
- A transcript truncated at the pagination cap can no longer complete a
  verification step: hitting the cap logs a warning and the verdict is
  treated as unavailable (step fails), rather than silently reading a
  possibly-truncated tail.
- The transcript mirror keeps watching a session whose close could not be
  recorded (un-watch happens only after a successful store write) and binds
  sessions atomically (watch-slot claimed before the store round-trip), so
  concurrent `watch`/`session.created` can no longer double-bind.
- The in-memory and Postgres session stores share one idempotency contract
  for `record_opened` (ticket AND role), and the misleading "already bound
  to ticket T, not ticket T" diagnostic is fixed.

## Capabilities

### New Capabilities

- (none)

### Modified Capabilities

- `session-linkage`: transcripts snapshotted at session close remain
  viewable afterwards; mirror continuity survives a transient store error;
  concurrent bind attempts record a session once.
- `agent-orchestration`: a work trigger fires only for a confirmed status
  change — a storage failure must not re-invoke a role.
- `factory-configuration`: persisted board state is not silently lost to
  concurrent writes (optimistic concurrency on ticket persistence).
- `ticket-management`: a verification verdict that cannot be read in full
  (truncated transcript) does not complete the step.

## Impact

- `crates/server/src/state.rs` — `store_entry` keying, `save_and_publish`
  error propagation.
- `crates/orchestrator/src/runner.rs` — conflict re-apply on save;
  `crates/orchestrator/src/gateway.rs` — pagination-cap warning and
  fail-safe verdict; `crates/orchestrator/src/mirror.rs` — un-watch
  ordering, bind race.
- `crates/core/src/pg/ticket_repo.rs` — version column, CAS save, error
  instead of clamps, gap-free enforcement (+ a migration);
  `crates/core/src/pg/session_store.rs` and `crates/core/src/memory.rs` —
  shared `record_opened` semantics.
- Tests: unit tests per crate, the Postgres integration tests, and the
  Compose e2e suite must stay green; the e2e suite gains no new cases
  (the bugs are covered by crate-level tests).
