# Spec Delta

## MODIFIED Requirements

### Requirement: Verifier intent proofs reach the Definition of Done gate

When the verifier completes its step for a ticket linked to an OpenSpec
change and a project root is available, the runner SHALL verify the change's
Lean intent proof against that project's actual artifacts and the recorded
`test-results.json`, attach the resulting `IntentProofResult` to the ticket
before the advance attempt, and clear any stale proof result when the current
verification fails or no project root/link exists. The verifier's step ask
SHALL name the exact project-relative targets — `test-results.json`,
`intent-proof.json`, and `proofs/IntentProofs.lean` under
`openspec/changes/<change-id>/` — and state that a missing or misplaced file
fails verification.

#### Scenario: Verifier prompt names the exact artifact paths

- **WHEN** the verifier task prompt is built for a ticket linked to change
  `<change-id>`
- **THEN** it names `openspec/changes/<change-id>/test-results.json`,
  `openspec/changes/<change-id>/intent-proof.json`, and
  `openspec/changes/<change-id>/proofs/IntentProofs.lean`, and says a missing
  or misplaced file fails verification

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

## ADDED Requirements

### Requirement: Verifier retries carry the previous failure

When a verifier task prompt is built for a ticket in `verifying` after an
earlier failed attempt, it SHALL include the most recent recorded failure
summary so the agent can correct the missing or invalid artifact. Only
verifier task prompts in `verifying` carry this failure context.

#### Scenario: Retry prompt includes the prior gate refusal

- **WHEN** a verifier step retries after the Definition of Done refused the
  advance (for example because the proof module was missing)
- **THEN** the verifier task prompt includes the previous failure summary
  naming the refused criterion, and the agent can correct the artifact path

#### Scenario: Other roles do not receive verifier failure context

- **WHEN** an implementer, planner, or gatekeeper prompt is built for the
  same ticket
- **THEN** it does not include the verifier retry failure section
