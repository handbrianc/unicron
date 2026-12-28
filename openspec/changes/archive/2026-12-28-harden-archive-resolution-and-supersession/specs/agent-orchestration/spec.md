## MODIFIED Requirements

### Requirement: Archived change inputs resolve past residual active directories

When a change has a unique dated archive and an active directory that lacks the
requested artifact, readers SHALL resolve the archive directory for that
artifact instead of treating the active directory as authoritative. This
applies to test results, verification plans, change artifacts, and Lean intent
proof verification. Resolution SHALL validate that at most one dated archive
matches the change id before returning any active directory result, so an active
artifact cannot bypass archive ambiguity checks; multiple matching archives
still fail closed.

#### Scenario: Residual active release record does not hide archived test results

- **WHEN** an archived change contains `test-results.json` and `verification-plan.json` while `openspec/changes/<change-id>/` exists with only post-archive markdown/evidence files
- **THEN** Definition of Done refresh reads the archived test results and verification plan

#### Scenario: Active artifact does not bypass archive ambiguity

- **WHEN** an active directory carries `test-results.json` or `proposal.md` while more than one dated archive matches the change id
- **THEN** artifact resolution fails closed for the ambiguous archive instead of returning the active artifact

#### Scenario: Multiple dated archives remain ambiguous

- **WHEN** more than one dated archive matches the change id
- **THEN** resolution fails closed as before

### Requirement: Lifecycle synced-spec validation accepts canonical evolution across archived changes

When lifecycle verification of an archived change finds that a canonical
`openspec/specs/<capability>/spec.md` requirement differs from that archived
change's delta, it SHALL accept the requirement when another dated archived
change's delta for the same capability defines that requirement with the current
canonical content. Supersession evidence SHALL include only archived deltas
whose dated directory date is on or after the validated archive's date; a
strictly older archive SHALL NOT explain a mismatch, while same-day ordering
remains uncertain and same-day archives remain eligible evidence. It SHALL
likewise accept a missing requirement when another eligible dated archived delta
explicitly removes or renames it, and a still-present removed or renamed
requirement when another eligible archived delta's definition matches the
canonical content or removes/renames the replacement. A mismatch that no
eligible dated archived delta explains SHALL continue to fail closed as stale,
missing, removed, or renamed, and the ticket SHALL NOT advance to done.

#### Scenario: Later archived change supersedes an earlier archived delta

- **WHEN** an older archived change's delta declares a requirement while a later archived change's delta modifies that same requirement to the current canonical text
- **THEN** lifecycle synced-spec verification for the older archived change passes using the archived delta whose requirement matches canonical

#### Scenario: Strictly older archive cannot mask stale canonical requirement

- **WHEN** the validated archived change modifies a requirement to newer canonical text while a strictly older archived delta defines the old text and the canonical spec still contains that old text
- **THEN** lifecycle synced-spec verification fails as stale canonical requirement because strictly older archives are excluded from supersession evidence

#### Scenario: Unexplained canonical mismatch fails closed

- **WHEN** a canonical requirement differs from the archived delta and no dated archived delta for that capability matches the canonical text
- **THEN** lifecycle synced-spec verification fails as stale canonical requirement and the ticket does not advance to done

#### Scenario: Superseded requirement removal is accepted

- **WHEN** an archived delta requires a requirement that another dated archived delta explicitly removes or renames
- **THEN** lifecycle synced-spec verification accepts the requirement's absence from the canonical spec
