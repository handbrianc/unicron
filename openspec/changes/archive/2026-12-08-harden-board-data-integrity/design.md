# Design

## Context

All findings come from the workspace review with file:line evidence. The
affected paths: `state.rs:1167` (`store_entry` returns `message.id()` —
documented as `msg_…` — as the transcript key, while `transcript()` at
`state.rs:432` reads by session id); `state.rs:740-757` (`save_and_publish`
`.ok()`s the prior-status read, so a storage error yields `prior = None`
and `prior != Some(status)` always fires the trigger); `runner.rs:339/452`
(the runner loads a ticket, runs a minutes-long agent step, then saves the
whole in-memory aggregate through a last-write-wins upsert);
`ticket_repo.rs:107,146,319` (silent `unwrap_or` clamps);
`ticket_repo.rs:117-131` (`save` silently drops events with
`sequence <= stored_max`); `gateway.rs:126-129` (the 50-page pagination cap
breaks silently, and `parse_verdict` reads the tail);
`mirror.rs:250-269` (`watched.remove` precedes `record_closed`, so a
transient store error permanently un-watches a live session) and
`mirror.rs:303-328` (`is_watched` → await → insert spans an await point);
`memory.rs:210-225` vs `pg/session_store.rs:58-87` (divergent
`record_opened` idempotency, plus a misleading equal-ticket error message).

The orchestration retry model already assumes the reconcile loop re-derives
triggers for quiet non-terminal tickets — that safety net is what makes
fail-safe choices cheap here.

## Goals / Non-Goals

**Goals:**

- No silent loss: snapshots land where readers look; conflicts and
  unreadable state fail loudly or fail safe.
- A human's mid-step decision (block, unblock, advance) survives a
  concurrent runner step.
- Every fix is covered by a crate-level test that fails on the current
  code.

**Non-Goals:**

- No general transactional outbox or event-store rewrite; the ticket row
  stays the aggregate with its event list.
- No change to the trigger-on-status-change retry model, the reconcile
  loop, or escalation thresholds.
- No UI changes; the board already renders what these paths produce.
- The gate-input mutations that emit no domain event (review finding B6)
  stay as-is; that is a documentation-promise nuance, not data loss.

## Decisions

### D1 — Snapshot keying: the caller supplies the session id

`store_entry` takes the session id as a parameter (it is already in scope
in `stop_sessions` via `entry.session_id`) instead of deriving it from
`message.id()`. Alternative — teaching `transcripts.read` to fall back to
`msg_…` keys — is rejected: it keeps two key spaces and every other reader
(snapshot hydration, the orchestrator mirror at `mirror.rs:279`) uses the
session id.

### D2 — Optimistic concurrency: version column + CAS save

`tickets` gains a `version BIGINT NOT NULL DEFAULT 0` column (migration).
`PgTicketRepository::save` issues
`UPDATE … WHERE id = $1 AND version = $expected`, bumps the version on
success, and returns a new `StorageError::Conflict` when no row matched.
In-memory stores mirror the check (same `StorageError`), so the port
contract is implementation-independent.

The runner, on conflict, re-applies only what a step legitimately owns:

- the step's new events append at the fresh aggregate's `next_sequence`;
- the status transition applies only when the fresh status still equals
  the status the step started from (`trigger.status`) — the same
  stale-trigger rule `runner.rs:343` already applies;
- a bounded retry (2 re-applies) then fails the step into the normal
  escalation path.

Alternatives considered: documenting last-write-wins (rejected — silently
un-blocking a human mid-step is exactly the bug); row-level `SELECT … FOR
UPDATE` held across the agent step (rejected — holds a DB transaction for
minutes).

### D3 — Unreadable prior status: fail safe, don't publish

`save_and_publish` propagates the read error as a `MutationError` (the API
caller already maps it), and the trigger publishes only when
`prior_status` is `Some` and different. The reconcile loop re-derives
triggers for quiet non-terminal tickets, so skipping the publish on
"unknown" cannot strand work. Alternative — publish when unknown — is
rejected: it is the double-invoke this change exists to prevent.

### D4 — Loud instead of clamped

The `i32`/`i64`/`u32` `unwrap_or` conversions in `ticket_repo.rs` map to
`StorageError` (over-overflow values are unreachable in practice; if they
ever happen they must surface, not corrupt sequences). `save` returns an
error when an incoming event would be dropped by the `sequence <=
stored_max` filter; `reassemble` gains a `debug_assert!` on gap-free
1-based contiguity.

### D5 — Pagination cap: warn + verdict unavailable = step failure

When `gateway.rs` hits `MAX_TRANSCRIPT_PAGES` it logs
`warn!(session, pages, "transcript truncated at the pagination cap")`, and
the runner treats the verdict as unavailable: the step fails (failing-safe
into escalation) instead of parsing a possibly-truncated tail as a pass.
Alternative — raise the cap — rejected: the cap is the backstop for a
runaway session; the fix is failing loudly, not trusting a bigger cap.

### D6 — Mirror: record-then-unwatch, claim-then-await

`session.deleted`: call `record_closed` first; remove from `watched` only
on success (on error the session stays watched and the warn stays).
`watch`/`bind_created`: claim the watched-slot with a placeholder via
`entry()` before the store round-trip; on store failure roll the claim
back. This removes both the await-spanning check-then-act and the
double-bind.

### D7 — One `record_opened` idempotency contract

The Postgres session store adopts the memory store's rule (a re-record
matches on ticket AND role; a different role on the same session is an
error), and the memory store's diagnostic is fixed to say which role
disagreed. Rationale: the port contract should not depend on which
implementation is wired; the stricter rule matches how sessions are bound
(one role per session by title convention).

## Risks / Trade-offs

- [Migration + CAS touch the hottest write path] → the version column
  defaults cleanly, existing rows get version 0 on boot, and the Postgres
  integration tests exercise save/conflict/re-apply before merge.
- [Runner re-apply could surprise if fresh state changed shape] → the
  re-apply is append-events-plus-conditional-status only; it never edits
  or removes existing fields, so the worst case is a recorded event on a
  ticket that moved — visible, not destructive.
- [Fail-safe verdict on truncation could fail a step that would have
  passed] → the cap trips only after 50 pages (never observed in the e2e
  suite); a spurious failure escalates to a human, which is the intended
  response to an unreadable verdict.
- [Mirror claim-then-await changes error paths] → rollback-on-failure is
  unit-tested; a crash between claim and rollback leaks at most a watched
  slot, which `session.deleted`/close cleanup clears.

## Migration Plan

Single migration (`version` column) applied on boot by the existing
migrations runner; no data backfill needed (version starts at 0). Rollback
is the previous image; the column is additive and ignored by it. No
compose or config changes.

## Open Questions

- None.
