# Tasks

## 1. Core reader fallback

- [x] 1.1 In `crates/core/src/openspec_fs.rs`, rename `ChangeArtifacts.design` to `current_state_doc: Option<String>` and update its doc comment; in `read_change_artifacts`, prefer `design.md` and fall back to `design-notes.md`, carrying the chosen content. Verify: `cargo check -p unicron-core` compiles; the compiler names every use site to update.
- [x] 1.2 In `apply_change_artifacts`, write the carried current-state doc into the ticket via `write_current_state_doc`. Verify: existing apply test still passes with the renamed field.
- [x] 1.3 Extend the module's tests: a change with `design-notes.md` and no `design.md` yields the notes content as `current_state_doc` and `apply_change_artifacts` writes it into the ticket; a change with both files prefers `design.md`. Verify: `cargo test -p unicron-core openspec_fs` passes.

## 2. Server derivation fallback

- [x] 2.1 In `crates/server/src/state/mod.rs`, `derive_ready_inputs` reads `design.md` and falls back to `design-notes.md` when no `design.md` exists, seeding `current_state_doc` from whichever is found and updating the comment to state the preference order. Verify: `cargo check -p unicron-server` compiles.
- [x] 2.2 Add a server integration test (in `crates/server/tests/link_back.rs` or `api.rs`) proving a ticket created from a change carrying `proposal.md`, `tasks.md`, and `design-notes.md` (no `design.md`) derives current-state documentation at creation, and after human approval advances through the Definition-of-Ready gate to `implementing`. Verify: the new test passes; also assert `design.md` is preferred when both files exist if practical.

## 3. Planner contract names design.md

- [x] 3.1 In `crates/orchestrator/src/runner.rs`, update the idea planner `step_ask` write-target wording to name `design.md` for current-state documentation alongside `tasks.md`. Add/extend the prompt test assertion that `design.md` appears. Verify: `cargo test -p unicron-orchestrator the_planner_prompt` passes.
- [x] 3.2 In `crates/config/src/agents.rs`, update the planner agent definition to name `design.md` for the current-state documentation deliverable. Extend the planner definition test to assert `design.md` appears. Verify: `cargo test -p unicron-config` passes.

## 4. Validation and lifecycle

- [x] 4.1 Run `cargo fmt --check`, `cargo clippy --workspace --all-targets`, and `cargo test --workspace` from the change worktree; record any pre-existing warnings/skips separately. Verify: every gate is green (or its pre-existing condition documented).
- [x] 4.2 `openspec validate dor-current-state-design-docs` passes before implementation; after implementation, tick these tasks, run `openspec archive dor-current-state-design-docs` (syncing the `ticket-management` spec delta), and verify `openspec validate --all` and `--archived` when supported. Verify: exit 0 with the change archived under `openspec/changes/archive/2026-12-16-dor-current-state-design-docs/`.
- [x] 4.3 Commit the change on the branch/worktree created for it (never on `main`), push, and open a reviewed pull request against `main` whose description links `dor-current-state-design-docs`. Verify: the PR is open with the branch commits and the change archived in the diff.
