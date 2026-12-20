# Proposal

## Why

A ticket in verification failed the Definition of Done with `proof module
openspec/changes/create-helloworld-greeting/proofs/IntentProofs.lean is
missing or unreadable` even though the verifier had written the change's
`intent-proof.json` and `test-results.json`. The verifier task prompt told the
agent to write `proofs/IntentProofs.lean` without spelling out the complete
project-relative target for every proof artifact, and a retry after a refused
Definition of Done did not tell the verifier what had failed last time. The
agent could therefore omit or misplace the proof module on every attempt until
the consecutive-failure threshold blocked the ticket.

Unicron's fail-closed proof check is correct: a missing proof module must
refuse the Definition of Done. The defect is the handoff to the verifier —
ambiguous artifact paths and no failure feedback on retry.

## What Changes

- Name the exact project-relative paths for all three verifier artifacts in
  the task prompt (`openspec/changes/<change-id>/test-results.json`,
  `intent-proof.json`, and `proofs/IntentProofs.lean`), and state that a
  missing or misplaced file fails verification.
- When a verifier step retries for a ticket in `verifying`, include the most
  recent recorded failure summary in the task prompt so the agent can correct
  the missing or invalid artifact instead of repeating the same mistake.
- Keep proof verification fail-closed and unchanged; add prompt tests for the
  exact paths and the retry failure context.
- Update the agent-orchestration spec, README baseline note if needed, and
  `openspec/config.yaml` baseline notes.

## Capabilities

### New Capabilities

### Modified Capabilities

- `agent-orchestration`: the verifier step prompt names exact proof-artifact
  paths and verifier retries carry the previous failure summary.

## Impact

- `crates/orchestrator/src/runner.rs`: verifier prompt paths, retry failure
  context, prompt unit tests.
- `openspec/specs/agent-orchestration/spec.md`, `openspec/config.yaml`,
  `README.md`.
