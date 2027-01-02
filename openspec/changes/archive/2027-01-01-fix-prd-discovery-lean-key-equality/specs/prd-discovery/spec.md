# prd-discovery Delta

## MODIFIED Requirements

### Requirement: Lean 4 deterministically proves idea intents completely meet document intents

Before any candidate becomes an idea ticket, the system SHALL verify the
discovery against the actual stored source documents using Lean 4. Verification
SHALL recompute the SHA-256 digest of each stored source file, re-extract the
tangible document intents from those actual bytes, and fail closed unless the
re-extraction matches the manifest. Verification SHALL generate a trusted
evidence module binding those actual digests, retained tangible document
intents, and idea candidates, and SHALL kernel-check theorems over that
evidence proving: every retained document intent is covered exactly once,
every idea covers only declared document intents, every idea is non-empty, and
every idea's intent statement canonically matches all document intents it
covers (case/punctuation/whitespace-insensitive token sequence). Canonical
statement-key equality SHALL be checked over an injective, lossless encoding of
the complete canonical token key (not a hash or shortened digest) so benchmarked
kernel reduction stays within the default heartbeat budget. Verification SHALL
also fail closed when a manifest declares more than 512 idea candidates.
Verification SHALL accept success only when the checker emits the discovery
verification marker and every checked theorem depends only on Lean's standard
axioms (`propext`, `Quot.sound`, `Classical.choice`); `sorry`, custom axioms,
mismatches, missing Lean, or timeout SHALL fail closed with a named reason.
Coverage checking SHALL scale linearly with the number of intents and covered
references so discoveries up to the supported intent limit verify within the
verifier deadline.

#### Scenario: Complete coverage proves
- **WHEN** the idea candidates exactly partition the retained tangible document intents and every idea intent matches its covered document statements
- **THEN** Lean kernel-checks every theorem, rejects no axiom, and returns a verified proof result naming the theorems

#### Scenario: Large long-statement discovery verifies without timeout
- **WHEN** a within-bounds discovery has many unique intents with long requirement statements
- **THEN** the generated coverage proof kernel-checks within the default heartbeat budget and verifier deadline without weakening exact canonical statement comparison

#### Scenario: Missing requirement fails proof
- **WHEN** an idea candidate is missing so a retained document intent is uncovered
- **THEN** Lean verification fails closed and the refusal names the uncovered intent

#### Scenario: Invented scope fails proof
- **WHEN** an idea covers an id that is not a declared document intent or its intent statement differs from the covered document intent
- **THEN** Lean verification fails closed and the refusal names the invalid idea or statement mismatch

#### Scenario: Source document tampering fails proof
- **WHEN** a stored source document changes so its digest or re-extracted tangible intents differ from the manifest
- **THEN** verification fails closed before accepting any theorem

#### Scenario: Lean unavailable fails closed
- **WHEN** the configured Lean binary or verifier service is unavailable or exceeds the verification deadline
- **THEN** verification fails closed with a named reason and no idea tickets are created
