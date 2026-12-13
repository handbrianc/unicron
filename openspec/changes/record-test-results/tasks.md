# Tasks

## 1. Core: the results reader

- [ ] 1.1 `read_test_results(project_root, change_id) -> Option<TestResults>`
  in `crates/core/src/openspec_fs.rs`: parse
  `openspec/changes/<id>/test-results.json` as the ticket's `TestResults`;
  missing or malformed → `None` (never guess). Unit tests: a valid file
  parses; malformed JSON, a wrong shape, and a missing file → `None`.

## 2. Runner: attach, honest refusal, prompt

- [ ] 2.1 Verifier-step attach in `apply_step_outcome`: on a completed
  verifier step with a linked change and a factory root, attach
  `read_test_results` before the advance attempt. Unit tests: a valid file
  attaches; missing/malformed attaches nothing; planner/implementer
  completions never attach.
- [ ] 2.2 DoD-refusal mapping: a `GateRefused { DefinitionOfDone }` on a
  completed verifier step records a `Failed` step action with the unmet
  criteria as the summary and applies a failed outcome to the escalation
  engine; the refusal stays recorded on the ticket. Unit tests: the refusal
  lands in the failure history and counts toward a threshold block; passing
  results advance the ticket to `done`.
- [ ] 2.3 Verifier prompt: the verifying ask names the surface — run the
  suites (e2e too when the ticket is dashboard-facing, surfaced in the
  prompt), write `test-results.json` into the linked change directory, then
  `ok`; `failing-tests` on failing suites; `failed` when they cannot run.
  Update the prompt assertions.

## 3. Proof

- [ ] 3.1 Stub + e2e: the stub's verifier writes `test-results.json` before
  its verdict; a variant reports `ok` without the file. The e2e pipeline
  test reaches `done` (board Done column, results on the ticket); the
  no-file variant shows the failed step and the threshold block.
- [ ] 3.2 Live Compose proof on the proof stack: resume the stalled runbook
  ticket (at `verifying`, DoD-refused); the verifier re-runs, records the
  results, the gate passes → `done`. Verify: exactly one new session,
  results attached and visible on the ticket, the board Done column, no
  `Completed` without a real transcript.
- [ ] 3.3 Full gates: `cargo fmt --check`, `cargo clippy --workspace
  --all-targets -- -D warnings`, `cargo test --workspace`, the Playwright
  suite (`cd e2e && npm test`), and `openspec validate --changes --strict`.
