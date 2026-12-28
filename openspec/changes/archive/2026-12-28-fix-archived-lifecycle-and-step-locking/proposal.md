# Proposal: Unblock archived lifecycle reads and serialize project steps

## Why

Two HelloWorld tickets blocked each other in the live factory. The
`add-date-time-to-greeting` ticket failed three post-verification steps because
the runner's project-wide snapshot attributed a concurrent ticket's archive and
source changes (and post-archive release evidence under the archived change
folder) to its own step. The `add-an-exclamation-mark` ticket then failed its
Definition of Done lifecycle because proof verification discovered the archived
`add-date-time-to-greeting` proof but resolved the active
`openspec/changes/add-date-time-to-greeting/` directory — a residual folder
holding only `release.md` — instead of the archive carrying `intent-proof.json`.
Both tickets escalated on the third consecutive failure.

## What Changes

- Allow post-verification linked-change artifact edits under the linked
  change's dated archive directory (`openspec/changes/archive/YYYY-MM-DD-<id>/`)
  with the same protected-artifact rules as the active directory.
- Serialize mutating role steps (and their post-step lifecycle/commit work) per
  project across all role runners so concurrent tickets never mutate the same
  project during another ticket's snapshot window; a busy trigger is skipped
  and re-derived by the reconcile loop rather than piling up duplicates.
- Resolve change artifacts for verification/reads by preferring the active
  directory when it carries the requested artifact, otherwise falling back to
  the unique dated archive, so a residual active shell no longer shadows an
  archived proof, test results, verification plan, or proposal.
- Add focused regression tests for archived-path allowance, archived artifact
  fallback, proof verification through an active shell, and per-project step
  serialization.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `agent-orchestration`: post-verification allowed paths cover archived linked
  change artifacts; role steps serialize per project; archived inputs resolve
  past residual active shells.
- `intent-proof`: archived proof verification resolves the archive carrying the
  proof manifest instead of a residual active directory.

## Impact

- `crates/orchestrator/src/runner.rs`: post-verification path allowance,
  per-project step lock, archived test-results rebase resolution, tests.
- `crates/core/src/openspec_fs.rs`: artifact-aware change-directory resolution
  and tests.
- `crates/core/src/intent_proof.rs`: proof verification resolution and test.
- `openspec/specs/`: synchronized capability specs after archive.
