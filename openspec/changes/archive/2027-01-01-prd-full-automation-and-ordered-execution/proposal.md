# Proposal — prd-full-automation-and-ordered-execution

## Why

A verified PRD discovery currently stops at a human-curated preview: an
operator must select at most 32 candidates and press promote for every batch,
which makes the 490-candidate Pac-Man discovery impractical to process in full.
The existing implementation ordering is also noisy — broad keyword matching
puts incidental fragments and constraints ahead of core game logic — and there
is no persisted ticket work order or runtime enforcement, so multiple role
workers and reconcile triggers can start tickets out of order.

## What Changes

- **Deterministic work-order evaluation**: replace the broad implementation
  band heuristic with an evaluated work order computed from explicit
  phase/step/milestone labels, dependency stage (foundation/legal constraints,
  core mechanics, presentation/content, platform delivery, verification,
  documentation), and source order tie-breaking. New manifests draft
  candidates in evaluated order; existing verified manifests are evaluated
  deterministically at read/promotion time, with rank, stage, and rationale
  exposed on the PRD discovery API.
- **Persisted project work order**: tickets gain a nullable persisted
  `work_order` sequence (migration `0014`) assigned sequentially on creation;
  PRD promotion assigns ranks in evaluated work order. Legacy rows fall back to
  creation order.
- **Controlled automatic promotion**: the reconcile loop auto-promotes
  unpromoted candidates of verified discoveries in batches of at most 32 in
  evaluated order. Admission control refills only when the active project has
  at most 8 unfinished tickets and broker role queues are below the pending
  guard, so the board and queue stay bounded while the whole discovery drains
  automatically.
- **Strict exact-order execution**: only the earliest unfinished ticket in a
  project's work order may run. Server trigger publication and the
  orchestrator work gate both enforce it; reconcile only processes the earliest
  unfinished ticket; a duplicate in-flight step for the same ticket is
  refused; finishing a ticket wakes the next eligible ticket; a `Blocked`
  earliest ticket pauses later tickets until a human resumes it. Runner
  delegation/retry stays covered by the admission gate.
- **Board presentation**: the PRD panel surfaces evaluated order/stage and
  automatic promotion progress, and the board orders ticket cards by persisted
  work order within status groups.

## Impact

- Code: `crates/core/src/prd_discovery.rs`, `crates/core/src/ticket.rs`,
  `crates/core/src/pg/ticket_repo.rs`, `crates/core/migrations/0014_ticket_work_order.sql`,
  `crates/server/src/{state/mod.rs,real.rs,dto.rs,prd.rs,api.rs,app/board.rs}`.
- Tests: core work-order evaluator and drafting tests, server PRD promotion and
  strict-order/auto-promotion integration tests, server reconcile and work-gate
  tests, board SSR tests.
- Data/specs: additive migration only; existing verified manifests evaluate
  without rewriting their stored idea ids.
