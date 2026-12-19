# Proposal

## Why

The task-scoped bestpractices flow currently asks a role agent to select
sections in one pass from a catalog of every section across every sidecar
document. That makes the selection turn inspect the whole library outline and
lets the task prompt receive whole sections, including nested subsections the
ticket does not need. The role prompt grows larger than necessary and the agent
has to reason about pieces before it has narrowed the library to the documents
that actually apply.

The bestpractices sidecar's own protocol is document-first: map the task to
relevant volumes, then load what the task needs. Unicron should mirror that:
determine only the bestpractices documents that must be read into context,
then prune only the pieces of those selected documents that the current agent
needs for this ticket.

## What Changes

- Index the sidecar as documents with stable document ids, titles, and
  summaries, plus selectable pieces delimited by Markdown headings at all
  levels (with preamble/fallback pieces), carrying their verbatim hierarchical
  text.
- Expose a deterministic document catalog for the document-selection turn and
  a deterministic piece catalog limited to the selected documents for the
  piece-pruning turn.
- Run two selection turns in the role step before the task prompt:
  1. the role agent selects only the bestpractices documents needed for the
     ticket (`unicron-documents:`);
  2. for the selected documents, the role agent prunes to only the pieces
     needed for the current role/ticket context (`unicron-pieces:`).
- Resolve selected pieces only within the selected documents, read only those
  pieces into the task prompt, and keep the existing same-session flow.
- Preserve `none`, ignore unknown/out-of-scope ids with warnings, fail the
  step on malformed/missing selections, and keep single-prompt behavior when
  no library is loaded.
- Update the stub OpenCode server, unit/integration tests, README, and
  `openspec/config.yaml` baseline notes for the document -> piece protocol.

## Capabilities

### New Capabilities

### Modified Capabilities

- `factory-configuration`: the sidecar library now exposes document metadata
  and piece catalogs scoped to selected documents, with pieces at all heading
  levels.
- `agent-orchestration`: role steps determine needed bestpractices documents
  first, then prune only the pieces needed from those documents before the
  task prompt.

## Impact

- `crates/config`: `library` document/piece model, catalogs, resolution,
  sidecar loader exports, tests.
- `crates/orchestrator`: two-stage selection prompts and parsers, scoped piece
  resolution, task prompt rendering, runner tests.
- `crates/server`: stub OpenCode server answers both selection turns without
  side effects or attempt consumption.
- `openspec/config.yaml` and `README.md`: describe document-first selection
  and piece pruning.
