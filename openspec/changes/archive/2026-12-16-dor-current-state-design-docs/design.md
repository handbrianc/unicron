# Design

## Context

Two code paths derive the Definition-of-Ready inputs from an OpenSpec change
directory, and both currently read only `design.md` for current-state
documentation:

- Server `create_ticket` → `derive_ready_inputs` (`crates/server/src/state/mod.rs`):
  reads `checklist.md` falling back to `tasks.md` for atomicity, and
  `design.md` for the current-state doc.
- Server `attach_drafted_proposal` → the same `derive_ready_inputs`.
- Runner drafted-proposal attach → `apply_change_artifacts` →
  `read_change_artifacts` (`crates/core/src/openspec_fs.rs`): reads
  `checklist.md` / `tasks.md` for atomicity, and `design.md` only for the
  current-state doc.

The planner prompt (`crates/orchestrator/src/runner.rs`, `step_ask`) asks for
`proposal.md`, `tasks.md`, and "any supplemental documentation" in the change
directory. The planner agent definition (`crates/config/src/agents.rs`) says
deliverables are the proposal in `proposal.md`, the atomic task breakdown, and
any supplemental documentation, while its duty mentions "current-state
documentation" without naming a filename.

The planner on live ticket "HelloWord" followed that instruction literally and
named its design/contracts document `design-notes.md`. The server anchored
atomicity from `tasks.md` but could not find `design.md`, leaving
`current_state_doc = NULL`. After human approval the Definition-of-Ready gate
refused on "current-state documentation is written." `reconcile_once`
(`crates/server/src/real.rs`) skips a refused non-DoD gate whose criteria are
still unmet ("the ticket waits for human input"), and `record_gate_refusal`
(`crates/orchestrator/src/runner.rs`) only escalates an unapproved proposal —
so the ticket stays in `ready` with no path forward from the board. The ticket's
two idle implementer sessions came from the dashboard's "Start session" button,
which sends no prompt and is unrelated to the gate stall.

## Goals / Non-Goals

**Goals:**

- Every derivation path accepts current-state documentation whether the change
  carries `design.md` or `design-notes.md`, preferring `design.md` when both
  exist.
- The planner prompt and agent definition explicitly name `design.md` so new
  drafts use the preferred filename.
- The server and runner derivations agree on the evidence rule, with tests
  covering both.

**Non-Goals:**

- No gate logic changes: the Definition-of-Ready check keeps consulting the
  recorded `current_state_doc`.
- No automatic recovery or migration for tickets already parked with a NULL
  `current_state_doc` (same precedent as `dor-atomicity-tasks-md`: operators
  supersede them by recreating the ticket against the same change id, which the
  create path handles).
- No change to the dashboard, the focus on `dashboard_facing`, or the
  test-results record shape.
- No broad scan of every supplemental markdown file as current-state
  documentation.

## Decisions

- **D1 — Accept `design.md` with a `design-notes.md` fallback, mirroring the
  `checklist.md`/`tasks.md` preference order.** `design.md` remains the
  OpenSpec-style preferred artifact; `design-notes.md` is the observed planner
  output that already exists on disk. Alternative considered: accept any
  supplemental markdown file as current-state documentation — rejected because
  arbitrary notes (a `notes.md` or a task breakdown) are not necessarily a
  current-state document and would mis-seed the gate. Alternative considered:
  change only the prompt to require `design.md` — rejected as the sole fix
  because it leaves the reader contract ambiguous and does nothing for existing
  or newly deviating drafts, while the reader fallback is cheap and
  deterministic.
- **D2 — Rename `ChangeArtifacts.design` to `current_state_doc: Option<String>`.**
  The field no longer identifies a single filename; matching the ticket field
  (`current_state_doc`) makes the derivation honest and keeps the compiler
  checking every use site. This is internal to `unicron-core`.
- **D3 — Name `design.md` in both planner prompt and agent definition.** The
  previous change (`dor-atomicity-tasks-md`) avoided prompt changes because the
  prompt already named `tasks.md` and only the reader disagreed. Here the prompt
  and definition omit the filename entirely, which is why the planner invented
  `design-notes.md`; naming the preferred file removes the ambiguity while D1's
  fallback remains the safety net.
- **D4 — Keep the server and core readers separate but behaviorally identical.**
  The server uses async reads for its drill-down and derivation; the core
  reader serves the runner and unit tests. Both implement the same explicit
  order (`design.md`, then `design-notes.md`) and each has tests; unifying them
  would cross the existing sync/async boundary for no behavior gain.

## Risks / Trade-offs

- [A change carries `design-notes.md` that is not current-state documentation]
  → The planner writes contracts/design notes under that name; the gatekeeper's
  readiness review remains the content check, and the same presence-based
  evidence rule already applies to `tasks.md`/`checklist.md`. Preferring
  `design.md` keeps the standard artifact authoritative when both exist.
- [Existing project folders have the old installed `planner.md` because
  `install_agent_definitions` skips existing files] → The runner prompt is
  updated on rebuild, and the reader fallback accepts `design-notes.md` from
  old or new planners. Operators can run `unicron init --force` to refresh
  installed definitions.
- [Tickets already parked in `ready` by the old code stay parked] → Accepted,
  as in `dor-atomicity-tasks-md`: no recovery endpoint exists by design, and
  recreating the ticket against the same change id derives the current-state
  doc from the fallback at creation. The fix prevents future occurrences and
  makes such recreation viable.

## Migration Plan

Merge and rebuild the app image (`docker compose up -d --build`). No data
migration: current-state documentation is derived at ticket creation and
draft-attach time. Rollback: revert the commit; the struct field rename is
internal to `unicron-core` and the prompt wording is harmless on revert.

## Open Questions

(none)
