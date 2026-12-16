# Proposal: dor-current-state-design-docs

## Why

The Definition-of-Ready gate requires current-state documentation written, and
both paths that derive the ready inputs from a change directory read only
`design.md`: the server's `derive_ready_inputs`
(`crates/server/src/state/mod.rs`) and the runner's `read_change_artifacts`
(`crates/core/src/openspec_fs.rs`). Neither the planner prompt nor the planner
agent definition names `design.md`; both ask for the proposal, the atomic task
breakdown, and "any supplemental documentation" (the agent definition adds
"backed by current-state documentation" without a filename).

Observed live on 2026-12-16 UTC: ticket `01a27c87-cef1-771d-8134-fee5a81d9392`
("HelloWord") had its planner draft `proposal.md`, `tasks.md`, and
`design-notes.md` under `openspec/changes/helloword/`. The server derived
atomicity from `tasks.md` ("the change's tasks.md is present (67 lines of task
breakdown)"), but `current_state_doc` stayed `NULL` because no `design.md`
existed. After the human approved the proposal and resolved the proposal-
approval escalation, the Definition-of-Ready gate refused on the single unmet
criterion "current-state documentation is written". The reconcile loop treats a
refused non-DoD gate with unmet criteria as waiting for human input and stops
re-deriving triggers, while no board or API path records current-state
documentation on an existing ticket. The ticket sits in `ready` forever.

This is the same class of mismatch as `dor-atomicity-tasks-md` (the runner read
only `checklist.md` while the planner wrote `tasks.md`): the factory's artifact
contract and the reader disagree, and a gate input is silently missing.

## What Changes

- Establish the current-state documentation evidence rule in the
  `ticket-management` spec: `design.md` is the preferred current-state
  document, with `design-notes.md` accepted as a fallback. Every path that
  derives the ready inputs from the change on disk — the server's creation and
  draft-attach derivation and the runner's drafted-proposal attach — SHALL seed
  the ticket's current-state documentation from that evidence, preferring
  `design.md` and falling back to `design-notes.md`.
- `crates/core/src/openspec_fs.rs`: `read_change_artifacts` reads `design.md`
  and falls back to `design-notes.md`; the carried field becomes
  `current_state_doc: Option<String>` and `apply_change_artifacts` writes it
  into the ticket.
- `crates/server/src/state/mod.rs`: `derive_ready_inputs` applies the same
  preference order when seeding the ticket's current-state documentation.
- Name `design.md` explicitly in the planner prompt and planner agent
  definition so new drafts follow the preferred filename; the reader fallback
  covers agents that still produce `design-notes.md`.
- Tests: core reader tests for the `design-notes.md` fallback, `design.md`
  preference when both exist, and applying the current-state doc; a server
  integration test proving a ticket created from a change with `design-notes.md`
  derives current-state documentation and passes the Definition-of-Ready gate
  after approval; prompt and agent-definition assertions naming `design.md`.
- No gate logic, schema, or database migration changes; already-parked tickets
  are superseded by recreating the ticket against the same change id (the
  create path now derives the current-state doc from the fallback).

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `ticket-management` — the Definition-of-Ready requirement gains the
  current-state documentation evidence rule (`design.md`, falling back to
  `design-notes.md`) and scenarios pinning both derivation paths to it.

## Impact

- `crates/core/src/openspec_fs.rs`: reader field, fallback, apply, and inline
  tests.
- `crates/server/src/state/mod.rs`: creation/draft-attach derivation fallback.
- `crates/orchestrator/src/runner.rs`: planner prompt names `design.md`;
  prompt test assertion.
- `crates/config/src/agents.rs`: planner agent definition names `design.md`;
  agent-definition test assertion.
- `crates/server/tests/link_back.rs` (or `api.rs`): integration test proving
  the server derivation seeds current-state documentation from
  `design-notes.md` and the DoR gate advances after approval.
- Existing factory projects keep their installed `planner.md` until
  `unicron init --force`; the runner prompt change takes effect on rebuild and
  the reader fallback handles both filenames. Deployments rebuild the app image
  to pick the fix up.
