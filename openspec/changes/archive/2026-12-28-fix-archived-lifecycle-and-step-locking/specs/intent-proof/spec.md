## ADDED Requirements

### Requirement: Archived proof verification resolves the archive carrying the manifest

Intent proof verification SHALL resolve a change's proof artifacts from the active directory when it carries `intent-proof.json`, otherwise from the unique dated archive when it carries the manifest. A residual active directory containing only non-proof files SHALL NOT cause verification to fail with a missing manifest while the archived proof is intact. Ambiguous duplicate proof artifacts remain fail-closed.

#### Scenario: Archived proof verifies despite residual active directory

- **WHEN** `openspec/changes/<change-id>/` exists with only post-archive markdown or evidence files, while `openspec/changes/archive/YYYY-MM-DD-<change-id>/` contains `intent-proof.json` and `proofs/IntentProofs.lean`
- **THEN** proof verification resolves the archive directory, reads the archived manifest and proof, and verifies against the project artifacts

#### Scenario: Ambiguous archive fails closed

- **WHEN** multiple dated archives carry intent-proof artifacts for the same change id
- **THEN** proof discovery and verification fail closed naming the ambiguity
