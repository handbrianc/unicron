# intent-proof Delta

## ADDED Requirements

### Requirement: Intent proof is labelled as evidence binding, not behavioral proof

The Lean intent proof, its manifest, prompt guidance, API/DTO, documentation,
and dashboard presentation SHALL describe verification as binding claim
metadata (claim id, outcome id, statement), artifact SHA-256 digests, and
recorded suite outcomes together in generated Lean evidence, not as proving
the implementation's runtime behavior or correctness. The verified
`IntentProofResult` SHALL expose a fixed evidence-binding proof kind (defaulting
legacy results to the same kind) and the drill-down SHALL label it as an
evidence-binding proof rather than as behavioral verification. Verifier prompt
guidance SHALL ask for theorems over the generated manifest/evidence bindings
only and SHALL NOT claim that the Lean proof establishes behavioral semantics.

#### Scenario: Drill-down labels proof as evidence binding

- **WHEN** a user opens the drill-down of a ticket carrying a verified Lean
  intent proof
- **THEN** the proof section is labelled as evidence binding (manifest,
  artifact digests, and suite records) and does not present it as a behavioral
  proof of the software

#### Scenario: API result carries evidence-binding proof kind

- **WHEN** a verified or failed intent-proof result is serialized to the ticket
  API
- **THEN** it carries the fixed evidence-binding proof kind, and legacy
  results without the field decode as evidence-binding

#### Scenario: Verifier prompt scopes Lean claims to generated bindings

- **WHEN** the verifier task prompt asks for `intent-proof.json` and
  `proofs/IntentProofs.lean`
- **THEN** it directs theorems to bind the generated claim metadata, artifact
  digests, and suite records only, without claiming behavioral correctness

#### Scenario: Documentation states proof limits

- **WHEN** the project documentation describes intent proof verification
- **THEN** it states that the proof checks evidence/metadata consistency and
  does not prove the behavior of the built software
