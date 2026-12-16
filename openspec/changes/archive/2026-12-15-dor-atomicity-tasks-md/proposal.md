# Proposal: dor-atomicity-tasks-md

## Why

The runner's drafted-proposal attach path violates the ticket-management spec:
`read_change_artifacts` reads only `checklist.md` for the task-breakdown
evidence, while the spec (and the server's own derive path, and the planner
prompt) already accept `tasks.md`. The planner is told to write the breakdown
as `tasks.md` — the OpenSpec standard — so every factory ticket whose planner
follows instructions attaches its proposal without an atomicity verdict, and
the Definition-of-Ready gate then refuses with "the implementation is broken
down atomically" forever. No dashboard action can recover: the gate consults
recorded verdicts, and `resume` is refused when the ticket is not blocked.
Observed 2026-12-15 02:07 UTC: ticket 01a276da parked in `ready` after human
approval and resume, unmet criterion recorded, no path forward.

## What Changes

- `read_change_artifacts` records the breakdown evidence from `checklist.md`,
  falling back to `tasks.md` when no checklist exists — the same preference
  order the server's `derive_ready_inputs` already implements.
- `apply_change_artifacts` names the actual evidence file in the recorded
  atomicity rationale (`the change's tasks.md is present (N lines of task
  breakdown)`), matching the server path's wording.
- `ChangeArtifacts.checklist_lines: Option<usize>` becomes
  `breakdown: Option<(String, usize)>` (file name + line count) so the
  rationale can name the file.
- Unit tests: tasks.md fallback, checklist.md preferred when both exist, and
  the recorded rationale naming the right file.
- No gate logic changes: the gate still consults recorded verdicts; only the
  runner-side derivation of the verdict learns the fallback the spec already
  grants.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `ticket-management` — the Definition-of-Ready requirement gains a scenario
  pinning the runner's attach path to the spec's evidence sentence (either
  file counts).

## Impact

- `crates/core/src/openspec_fs.rs`: the struct field, the read, the apply,
  and the module's tests.
- No changes to the gate, the server's derive path, the planner prompt, or
  the dashboard. Deployments rebuild the app image to pick the fix up.
