# Tasks: scope-agent-bestpractices

## 1. OpenSpec planning

- [x] 1.1 Create change branch `change/scope-agent-bestpractices` and
  OpenSpec change `2026-12-19-scope-agent-bestpractices`
- [x] 1.2 Write proposal, capability spec deltas, design, and these tasks;
  validate with `openspec validate 2026-12-19-scope-agent-bestpractices --strict`

## 2. Sidecar loader: selection-only library

- [x] 2.1 `crates/config/src/sidecar.rs`: stop reading sidecar root `AGENTS.md`
  and the role-foundations baseline; `SidecarContext` carries only the parsed
  library; remove `load_sidecar_instructions`; index all `src/**/*.md`
  documents including the role-foundations volume
- [x] 2.2 Update exports in `crates/config/src/lib.rs` and sidecar tests:
  root `AGENTS.md` never enters library/catalog; all `src/` docs including
  role foundations are selectable; remote checkout still works
- [x] 2.3 Update library comments/tests if needed so no baseline exclusion
  remains

## 3. Runner: no fixed baseline injection

- [x] 3.1 `crates/orchestrator/src/runner.rs`: remove `RunnerOptions.instructions`
  and the runner's instructions map; task prompt carries only selected pieces,
  ticket context, step ask, and verdict protocol
- [x] 3.2 Tighten selection prompt wording so the agent evaluates relevance to
  its role and ticket; update runner tests for prompt contents and no
  instructions baseline
- [x] 3.3 `crates/server/src/real.rs`: stop passing sidecar instructions into
  runner options

## 4. OpenCode spawn working directory

- [x] 4.1 `crates/config/src/opencode.rs`: spawn `opencode serve` from a
  fresh neutral temp directory; return Unavailable if the directory cannot be
  created
- [x] 4.2 Test that the spawned child's cwd is not the caller's working
  directory and contains no `AGENTS.md`

## 5. Documentation and baseline

- [x] 5.1 Update `README.md` and `openspec/config.yaml` baseline notes:
  all `src/` documents selectable, no AGENTS.md/baseline injection, neutral
  OpenCode spawn directory
- [x] 5.2 Sync specs via archive and update archived change notes if needed

## 6. Verification and archive

- [x] 6.1 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets`,
  hydrate clippy, `cargo test --workspace`, and openspec validation
- [x] 6.2 Archive the change, commit, push, and open a PR
