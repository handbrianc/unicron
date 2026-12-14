# Design

## Context

See proposal.md — Why. Code facts (observed at `10ff8a7`):

- The DoD gate (`check_definition_of_done`, `crates/core/src/gate.rs`)
  requires recorded, passing unit + integration suites — e2e additionally
  when `dashboard_facing` — from `ticket.test_results`.
- `TestResults`/`SuiteResult` (`crates/core/src/ticket.rs`) already derive
  `Serialize`/`Deserialize`; `test_results` is a persisted ticket column
  (`crates/core/src/pg/ticket_repo.rs`).
- The verifier's step ask already instructs "Run the test suites, record the
  results, and report pass/fail with evidence" (`step_ask`,
  `crates/orchestrator/src/runner.rs`) — no surface is defined for "record".
- On a completed step the runner attaches the planner's draft from disk
  (`read_change_artifacts`/`apply_change_artifacts`,
  `crates/core/src/openspec_fs.rs`) and then attempts the advance; a gate
  refusal is only a `debug!` log — the step stays completed and nothing
  re-triggers. That is the live stall.
- The escalation engine turns failed outcomes into threshold blocks
  (`engine.apply`).

## Goals / Non-Goals

**Goals:**

- `verifying → done` is reachable on the shipped flow: the verifier's
  recorded results reach the gate on the same completion flow that records
  the verdict.
- A refused DoD after a verifier `ok` is visible on the board and escalates
  through the existing threshold — no silent stall.
- No new API/CLI/event surface.

**Non-Goals:**

- No human/CLI/API path to record results (the verifier is the gate's
  witness; add one later if a need appears).
- No change to the DoD gate's semantics or criteria.
- No transcript scraping for suite output.

## Decisions

**D1 — The results surface is a file in the change directory.** The verifier
writes `openspec/changes/<change-id>/test-results.json`, serde-identical to
the ticket's `TestResults` (`{"unit": {"passed": …, "summary": …,
"output_ref": …}, "integration": …, "e2e": …}`). Rationale: the verifier is
already told to record results; a file is auditable in the factory repo and
committable with the change (the live proof's verifier already committed
change artifacts); it re-derives after restarts; and it reuses the
attach-from-disk pattern (honest-step-completion D5) instead of adding a
server endpoint, a CLI command, or transcript parsing. Alternatives
rejected: a `unicron ticket record-results` CLI + endpoint (new surface, no
second caller), parsing the transcript for suite output (fragile).

**D2 — The runner attaches results only on verifier completions, from the
ticket's change link.** In the existing attach block of
`apply_step_outcome`, when the completed step's role is the verifier, the
ticket links a change, and a factory root is configured: read
`test-results.json` (new core reader) and `attach_test_results` before the
advance. The link comes from the ticket (`ticket.openspec`), not the
verdict — the planner owns verdict-carried ids (honest-step-completion D5).
A missing or malformed file attaches nothing (the reader never guesses;
serde parse of the exact `TestResults` type). Non-verifier completions never
attach results — a planner or implementer step must not set gate inputs
from a file it did not produce.

**D3 — A DoD refusal after a verifier's `ok` records a failed step.** In the
advance block, when the advance to `done` is refused with
`GateRefused { gate: DefinitionOfDone, .. }` on a completed verifier step:
record a step action `Failed` with the unmet criteria as the summary and
apply a failed outcome to the escalation engine (the run action stays
`Succeeded` — the run did complete with `ok`; the refused gate is the failed
step). The refusal stays recorded on the ticket. Rationale: without this the
ticket stalls invisibly (observed live 2026-12-13); with it the failure is
on the board, counts toward the threshold, and blocks for a human after
repetition — the same visibility honest-step-completion gave errored runs.
Alternative rejected: pre-validating the gate inputs in the runner before
the advance (duplicates the gate's logic; the gate stays the single
decider).

**D4 — The prompt names the surface and the honesty rules.** The verifying
step ask gains: run the unit and integration suites (plus browser e2e when
the ticket is dashboard-facing — `build_prompt` gains the flag), write
`test-results.json` into the linked change directory, then report `ok`;
report `failing-tests: <summary>` when suites fail; `failed: <summary>` when
the suites cannot be run. The gatekeeper-prompt fix (honest-step-completion)
showed prompt precision is load-bearing.

**D5 — Docs-only corner.** A change with nothing to test still records both
required suites, with honest summaries naming applicability (e.g.
`passed: true, summary: "no code changed; no unit suites apply"`). The gate
reads `passed`; the summary is the audit surface. Teaching the gate "not
applicable" is out of scope (non-goal) and can follow if the corner bites.

**D6 — A refused Definition of Done never waits for human input in the
reconcile loop** (added during apply: the threshold path needs a driver).
The loop skipped any ticket whose next gate was refused and unmet — that
skip WAS the silent stall: after the refusal nothing re-triggered the
verifier, so the failure could never repeat and the threshold could never
block. Since D3 makes the refusal a failed step, the loop now re-derives
the trigger for a refused DoD (`refused_gate_waits` exempts
`DefinitionOfDone`): the verifier re-runs, and the escalation engine bounds
the retries at the threshold — blocked for a human, resumable, after which a
passing run reaches `done`. The exemption also un-stalls tickets refused
before this change (they carry a bare refusal with no failed step). Every
other refused gate still waits. Cost: at most `threshold + 1` verifier
re-runs per stall, the same profile as implementer failures.

**D7 — The drill-down carries the recorded results.** `TicketDetail` gains
`test_results` (a wire mirror of the domain type) and the drill-down renders
the recorded suites — the human auditing a `done` ticket sees what the gate
consumed without leaving the board. Read-only; no mutation surface (still a
non-goal).

## Risks / Trade-offs

- **Trust:** the results are the verifier's attestation — the same trust the
  verdict already carries. The file is auditable (committed with the change)
  and the runner never inflates it.
- **Schema drift:** the file parses as the exact `TestResults` type; a
  drifted shape is a malformed file → nothing attached → refusal (visible),
  never a wrong attach.
- **Two actions in the audit:** a refused DoD shows the verifier's
  `Succeeded` run action and the runner's `Failed` step action —
  intentional: the run and the step's outcome are distinct facts.
- **Stubs must keep up:** the e2e stub's verifier must write the file or
  every stub e2e stalls at verifying; the no-file variant covers the failure
  path.

## Open Questions

(none — D5's docs-only corner is recorded as a decision; revisit if it
bites in the live proof.)
