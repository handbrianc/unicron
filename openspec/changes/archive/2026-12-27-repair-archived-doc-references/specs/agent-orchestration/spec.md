# agent-orchestration

## ADDED Requirements

### Requirement: Lifecycle repair covers every archived change and main spec

The lifecycle archive-reference reconciliation SHALL rewrite active
`openspec/changes/<change-id>/...` references for every dated archive directory
under `openspec/changes/archive/` to its archive path, not only the change
currently being finalized, in repository Markdown, JSON, YAML, and text
artifacts. It SHALL repair placeholder `## Purpose` bodies in every main
capability `openspec/specs/**/spec.md`, not only capabilities touched by the
current change, replacing `TBD` or `Update Purpose after archive` text with a
deterministic capability purpose. Both passes SHALL be idempotent and SHALL NOT
rewrite evidence logs or binary files.

#### Scenario: Older archived references in README are repaired

- **WHEN** a repository README still links to `openspec/changes/<old-id>/...` for a change already under `openspec/changes/archive/YYYY-MM-DD-<old-id>`
- **THEN** lifecycle reconciliation rewrites that link to the archive path even when the current ticket archived a different change

#### Scenario: Unrelated main spec placeholder purpose is repaired

- **WHEN** an unrelated main capability spec under `openspec/specs/` has `## Purpose` starting with `TBD` or saying to update purpose after archive
- **THEN** lifecycle reconciliation replaces it with the deterministic capability purpose
