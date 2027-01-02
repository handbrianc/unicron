# intent-proof delta

## MODIFIED Requirements

### Requirement: Every verified change carries structured intent proof artifacts

A change's linked OpenSpec change directory SHALL carry a machine-readable
claims manifest at `openspec/changes/<change-id>/intent-proof.json` and a Lean
proof module at `openspec/changes/<change-id>/proofs/IntentProofs.lean`.
The manifest SHALL declare the change id and a non-empty list of claims; each
claim SHALL carry a unique claim id, a non-empty outcome id and statement, a
valid bare Lean theorem identifier (the theorem name declared inside namespace
`UnicronProofs`, without a namespace prefix or dotted qualification; only
ASCII letters, digits, underscores, or apostrophes, starting with a letter or
underscore), at least one `proposal` artifact, at least one `built_code`
artifact, at least one `test_code` artifact, and at least one required passing
suite. Multiple claims MAY share the same `outcome_id` when they prove distinct
aspects of that outcome and have unique claim ids and theorem names. Claim ids,
theorem names, and normalized safe claim ids SHALL remain unique within a
manifest. Artifact paths SHALL be relative paths inside the project and SHALL
NOT escape it. When a claim's theorem field is not a valid bare Lean identifier,
verification SHALL fail closed with a reason that names the expected bare
identifier form and the namespace convention.

#### Scenario: Valid manifest and proof artifacts

- **WHEN** the change directory carries a well-formed `intent-proof.json`
  whose claims name existing proposal, built-code, and test-code files and
  whose `proofs/IntentProofs.lean` defines the theorem for each claim
- **THEN** the manifest passes structural validation and the change is
  eligible for Lean intent proof verification

#### Scenario: Multiple claims share one outcome id

- **WHEN** two claims prove different aspects of the same `outcome_id` and
  have distinct claim ids, theorem names, statements, artifacts, and required
  suites
- **THEN** structural validation accepts the manifest and Lean verification
  checks each claim independently

#### Scenario: Missing or malformed manifest

- **WHEN** the change directory has no `intent-proof.json`, or the file does
  not parse, or a claim omits a required field or artifact kind
- **THEN** intent proof verification fails closed with a named reason and the
  Definition of Done cannot pass

#### Scenario: Unsafe or missing artifact path

- **WHEN** a claim names a path that is absolute, traverses outside the
  project, or does not exist in the project
- **THEN** intent proof verification fails closed without hashing outside
  the project or producing a passing proof

#### Scenario: Change id mismatch

- **WHEN** the manifest's declared change id differs from the change
  directory id being verified
- **THEN** intent proof verification fails closed and no proof is accepted

#### Scenario: Namespace-qualified theorem name is rejected with guidance

- **WHEN** a claim's `theorem` field is namespace-qualified or otherwise not
  a bare Lean identifier (for example `UnicronProofs.claim_HW_1`)
- **THEN** verification fails closed and the reason states that the theorem
  field must be a bare identifier declared inside namespace `UnicronProofs`,
  not a namespace-qualified name
