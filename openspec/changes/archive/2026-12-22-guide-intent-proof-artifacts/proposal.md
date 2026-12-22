# Proposal

## Why

The latest HelloWorld run needed three verifier attempts because the
Definition of Done refused two verifier-produced Lean intent proofs:

- The first verifier stored namespace-qualified theorem names
  (`UnicronProofs.claim_HW_1`) in `intent-proof.json`; the manifest validator
  accepts only a bare Lean identifier, so both the schema error and the
  namespace-qualified prompt wording were easy to misread.
- After fixing the names, Lean rejected `claim_HW_2`'s `by decide` proof with
  `maximum recursion depth has been reached`. Adding
  `set_option maxRecDepth 100000` made the proof verify.

Both failures were avoidable proof-artifact guidance problems, not
implementation or test failures, and each retry repeated a fresh verifier
session's selection and test work.

## What Changes

- **Verifier prompt theorem-name guidance**: state that each claim's `theorem`
  field in `intent-proof.json` holds only the bare Lean identifier declared
  inside `namespace UnicronProofs` (for example `claim_demo_outcome`, never
  `UnicronProofs.claim_demo_outcome`), with the allowed identifier shape.
- **Verifier prompt recursion-depth guidance**: direct the verifier to set
  `set_option maxRecDepth 100000` in `proofs/IntentProofs.lean` after the
  imports and before `namespace UnicronProofs`, explaining that `by decide`
  over long statements/evidence can exceed Lean's default recursion depth.
- **Actionable manifest validation error**: when the manifest theorem field is
  not a bare Lean identifier, name the expected bare form and namespace rule
  in the failure reason while keeping validation strict (no implicit prefix
  normalization).
- **Tests and documentation**: assert the new verifier prompt wording and the
  validator's guidance; update README and OpenSpec baseline notes.

Out of scope: changing Lean proof rules, axioms, gates, test-results formats,
verifier retry/session architecture, adding a verifier self-check command, or
adding container utilities.

## Capabilities

### New Capabilities

### Modified Capabilities

- `agent-orchestration`: the verifier task prompt now specifies the bare
  theorem-name contract and Lean recursion-depth guidance for intent-proof
  artifacts.
- `intent-proof`: the manifest requirement now defines a valid theorem name as
  a bare Lean identifier inside namespace `UnicronProofs`, and invalid
  theorem-name failures name the expected bare form.

## Impact

- `crates/orchestrator/src/runner.rs`: verifier prompt guidance and prompt
  tests.
- `crates/core/src/intent_proof.rs`: manifest validation error reason, test
  assertions, and proof fixture shape.
- `README.md` and `openspec/config.yaml`: documented verifier proof-artifact
  guidance and baseline notes.
- No dependency, schema, gate, proof-format, or configuration changes.
