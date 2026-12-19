# Design

## Context

`crates/config/src/library.rs` currently flattens each sidecar document into
level-1/2 sections and exposes one flattened catalog. The runner's selection
prompt offers that full catalog and parses one `unicron-sections:` line; the
selected sections are resolved and injected into the task prompt. The sidecar
library contains 22 documents (~1.2 MB) and includes deeper heading levels in
companion volumes, so a section selection can carry large subtrees the role
does not need.

The desired flow follows the sidecar protocol's document-first mapping:

1. Pick the documents (volumes) that must be read into context for the ticket.
2. Prune those documents down to only the pieces needed for the current agent
   role and the current ticket.
3. Read only those pieces into the task prompt.

## Decisions

### D1 - Documents and pieces in the library

Extend `SidecarLibrary` to store parsed documents alongside selectable pieces.

- Each document has a stable `id` (file stem, e.g. `vol-12-dark-factory`), its
  sidecar-relative `path`, cleaned title (first H1 heading, cleaned of
  Markdown decoration), and a `summary` taken from the first prose paragraph
  after the document title.
- `collect_headings` still ignores fenced code blocks, but every ATX heading
  level (1-6) becomes a selectable piece. A piece's text runs from its heading
  line through the line before the next heading at the same or higher level,
  preserving nested text. Documents without any heading keep the existing
  fallback piece (`<doc>#document`), and content before the first heading keeps
  the `Preamble` piece.
- Pieces carry `document_id` (the file-stem key) in addition to the existing
  document path/title fields, so scoping by selected document is direct.
- `SidecarLibrary::document_catalog()` renders a deterministic document list
  with id, title, path, and summary. `SidecarLibrary::catalog_for_documents`
  renders a deterministic piece catalog (ids, headings, nested indent by
  level) restricted to the given document ids. The existing full-library
  `catalog()` remains available for tests/diagnostics as the full piece
  catalog.
- `SidecarLibrary::resolve_documents(ids)` matches document ids or paths,
  preserves selection order, ignores unknown ids, and dedupes repeats.
- `SidecarLibrary::resolve_pieces(document_ids, piece_ids)` resolves pieces
  only from the selected documents, preserves order, ignores unknown and
  out-of-scope ids, dedupes repeats, and keeps the existing ancestor
  subsumption rule (an ancestor selection subsumes its descendants).

### D2 - Two selection turns before the task prompt

Add markers `unicron-documents:` and `unicron-pieces:` in
`crates/orchestrator/src/runner.rs`.

When a non-empty library is configured, `run_step` keeps one session and runs:

1. **Document selection prompt**: ticket task context + document catalog. The
   agent answers `unicron-documents: <document-id>, ...` or `none`. The prompt
   tells it to determine only which bestpractices documents must be read into
   context for the ticket, and not to perform the step or write files.
2. If selected documents are non-empty, **piece pruning prompt**: the ticket
   task context (role/status/step ask), the selected document summaries, and
   the piece catalog limited to those documents. The agent answers
   `unicron-pieces: <piece-id>, ...` or `none`, selecting only the pieces
   needed for the current role/ticket context, and still not performing the
   step.
3. **Task prompt**: baseline instructions + only the resolved selected pieces +
   ticket context + step ask + verdict protocol, sent in the same session.
   Pieces are rendered under a "Best practices pieces selected for this task"
   heading before ticket context.

Each selection prompt is followed by the gateway completion wait and transcript
read, exactly as the single selection turn is today. Because the session is
reused across prompts, the gateway's idle-marker check keeps the task wait
from completing on the earlier selection idle marker.

### D3 - Selection failure and empty-selection semantics

- A missing/unparseable `unicron-documents:` or `unicron-pieces:` line, a
  missing assistant message, or a terminal errored run in either selection
  turn fails the step with a summary naming that selection failure; no later
  prompt is delivered.
- `unicron-documents: none` (or empty) is valid: no piece pruning turn is
  sent, and the task prompt proceeds without extra pieces.
- `unicron-pieces: none` (or empty) is valid: the task prompt proceeds without
  extra pieces.
- Unknown document ids and unknown/out-of-scope piece ids are ignored with a
  warning; if no valid documents remain, the piece turn is skipped.
- When no library is configured or it has no documents/pieces, neither
  selection turn is sent and the single-prompt behavior is unchanged.

### D4 - Wiring, stub, tests, documentation

- `crates/server/src/real.rs` already passes the loaded `SidecarLibrary`; no
  new wiring beyond the exported types is needed.
- `crates/server/examples/stub_opencode.rs` recognizes both selection prompt
  intros (`unicron-documents: none` and `unicron-pieces: none`) and returns
  them without consuming implementer attempts or running verifier side
  effects. Because the stub answers `unicron-documents: none`, the piece turn
  is skipped and the task prompt follows as before.
- Add config tests for document summaries, document catalog, scoped piece
  catalog, all-level heading pieces, document resolution, and piece scoping.
- Add orchestrator tests for document and piece parsers, prompt contents,
  scoped resolution, the full two-selection runner flow, none selections,
  selection failures, and no-library behavior.
- Update `openspec/config.yaml` baseline note and `README.md` to describe
  document-first selection and piece pruning.
