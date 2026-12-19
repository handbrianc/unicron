# Tasks: task-scoped-bestpractices-sections

## 1. OpenSpec planning

- [x] 1.1 Create change branch `change/task-scoped-bestpractices-sections` and
  OpenSpec change `2026-12-18-task-scoped-bestpractices-sections`
- [x] 1.2 Write proposal, capability spec deltas, design, and these tasks;
  validate with `openspec validate 2026-12-18-task-scoped-bestpractices-sections --strict`

## 2. Config: sidecar section library

- [x] 2.1 Add `crates/config/src/library.rs`: Markdown section parser
  (levels 1-2, fenced-code aware, stable ids, hierarchical text), catalog
  rendering, and `resolve` (order-preserving, dedupe, ancestor subsumption)
- [x] 2.2 Add `load_sidecar` returning baseline instructions plus the parsed
  library from `src/**/*.md` (excluding `vol-22-role-foundations.md`), keep
  `load_sidecar_instructions` as a wrapper, and export the new types from
  `crates/config/src/lib.rs`
- [x] 2.3 Add config crate tests: parser hierarchy/fences/ids/catalog/resolve,
  loader includes sections from the sidecar, wrapper behavior unchanged

## 3. Orchestrator: agent-driven section selection

- [x] 3.1 Add `SECTIONS_PREFIX`, `parse_section_selection`, and
  `build_selection_prompt` in `crates/orchestrator/src/runner.rs` (reuse
  ticket context helpers; marker line parsing with `none` support and
  idle-error detection)
- [x] 3.2 Add `RunnerOptions.library: Option<Arc<SidecarLibrary>>` and run the
  two-phase step in `RoleRunner::run_step`: selection prompt, parse ids,
  resolve sections, inject selected sections into the task prompt, then send
  task prompt and parse verdict; skip selection when library absent/empty
- [x] 3.3 Add runner tests: selection prompt carries catalog and ticket task;
  task prompt contains selected section text; `none` works; missing marker
  fails the step; unknown/ancestor ids resolve correctly; no library keeps
  single-prompt behavior

## 4. Server wiring, stub, and docs

- [x] 4.1 `crates/server/src/real.rs`: use `load_sidecar` and pass
  `RunnerOptions.library`
- [x] 4.2 `crates/server/examples/stub_opencode.rs`: answer the selection
  prompt with `unicron-sections: none` without consuming implementer
  attempts or running verifier side effects
- [x] 4.3 Update `openspec/config.yaml` implemented-baseline note and README
  bestpractices description

## 5. Verification and archive

- [x] 5.1 `cargo fmt --check`, `cargo clippy --workspace --all-targets`,
  `cargo clippy -p unicron-server --no-default-features --features hydrate --lib`
- [x] 5.2 `cargo test --workspace` green (integration tests skip without
  Postgres/NATS)
- [x] 5.3 Sync specs into `openspec/specs/`, archive the change, commit on
  the branch, and open a PR linking the proposal
