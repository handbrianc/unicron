# Spec Delta

## ADDED Requirements

### Requirement: Verifier prompt guides intent-proof manifest and Lean proof shape

Every verifier task prompt in `verifying` SHALL direct the agent to store only
each claim's bare Lean theorem identifier in `intent-proof.json` (the name
declared inside namespace `UnicronProofs`, without a `UnicronProofs.` prefix
or dotted qualification) and to include `set_option maxRecDepth 100000` in
`proofs/IntentProofs.lean` after the imports and before
`namespace UnicronProofs`, because `by decide` over long statements and
generated evidence can exceed Lean's default recursion depth. The prompt
SHALL state that the manifest `theorem` field and the authored Lean theorem
name must match.

#### Scenario: Verifier prompt specifies bare theorem names

- **WHEN** the verifier task prompt is built for a ticket in `verifying`
- **THEN** it states that the manifest theorem field is a bare Lean identifier
  declared inside namespace `UnicronProofs`, gives a concrete bare example,
  and says not to qualify it with `UnicronProofs.`

#### Scenario: Verifier prompt directs maxRecDepth option

- **WHEN** the verifier task prompt is built for a ticket in `verifying`
- **THEN** it directs the agent to set `set_option maxRecDepth 100000` in
  `proofs/IntentProofs.lean` after the imports and before the namespace and
  explains that `by decide` can otherwise exceed Lean's default recursion
  depth

#### Scenario: Other roles do not receive intent-proof shape guidance

- **WHEN** a planner, implementer, or gatekeeper task prompt is built
- **THEN** it does not include the verifier's bare-theorem or maxRecDepth
  artifact-shape guidance
