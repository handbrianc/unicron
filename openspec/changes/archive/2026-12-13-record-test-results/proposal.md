# Proposal

## Why

The Definition of Done gate refuses `verifying → done` unless the ticket
carries recorded test results, but nothing in the shipped product can record
them: every `attach_test_results` caller is test code, and no CLI command,
server endpoint, or domain event carries results. Every ticket therefore
stops at `verifying` — the verifier reports `ok`, the gate refuses with named
criteria, and the refusal waits silently. Found live on 2026-12-13: the
honest-step-completion proof ticket completed planner → gatekeeper →
implementer → verifier, then stalled before `done` with the refusal recorded
("unit test results are recorded", "integration test results are recorded").

## What Changes

- The verifier records the suite results it observed into the change
  directory as `test-results.json`, in the ticket's `TestResults` shape
  (unit / integration / e2e suites with `passed` + `summary`).
- The runner attaches those results to the ticket before the advance attempt
  — the same completion flow that attaches the planner's draft
  (honest-step-completion D5) — so the DoD gate evaluates recorded results
  and `verifying → done` becomes reachable on the shipped flow.
- A DoD refusal after a verifier `ok` records a failed step with the gate's
  unmet criteria instead of stalling silently: the escalation engine sees it,
  the consecutive-failure threshold applies, and the board shows the failure.
- The verifier's prompt names the surface: run the suites, write
  `test-results.json` into the linked change directory, then report `ok`
  (or `failing-tests` / `failed`).

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `agent-orchestration`: two added requirements — verification results reach
  the DoD gate (the runner attaches the verifier's results file before the
  advance attempt), and a refused DoD after a verifier's `ok` fails the step
  (escalation input; no silent stall).

## Impact

- `crates/core/src/openspec_fs.rs` — new results reader (serde parse of the
  ticket's `TestResults`).
- `crates/orchestrator/src/runner.rs` — verifier-step attach, the
  DoD-refusal → failed-step mapping (the unmet criteria ride as the
  failure's evidence, so a threshold block names them), the verifier prompt.
- `crates/server/src/real.rs` — the reconcile loop re-derives a refused DoD
  (design D6): the escalation engine bounds the retries; every other refused
  gate still waits for human input.
- `crates/server/src/dto.rs` + `crates/server/src/state/` — the drill-down
  carries `test_results` (read-only wire mirror, design D7).
- `crates/server/src/app/board.rs` — the drill-down renders the recorded
  suites.
- `crates/server/examples/stub_opencode.rs` — the stub's verifier writes the
  results file into its session's factory directory; a ticket titled
  `(no recorded results)` omits it for the failure path.
- e2e suite — the pipeline test extended to reach `done`; a new variant walks
  the refusal to the threshold block.
- No API/CLI mutation surface; no migration (`test_results` is already a
  persisted ticket column, `crates/core/src/pg/ticket_repo.rs`).
- Trust: the results are the verifier's attestation, at the same trust level
  as its verdict; the file is auditable in the factory repo and the runner
  never inflates it (malformed → attach nothing).
