# Tasks

## 1. Runner-side derivation accepts tasks.md

- [x] 1.1 In `crates/core/src/openspec_fs.rs`, rename `ChangeArtifacts.checklist_lines` to `breakdown: Option<(String, usize)>`; in `read_change_artifacts`, read `checklist.md` and fall back to `tasks.md`, carrying the file name actually read. Verify: `cargo build -p unicron-core` compiles; the compiler names every use site to update.
- [x] 1.2 In `apply_change_artifacts`, record atomicity from `breakdown` with the rationale `the change's <name> is present (<lines> lines of task breakdown)` — byte-identical wording to the server's `derive_ready_inputs`. Verify: the existing checklist test still passes with the updated rationale assertion.

## 2. Tests

- [x] 2.1 Extend the module's tests: a change with `tasks.md` and no `checklist.md` yields `breakdown = Some(("tasks.md", N))` and `apply_change_artifacts` records an atomic verdict whose rationale names `tasks.md`; a change with both files prefers `checklist.md`. Verify: `cargo test -p unicron-core openspec_fs` passes.
- [x] 2.2 Update the two existing assertions that reference `checklist_lines` / the checklist rationale. Verify: `cargo test -p unicron-core` passes with no stale field references.

## 3. Validation

- [x] 3.1 `cargo fmt` and `cargo clippy -p unicron-core` are clean. Verify: no output beyond warnings that predate the change.
- [x] 3.2 `openspec validate dor-atomicity-tasks-md` passes. Verify: exit 0.
- [x] 3.3 End-to-end: the recreated test ticket (created against change id `create-hello-world-in-java-2`, proposal on disk) reached the Definition-of-Ready gate with the atomicity verdict already recorded at creation (the create path already accepted `tasks.md`), was approved and resumed, and advanced to implementing — `ticket_events` shows `gate_approved` after resume, no `gate_failed` naming the atomicity criterion. Verify: ticket 01a2778a's event log at 2026-12-15 02:43 UTC. The runner path itself is covered by the new unit tests; it reaches the running deployment on the next image rebuild (design: Migration Plan).
