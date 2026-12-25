# Proposal

## Why

When a ticket moves to done, the project lifecycle currently archives only the ticket's linked OpenSpec change, adds a managed guidance bullet, and commits. It does not keep the rest of the project healthy: Lean intent proofs for other changes in the project go unverified, project guidance is not refreshed from the codebase through OpenCode `/init`, and the CodeGraph index is not updated after the implementation lands. The done transition should leave the whole project in a consistent, verified state.

## What Changes

- The post-Done project lifecycle verifies every Lean intent proof in the project — active and archived changes that carry `openspec/changes/<change-id>/intent-proof.json` or `proofs/IntentProofs.lean` — not only the ticket's own change, and fails the lifecycle when any project proof fails.
- The lifecycle refreshes the project's `AGENTS.md` by running OpenCode's `/init` command through a session against the ticket's project, then preserves and updates the managed implemented-changes block so existing lifecycle entries survive a rewrite.
- The lifecycle archives the ticket's linked OpenSpec change under implementation (existing behavior preserved) and validates its synced specs as before.
- The lifecycle updates the project's CodeGraph index (`codegraph sync` when `.codegraph/` exists, otherwise `codegraph init --yes`) after archiving and proof verification, failing the lifecycle when the index cannot be updated.
- `LifecycleReport`, its wire DTO, and the ticket drill-down expose the verified proof set and codegraph update state alongside the existing archive, spec, cleanup, guidance, and commit fields.

## Capabilities

### New Capabilities
None.

### Modified Capabilities
- `agent-orchestration`: the project lifecycle finalizer step sequence expands to verify all project Lean proofs, run OpenCode `/init` for AGENTS.md, update CodeGraph, and fail closed when any of these steps fail.
- `ticket-management`: Done lifecycle hygiene covers all project Lean proofs, `/init`-refreshed project guidance, and a current CodeGraph index in addition to archiving the linked change, cleaning debris, and committing.
- `kanban-board`: the lifecycle section in the ticket drill-down shows verified proof change ids and the CodeGraph update state.

## Impact

- `crates/server/src/lifecycle.rs` — extended lifecycle steps, discovery of all project proofs, injectable proof verifier and OpenCode `/init` initializer, and report fields.
- `crates/server/src/bootstrap.rs` — reusable OpenCode `/init` session runner shared with lifecycle.
- `crates/server/src/real.rs` — wires the OpenCode client/model and Lean verifier socket into `SystemProjectLifecycle`.
- `crates/core/src/ticket.rs` — new `LifecycleReport` fields.
- `crates/server/src/dto.rs`, `crates/server/src/state/mapping.rs`, `crates/server/src/app/board.rs` — lifecycle DTO/UI fields.
- `crates/core/src/openspec_fs.rs` — helper enumerating changes carrying Lean proof artifacts (active and dated archives).
- `crates/orchestrator/src/runner.rs` — expose the existing verifier-socket client for reuse.
- `openspec/config.yaml` — record the new lifecycle behavior in the implemented baseline.
- Tests in `crates/server/src/lifecycle.rs`, mapping tests, and core openspec-fs tests.
