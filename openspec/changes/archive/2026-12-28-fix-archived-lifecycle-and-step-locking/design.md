# Design: Unblock archived lifecycle reads and serialize project steps

## Context

The runner runs one consumer per role, so a post-verification step for one
ticket can overlap an implementer or lifecycle step for another ticket in the
same project. `snapshot_project_files` compares the whole project before and
after the step, so concurrent filesystem changes are attributed to the
post-verification step and fail it. Separately, when an agent creates markdown
such as `release.md` in an already-archived change's active path, that residual
active directory exists without the proof/verification artifacts; resolution
prefers active blindly, so archived proofs/tests become unreadable.

## Goals / Non-Goals

**Goals:**

- Eliminate concurrent project mutation across role steps without changing
  board/ticket concurrency or persistence behavior.
- Accept post-archive evidence/release artifacts for the linked change while
  continuing to reject protected verification artifacts and source/test/config
  changes.
- Resolve archived change artifacts reliably when a residual active directory
  lacks the requested artifact.

**Non-Goals:**

- No change to role pipeline order, escalation thresholds, or human gates.
- No database schema or API changes.
- No changes to Lean verification rules or archived manifest contents.

## Decisions

### D1 — Per-project step lock in the orchestrator

`RunnerOptions` carries a shared `ProjectStepLocks` map keyed by canonical
project root. Before entering the mutating part of a trigger (step snapshot,
session work, apply outcome, lifecycle finalize, commit), the runner attempts to
acquire that project's lock without waiting. If busy, the trigger is consumed
without opening a session and the existing reconcile loop re-derives it once
the project is free. The guard is held until `process_trigger` returns. All
role runners in one server share the lock map through cloned options.

### D2 — Archived linked-change allowance in the post-verification guard

`post_verification_change_allowed` recognizes both
`openspec/changes/<id>/<inner>` and
`openspec/changes/archive/YYYY-MM-DD-<id>/<inner>` as the ticket's linked
change directory. The same protected-path exclusions apply to `<inner>` in both
locations; markdown remains allowed anywhere. This fixes release records and
evidence logs written after archive without weakening protected verification
artifact rules.

### D3 — Artifact-aware change directory resolution

`resolve_change_dir_for_artifact(root, id, artifact)` validates the id, finds
the active directory and unique dated archive (multiple archives still fail),
and chooses active when `active/<artifact>` exists, else the unique archive
when `archive/<artifact>` exists, else whichever directory exists (active
preferred). `read_test_results`, `read_verification_plan`,
`read_change_artifacts` (for `proposal.md`), and `verify_intent_proof` (for
`intent-proof.json`) use this resolver. The generic `resolve_change_dir` keeps
preferring active for callers that need the active draft path, preserving
existing behavior. Proof discovery still fails closed on ambiguous duplicate
proof artifacts across active and archive.
