# Design

## Context

Three code paths derive the Definition-of-Ready inputs from a change
directory, and only one of them disagrees with the spec's evidence sentence
(ticket-management: "The presence of either `tasks.md` or `checklist.md` …"):

- Server `create_ticket` → `derive_ready_inputs` (state/mod.rs:1089):
  `checklist.md`, falling back to `tasks.md`. ✓
- Server `attach_drafted_proposal` → same `derive_ready_inputs`. ✓ (Not
  reached on the normal flow — it only runs when the proposal gate refused.)
- Runner attach on the planner's `unicron-verdict: ok: <change-id>` →
  `apply_change_artifacts` → `read_change_artifacts` (openspec_fs.rs:107):
  `checklist.md` only. ✗ — and this is the path the normal flow uses.

The planner prompt (runner.rs:221) tells the agent to keep the breakdown as
`tasks.md`, so the normal flow produces exactly the shape the runner cannot
read. The gate consults recorded verdicts by design (the runner has no
filesystem access; verdicts are decided once, at derivation time), so a
missing verdict is unrecoverable from the dashboard: `resume` is refused
when the ticket is not blocked, and no endpoint records atomicity on an
existing ticket. See proposal.md — Why for the observed parking.

## Goals / Non-Goals

**Goals:**

- The runner's attach path records the atomicity verdict whenever the change
  carries the breakdown evidence the spec already accepts.
- The recorded rationale names the file actually used, matching the server
  path's wording, so transcripts and drill-downs read the same.

**Non-Goals:**

- No gate changes: the Definition-of-Ready check keeps consulting recorded
  verdicts (the runner stays filesystem-free by design).
- No change to the planner prompt, the server's derive order, or the
  dashboard; no migration for tickets already parked (operators supersede
  them by recreating the ticket against the same change id, which the
  create path already handles).

## Decisions

- **D1 — Mirror the server path's preference order: `checklist.md` first,
  `tasks.md` fallback.** Both files count as evidence per the spec; the
  preference only matters when both exist, and matching the server keeps one
  behavior everywhere. Alternative considered: prefer `tasks.md` (the
  OpenSpec standard) — rejected; it would make the two paths disagree in the
  other direction for changes that carry both.
- **D2 — Carry the file name in `ChangeArtifacts` as
  `breakdown: Option<(String, usize)>`.** The rationale must name the file
  ("the change's tasks.md is present (N lines of task breakdown)"), so a
  bare line count no longer suffices. Alternative: a `&'static str` constant
  next to the count — same effect; the tuple keeps the struct flat and the
  rename honest (the field is no longer checklist-specific).
- **D3 — Fix the reader, not the prompt.** Changing the planner prompt to
  demand `checklist.md` would fight the OpenSpec convention the agents
  already follow and leave the server/spec/runner triangle inconsistent.
  The spec sentence is the contract; the runner is the outlier.

## Risks / Trade-offs

- [A change carries a `tasks.md` that is not a task breakdown (prose notes)]
  → The evidence rule is presence-based on both paths already (the server
  has accepted `tasks.md` since the volume-projects change); this change
  makes the runner consistent rather than introducing a new judgment. The
  gatekeeper's readiness review remains the content check.
- [Tickets parked in `ready` by the old code stay parked] → Accepted: no
  recovery endpoint exists by design, and the supersede-by-recreate path
  (explicit change id, proposal on disk) is documented in the proposal.
  The fix prevents every future occurrence.

## Migration Plan

Merge and rebuild the app image (`docker compose up -d --build`). No data
migration: verdicts are derived at attach/create time, and already-parked
tickets are superseded by recreation. Rollback: revert the commit; the
field rename is internal to the crate.

## Open Questions

(none)
