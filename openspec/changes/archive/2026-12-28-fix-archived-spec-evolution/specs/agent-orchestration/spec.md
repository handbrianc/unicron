## ADDED Requirements

### Requirement: Lifecycle synced-spec validation accepts canonical evolution across archived changes

When lifecycle verification of an archived change finds that a canonical
`openspec/specs/<capability>/spec.md` requirement differs from that archived
change's delta, it SHALL accept the requirement when another dated archived
change's delta for the same capability defines that requirement with the current
canonical content. It SHALL likewise accept a missing requirement when another
dated archived delta explicitly removes or renames it, and a still-present
removed or renamed requirement when another archived delta's definition matches
the canonical content or removes/renames the replacement. A mismatch that no
dated archived delta explains SHALL continue to fail closed as stale, missing,
removed, or renamed, and the ticket SHALL NOT advance to done.

#### Scenario: Later archived change supersedes an earlier archived delta

- **WHEN** an older archived change's delta declares a requirement while a later archived change's delta modifies that same requirement to the current canonical text
- **THEN** lifecycle synced-spec verification for the older archived change passes using the archived delta whose requirement matches canonical

#### Scenario: Unexplained canonical mismatch fails closed

- **WHEN** a canonical requirement differs from the archived delta and no dated archived delta for that capability matches the canonical text
- **THEN** lifecycle synced-spec verification fails as stale canonical requirement and the ticket does not advance to done

#### Scenario: Superseded requirement removal is accepted

- **WHEN** an archived delta requires a requirement that another dated archived delta explicitly removes or renames
- **THEN** lifecycle synced-spec verification accepts the requirement's absence from the canonical spec
