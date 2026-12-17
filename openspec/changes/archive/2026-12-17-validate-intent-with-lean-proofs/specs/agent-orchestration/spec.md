# Spec Delta

## ADDED Requirements

### Requirement: Verifier intent proofs reach the Definition of Done gate

When the verifier completes its step for a ticket linked to an OpenSpec
change and a project root is available, the runner SHALL verify the change's
Lean intent proof against that project's actual artifacts and the recorded
`test-results.json`, attach the resulting `IntentProofResult` to the ticket
before the advance attempt, and clear any stale proof result when the current
verification fails or no project root/link exists. The verifier's step ask
SHALL tell the verifier to produce the claims manifest
(`openspec/changes/<change-id>/intent-proof.json`) and Lean proof module
(`openspec/changes/<change-id>/proofs/IntentProofs.lean`) alongside the
recorded test results.

#### Scenario: Verifier completion verifies and attaches the proof

- **WHEN** the verifier completes with `ok` and the linked change holds a
  valid intent proof manifest, Lean proof module, and passing recorded suites
- **THEN** the runner runs Lean verification against the ticket's project,
  attaches the verified result before the advance attempt, and the ticket
  reaches `done` when the Definition of Done criteria are met

#### Scenario: Failed proof verification refuses and escalates

- **WHEN** the verifier completes with `ok` but the linked change's intent
  proof is missing, malformed, or fails Lean verification
- **THEN** the runner attaches the failed result (or clears a stale one), the
  Definition of Done refuses the advance, the refusal is recorded as a failed
  step, and the failure counts toward the consecutive-failure threshold

#### Scenario: Proof verification follows the ticket's own project

- **WHEN** a stamped ticket runs its verifier step
- **THEN** the intent proof is verified against the ticket's stamped project
  directory, never another project or the boot-time fallback

#### Scenario: Non-verifier steps never produce proof gate inputs

- **WHEN** a planner, implementer, or gatekeeper step completes or fails
- **THEN** the runner does not verify or attach an intent proof result for
  that step
