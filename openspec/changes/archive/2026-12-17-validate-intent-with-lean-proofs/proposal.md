# Proposal

## Why

The Definition of Done currently trusts the verifier's recorded test-results
file as an attestation: it proves only that the verifier claimed the suites
passed, not that the implemented code and test code actually realize the
OpenSpec proposal's stated outcomes. Unicron needs a deterministic,
machine-checked bridge from the proposal's intent to the built and test code
produced for a change, so verification and QA leave a formal proof that the
resulting outcomes meet the intent instead of relying on unchecked prose.

## What Changes

- Add per-change intent proof artifacts: a machine-readable claims manifest
  (`openspec/changes/<id>/intent-proof.json`) and a Lean proof module
  (`openspec/changes/<id>/proofs/IntentProofs.lean`) that formalizes each
  proposal outcome as a claim tied to actual `proposal`, `built_code`, and
  `test_code` artifacts plus required passing test suites.
- Add a deterministic evidence generator in core that computes SHA-256
  digests of the declared files from the ticket's project directory, reads the
  verifier's `test-results.json`, and emits a Lean evidence/claims module
  binding those actual digests and suite results to the manifest's claims.
- Add a Lean checker pipeline: compile the shared `Unicron.Intent` library,
  generated evidence module, authored proof module, and a generated check
  module; verify every claim's outcome id and statement, check the proof
  theorem has the claimed proposition, and reject any proof that depends on a
  forbidden axiom (`sorryAx`, custom axioms) or is unreachable.
- Integrate proof verification into the verifier step and the Definition of
  Done gate: on verifier completion the runner verifies the linked change's
  proof against the ticket's project, attaches the `IntentProofResult` to the
  ticket, clears stale results on failure, and the DoD gate refuses `done`
  until the proof is verified. A refused DoD after a verifier `ok` continues
  to fail the step and escalate through the existing threshold path.
- Update the verifier prompt, stub verifier, demo fixtures, Docker runtime
  (pin and install the Lean toolchain), ticket persistence (new
  `intent_proof` column), wire DTO/drill-down rendering, and tests to exercise
  the full path with real Lean proofs and failure cases.

## Capabilities

### New Capabilities

- `intent-proof`: deterministic generation of evidence from actual change
  artifacts and test results, Lean-based formal verification of proposal
  outcome claims, fail-closed error handling, and the artifact/result
  contracts.

### Modified Capabilities

- `ticket-management`: the Definition of Done now also requires a verified
  Lean intent proof binding the proposal's outcomes to built and test code
  and passing suites; the proof result is a persisted ticket gate input
  visible in the drill-down.
- `agent-orchestration`: on verifier completion the runner verifies the
  linked change's Lean intent proof against the ticket's project, attaches
  the result before the advance attempt, and instructs the verifier to
  produce the proof artifacts so proof outcomes reach the Definition of Done
  gate.

## Impact

- `crates/core`: new intent proof domain module (manifest schema, SHA-256
  evidence generation, Lean checker execution, result types), embedded Lean
  `Unicron.Intent` library source, `Ticket.intent_proof` field and
  persistence migration, DoD gate criterion, OpenSpec artifact reader for the
  manifest/proof entry points.
- `crates/orchestrator`: runner verifier-step proof verification/attach,
  verifier prompt instructions, Lean binary injection option.
- `crates/server`: real-stack Lean binary resolution from
  `UNICRON_LEAN_BIN`, DTO/drill-down rendering of the intent proof result.
- `Dockerfile`: install pinned Lean 4 toolchain (4.37.0) in the runtime
  image.
- `crates/server/examples/stub_opencode.rs` and `e2e/fixtures/compose/`:
  stub verifier writes manifest/proof artifacts and demo fixtures carry
  built/test code evidence.
- Tests: core/runner/server unit and integration tests, real Lean checker
  tests gated on toolchain availability, Playwright full-flow assertions.
- New dependencies: `sha2` and `hex` for deterministic SHA-256 evidence.
