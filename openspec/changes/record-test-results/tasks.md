# Tasks

## 1. Core: the results reader

- [x] 1.1 `read_test_results(project_root, change_id) -> Option<TestResults>`
  in `crates/core/src/openspec_fs.rs`: parse
  `openspec/changes/<id>/test-results.json` as the ticket's `TestResults`;
  missing or malformed → `None` (never guess). Unit tests: a valid file
  parses; malformed JSON, a wrong shape, and a missing file → `None`.

## 2. Runner: attach, honest refusal, prompt

- [x] 2.1 Verifier-step attach in `apply_step_outcome`: on a completed
  verifier step with a linked change and a factory root, attach
  `read_test_results` before the advance attempt. Unit tests: a valid file
  attaches; missing/malformed attaches nothing; planner/implementer
  completions never attach.
- [x] 2.2 DoD-refusal mapping: a `GateRefused { DefinitionOfDone }` on a
  completed verifier step records a `Failed` step action with the unmet
  criteria as the summary and applies a failed outcome to the escalation
  engine; the refusal stays recorded on the ticket. Unit tests: the refusal
  lands in the failure history and counts toward a threshold block; passing
  results advance the ticket to `done`.
- [x] 2.3 Verifier prompt: the verifying ask names the surface — run the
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

## 4. Apply discoveries

- [x] 4.1 Reconcile: a refused Definition of Done no longer waits for human
  input (`refused_gate_waits` exempts it, design D6) — the skip was the
  silent stall's driver, and the threshold path needs the loop to keep
  flowing. Unit tests on the predicate.
- [x] 4.2 Drill-down: `TicketDetail.test_results` (wire mirror, design D7)
  and the drill-down section rendering the recorded suites.
- [x] 4.3 The refusal's unmet criteria ride as the failed step's evidence,
  so a threshold block names what the gate found missing (the blocked card's
  evidence list; asserted in the runner and e2e tests).
