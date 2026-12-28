## MODIFIED Requirements

### Requirement: Archived proof verification resolves the archive carrying the manifest

Intent proof verification SHALL resolve a change's proof artifacts from the
active directory when it carries proof artifacts and the matching archive does
not, otherwise from the unique dated archive when it carries the manifest. When
both the active directory and a dated archive for the same change carry proof
artifacts — either `intent-proof.json` or `proofs/IntentProofs.lean` —
verification SHALL fail closed naming the duplicate proof locations, including
when the active directory carries only `proofs/IntentProofs.lean` without the
manifest. A residual active directory containing only non-proof files SHALL NOT
cause verification to fail with a missing manifest while the archived proof is
intact. Ambiguous duplicate proof artifacts remain fail-closed.

#### Scenario: Archived proof verifies despite residual active directory

- **WHEN** `openspec/changes/<change-id>/` exists with only post-archive markdown or evidence files, while `openspec/changes/archive/YYYY-MM-DD-<change-id>/` contains `intent-proof.json` and `proofs/IntentProofs.lean`
- **THEN** proof verification resolves the archive directory, reads the archived manifest and proof, and verifies against the project artifacts

#### Scenario: Split active and archived proof artifacts fail closed

- **WHEN** a residual active directory carries `proofs/IntentProofs.lean` without a manifest while the dated archive carries `intent-proof.json` and `proofs/IntentProofs.lean`
- **THEN** proof verification rejects the duplicate proof-bearing active and archived locations and does not silently select the archived proof

#### Scenario: Ambiguous archive fails closed

- **WHEN** multiple dated archives carry intent-proof artifacts for the same change id
- **THEN** proof discovery and verification fail closed naming the ambiguity
