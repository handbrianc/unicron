# Proposal: Complete lifecycle archive and spec-purpose repair

## Why

Live validation on HelloWorld showed the new lifecycle rewrote only the current
ticket's active change path and synced-spec purposes. Older stale README links
to an already archived change (for example
`openspec/changes/add-date-and-time-to-greeting/...`) and placeholder
`## Purpose` text in main specs untouched by the current delta survived the
lifecycle, leaving guidance stale.

## What Changes

- Rewrite active `openspec/changes/<id>/...` references for every dated archive
  under `openspec/changes/archive/` (not only the currently archived change)
  in project Markdown/JSON/YAML/text docs and archived artifacts.
- Repair placeholder `## Purpose` bodies across every main capability
  `openspec/specs/**/spec.md`, not only specs touched by the current change.
- Extend lifecycle tests to cover older archived-path references and unrelated
  main spec purpose repair.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `agent-orchestration`: lifecycle archive-reference rewriting and spec-purpose
  repair cover all archived changes and main specs.

## Impact

- `crates/server/src/lifecycle.rs`: generalized archive path mapping and spec
  purpose walker plus tests.
- `openspec/specs/agent-orchestration/spec.md`: synchronized requirement.
