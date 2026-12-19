# Design

## Context

The runner's verifier prompt currently tells the agent to write
`test-results.json` and `intent-proof.json` "into the OpenSpec change
directory" and `proofs/IntentProofs.lean` without prefixing it with that
directory. The ticket details show only `OpenSpec change: <change-id>`. A
verifier that writes the proof module relative to the project root (or omits
it) leaves a valid manifest and recorded results with no module at the exact
path `verify_intent_proof` reads. The Definition of Done then refuses the
advance, and a fresh verifier session on retry receives the same prompt with
no hint about the previous refusal.

## Decisions

### D1 — Exact artifact paths in the verifier task prompt

When the ticket is linked to a change, the verifier instruction names the
full project-relative paths:

- `openspec/changes/<change-id>/test-results.json`
- `openspec/changes/<change-id>/intent-proof.json`
- `openspec/changes/<change-id>/proofs/IntentProofs.lean`

It also states that all three files must exist at those exact paths and that a
missing or misplaced file fails verification. When no change id is linked,
the prompt falls back to the existing change-directory wording.

### D2 — Previous failure summary on verifier retries

`build_prompt_with_sections` includes `ticket.failure_history.last()` as a
"Previous verification attempt failed" section only when the role is the
verifier and the ticket status is `verifying`. The failure summary already
carries the Definition of Done refusal with its named unmet criteria (for
example the missing proof module), so retries can correct the specific error.
Other roles and tickets outside verification keep their existing prompts.

### D3 — Verification stays fail-closed

`verify_intent_proof` continues to require the proof module at the exact path
and to report the named missing-file error. No path fallback or proof-file
generation is added by unicron: authored Lean proofs remain the verifier's
responsibility, and the runner only makes the handoff unambiguous and
feedback-driven.
