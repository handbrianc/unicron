# Proposal: honest-step-completion

## Why

The planner-model-config live proof (2026-12-11/12) exposed two defects in
how a step's outcome is recorded and used:

1. **Errored runs count as success.** During the proof, every model run hit
   the free tier's usage limit (`provider.free-limit`, 429): the run ended
   in error, the transcript held an assistant message with no verdict line
   (or none at all), and `parse_verdict` fell back to `Verdict::Completed`.
   The pipeline then advanced on work that never happened — gatekeeper,
   implementer, and verifier all "completed" without producing anything,
   and the escalation engine's consecutive-failure counter never saw a
   failure.
2. **A raw-idea ticket can never advance.** The proposal gate reads the
   change link snapshotted on the ticket at create, and nothing — runner,
   server, CLI, or board — attaches a change drafted after create. The
   planner drafts `openspec/changes/<id>/` into the factory repo, the
   verdict is `Completed`, the advance attempt is refused on the missing
   link, and the ticket stays `idea` forever (observed live: the draft
   landed, the refusal was recorded, the ticket stayed put).

Both are defects of the step-completion contract, not of the model
configuration; the shipped default model works (a re-run after the limit
reset produced a full draft in ~2 minutes).

## What Changes

- A step's verdict reflects the run's real outcome: a run that ended in
  error, a transcript with no assistant message, or an assistant message
  without a verdict line is recorded as a **failed** step — never
  completed — so the escalation engine counts it and blocks at the
  configured threshold.
- The completion wait surfaces the run's terminal outcome (including the
  error) to the runner, instead of leaving the runner to infer it from a
  possibly lossy transcript.
- On planner completion the runner attaches the drafted change to the
  ticket — sets the change link and re-derives the gate inputs — before
  the advance attempt, so a raw-idea ticket advances off `idea` on the
  same completion flow instead of being refused forever.
- The change id comes from the planner's verdict line; when the verdict
  carries no id, the runner falls back to the change directory newly
  created under the factory's `openspec/changes/` during the step (exact-
  one rule). When no draft can be located, the link stays unset and the
  advance is refused as today.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `agent-orchestration` — adds the requirement that a step's verdict
  reflects the run's outcome (errored, empty, or marker-less runs fail the
  step), and the requirement that the planner's draft links to its ticket
  (attach before the advance attempt, verdict-line id with a
  directory-diff fallback).

## Impact

- `crates/orchestrator/src/gateway.rs`: the completion wait's result
  carries the terminal outcome and error.
- `crates/orchestrator/src/runner.rs`: verdict mapping (error/empty/no-
  marker → `Failed`), change-id parsing from the verdict line, the
  directory-diff fallback, and the attach call before the advance attempt;
  the planner prompt documents the verdict format with the change id.
- `crates/server`: a mutation that sets the ticket's change link and
  re-derives the gate inputs (reusing the create-with-change derivation so
  gate inputs are identical), reachable from the runner.
- `crates/server/examples/stub_opencode.rs`: transcripts carry verdict
  lines (the current e2e flow may rely on the lenient fallback), plus a
  route variant that serves an errored run for tests.
- No database schema change: the ticket's change link column exists.
- Out of scope: retrying errored runs inside a step (the escalation engine
  already handles repeated failures); attaching changes drafted by humans
  or other roles (only the planner's draft is auto-linked); changing any
  gate criteria.
