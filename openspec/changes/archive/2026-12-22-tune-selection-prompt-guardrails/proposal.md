# Proposal

## Why

A fresh HelloWorld proof run on `trim-selection-prompt-overhead` exposed two
prompt-level defects that cost more than the compact catalog saved:

- The new operating rule "use at most one OpenSpec workflow guide (skill or
  command) for your step" led the implementer to load the
  `openspec-apply-change` skill (about 10.6k output characters) and follow its
  per-task cadence, producing many small model calls and a failed first
  implementer attempt. That first attempt processed ~577k tokens (more than
  double the prior successful implementer's ~244k) before the retry.
- The verdict instruction shows examples wrapped in Markdown backticks, and
  the implementer wrote its final verdict as `` `unicron-verdict: ok` ``.
  The strict line-prefix parser rejected it as "the final assistant message
  has no verdict line", forcing the retry.

These costs recur on every ticket and are avoidable without touching gates,
tests, proof verification, or the selection/budget mechanics.

## What Changes

- **Redundant-reading rule wording**: replace the "use at most one OpenSpec
  workflow guide" phrasing with a rule to rely on the ticket context and
  change artifacts already in the session, not load workflow-guide skills or
  explore CLI help unless a required step is unclear, prefer
  `openspec instructions` when CLI guidance is needed, and bound long file or
  shell output.
- **Verdict line plainness and parsing tolerance**: direct agents to write the
  verdict as a plain final line without backticks or code fences, and teach
  the verdict parser to accept a verdict line wrapped in one matching pair of
  inline-code backticks (still failing missing or unrecognized verdicts).
- **Documentation**: update README and OpenSpec configuration baseline notes
  to describe the revised rule and verdict handling.

Out of scope: changing gate criteria, verdict grammar, test-results or proof
formats, selection/budget defaults, or adding model/config defaults; operator
tuning (selection model and piece budget) remains deployment configuration.

## Capabilities

### New Capabilities

### Modified Capabilities

- `agent-orchestration`: the operating-rules requirement now avoids
  inducing workflow-guide skill reads, and the verdict requirement now
  defines plain-line formatting and accepts a matching inline-code backtick
  wrapper while still rejecting missing or unrecognized verdicts.

## Impact

- `crates/orchestrator/src/runner.rs`: operating rule wording, verdict
  instruction wording, parser tolerance, module docs, and prompt/verdict
  tests.
- `README.md` and `openspec/config.yaml`: documented behavior and baseline
  notes.
- No dependency, schema, gate, proof, or test-results changes.
