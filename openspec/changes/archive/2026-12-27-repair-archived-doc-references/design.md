# Design: Complete lifecycle archive and spec-purpose repair

## Decisions

### D1 — Map every dated archive

At reconciliation the lifecycle scans `openspec/changes/archive/` for dated
directory names (`YYYY-MM-DD-<change-id>`) and builds one mapping per archived
change: `openspec/changes/<change-id>` to
`openspec/changes/archive/<dated-dir>`. Text rewriting applies all mappings,
longest active prefix first, using the existing identifier-boundary check so a
change id that prefixes another id is not corrupted. Current-ticket rewriting
is covered because the just-archived directory is included in the mapping.

### D2 — Walk all main spec files

Instead of only repaired capabilities from the archive delta, the lifecycle
walks `openspec/specs/**/spec.md`, derives each capability's relative path, and
replaces `TBD`/pending `## Purpose` bodies deterministically. Reads and writes
skip non-UTF-8 or missing paths and stay idempotent.
