# Design

## Context

The proof run of `trim-selection-prompt-overhead` recorded planner and
gatekeeper token reductions, but its first implementer attempt loaded
`openspec-apply-change` and then failed on a backtick-wrapped verdict line.
The model's reasoning explicitly cited the new rule ("They say avoid redundant
reading, use at most one OpenSpec workflow guide skill or command. We should
load skill likely openspec-apply-change."). The final message ended with
`` `unicron-verdict: ok` ``, which `parse_verdict` skips because it requires a
line whose trimmed text starts with `unicron-verdict:`.

## Goals / Non-Goals

**Goals:**
- Stop prompting agents to load workflow-guide skills when the ticket context
  and change artifacts already cover the step.
- Keep the verdict contract machine-readable while tolerating harmless
  inline-code wrapping of the verdict line.
- Preserve every gate, proof-verification, test-results, and selection/budget
  semantic unchanged.

**Non-Goals:**
- Do not relax verdict recognition to prose or arbitrary markup; only a
  matching pair of inline-code backticks around the verdict line is accepted.
- Do not change selection prompts, piece budgets, selection models, gate
  criteria, or verification artifacts.
- Do not make operator tuning values repo defaults.

## Decisions

### D1 — Rephrase the redundant-reading rule

Replace the existing bullet with:
"Avoid redundant reading: rely on the ticket context and change artifacts
already in this session; do not open OpenSpec skill or command guides or
explore CLI help unless a required step is otherwise unclear, prefer
`openspec instructions` when CLI guidance is needed, and bound long file or
shell output."

Alternative considered: remove the rule. Keeping it preserves the intent from
`trim-selection-prompt-overhead` while removing the phrase that motivated the
skill load. Prompt tests assert the new wording for every role with and
without context reuse.

### D2 — Plain verdict instruction and inline-code tolerance

Append to the verdict protocol: "Write the verdict on its own final plain
line with no backticks, code fences, or surrounding markup."

In `runner.rs`, add a small helper that strips one matching pair of backticks
from a trimmed line (and trims again), use it when locating the last verdict
line, and make `parse_verdict_line` parse the normalized line. This accepts
`unicron-verdict: ok` wrapped as `` `unicron-verdict: ok` `` while still
requiring the `unicron-verdict:` prefix and a recognized marker; unrecognized
markers and absent lines remain failures.

Alternative considered: parser-only tolerance or prompt-only wording. Both
help, but prompt-only depends on model compliance across runs; parser-only
leaves the misleading backticked prompt examples. Doing both is low-risk and
covered by tests.

## Risks / Trade-offs

- Accepting inline-code backticks slightly widens accepted formatting; it
  cannot turn a non-verdict message into a success because the line still
  must carry a recognized `unicron-verdict:` marker.
- Wording changes alter prompts again; the proof run will confirm gates,
  tests, proof verification, and token behavior.

## Migration

No schema or storage migration. Existing tests gain assertions for the new
wording and backtick-wrapped verdict acceptance. Operator tuning (selection
model and budget) is configured outside this change.
