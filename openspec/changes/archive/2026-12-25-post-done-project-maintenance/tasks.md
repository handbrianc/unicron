# Tasks

## 1. Core reporting and proof discovery

- [x] 1.1 Add `proofs_verified: Vec<String>` and `codegraph_updated: bool` to `LifecycleReport` (serde defaults, initialized in `completed`/`failed`) and verify `cargo test -p unicron-core` passes
- [x] 1.2 Add a core `openspec_fs` helper that discovers sorted active and dated archived change ids carrying `intent-proof.json` or `proofs/IntentProofs.lean`, plus unit tests covering active, archived, proofless, malformed archive names, and invalid ids; verify with `cargo test -p unicron-core`
- [x] 1.3 Expose the runner's verifier-socket client as a public function without changing its protocol and verify `cargo test -p unicron-orchestrator --lib` passes

## 2. Lifecycle execution steps

- [x] 2.1 Factor the bootstrap OpenCode `/init` session flow into a shared helper used by bootstrap and lifecycle, keeping bootstrap behavior and tests passing (`cargo test -p unicron-server bootstrap::tests`)
- [x] 2.2 Extend `SystemProjectLifecycle` with injectable OpenCode `/init` guidance, project proof verifier, and `codegraph` binary seams; wire production construction in `real.rs` with the OpenCode client/default model and `UNICRON_LEAN_VERIFIER_SOCKET`, and verify `cargo check -p unicron-server`
- [x] 2.3 Implement lifecycle all-proof verification (run every discovered proof sequentially, collect failures, list verified ids, fail closed naming every failed change) with unit tests for success, partial failure, archived proofs, no proofs, and unavailable verifier; verify with `cargo test -p unicron-server lifecycle::tests`
- [x] 2.4 Implement lifecycle CodeGraph index refresh (`codegraph sync`, or `codegraph init --yes` when `.codegraph/` is absent) and fail-closed handling with tests for success, missing index fallback, and command failure; verify with `cargo test -p unicron-server lifecycle::tests`
- [x] 2.5 Replace direct guidance-only refresh with OpenCode `/init` plus managed lifecycle block preservation/merge, and test `/init` invocation, block preservation, missing `AGENTS.md` failure, and idempotent second run; verify with `cargo test -p unicron-server lifecycle::tests`
- [x] 2.6 Ensure archive-under-implementation behavior and single-commit flow still pass existing lifecycle tests alongside the new steps; verify with `cargo test -p unicron-server lifecycle::tests`

## 3. Wire surface and UI

- [x] 3.1 Mirror `proofs_verified` and `codegraph_updated` in `LifecycleDto` and `state::mapping::lifecycle`, and update mapping tests; verify with `cargo test -p unicron-server state::mapping::tests`
- [x] 3.2 Render verified proof change ids and CodeGraph update state in the board lifecycle section; verify with `cargo clippy -p unicron-server --all-targets -- -D warnings`

## 4. Documentation and integration checks

- [x] 4.1 Update `openspec/config.yaml` implemented baseline with the new post-Done lifecycle behavior and `README.md` lifecycle description if present; verify no stale lifecycle wording remains (`grep -n "lifecycle" README.md`)
- [x] 4.2 Run formatting, workspace clippy, and the full test suite (`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, hydrate clippy for `unicron-server`, and `openspec validate --strict post-done-project-maintenance`)
