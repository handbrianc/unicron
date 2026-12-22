# Spec Delta

## MODIFIED Requirements

### Requirement: Sidecar documents are indexed as selectable sections

The bestpractices sidecar loader SHALL parse every Markdown document under
the sidecar's `src/` tree (including the role-foundations volume) into
documents with stable document ids, titles, and summaries and into selectable
pieces delimited by Markdown headings at all levels outside fenced code
blocks. Each piece SHALL carry a stable id, its document id and path, its
heading, its verbatim hierarchical text, and its character length, and the
loader SHALL expose deterministic catalogs for documents and for the pieces of
a selected document set, plus scoped id resolution for task-scoped context
loading. The document catalog and the selected-document headers of a piece
catalog SHALL render a bounded summary excerpt (word-boundary truncated with
an ellipsis when the summary exceeds the configured character cap) instead of
the full summary, while document ids, titles, paths, piece ids, headings,
lengths, and totals remain exact. The piece catalog for a selected document
set SHALL show each piece's character length and the total character length.
The sidecar root `AGENTS.md` SHALL NOT be loaded as guidance, and no sidecar
document SHALL be injected as a fixed baseline for every role.

#### Scenario: Sidecar library exposes a section catalog

- **WHEN** the configured sidecar is loaded
- **THEN** all of its Markdown source documents under `src/` are indexed into
  documents with stable ids, summaries, and deterministic document catalogs,
  and into pieces with stable ids and a deterministic piece catalog for a
  selected document set, available to the runner for task-scoped selection

#### Scenario: Document catalog summaries are compact excerpts

- **WHEN** a document catalog or selected-document piece catalog header is
  rendered for a document whose summary exceeds the summary character cap
- **THEN** the catalog shows a word-boundary truncated summary ending with an
  ellipsis within the cap, while document ids, titles, paths, and piece
  details remain exact and deterministic

#### Scenario: Piece catalog exposes lengths and totals

- **WHEN** a deterministic piece catalog is rendered for a selected document set
- **THEN** each listed piece shows its character length and the catalog shows
  the total character length of all listed pieces

#### Scenario: Role foundations document is selectable

- **WHEN** the sidecar's role-foundations document is loaded
- **THEN** it appears in the document catalog and its pieces can be selected
  and pruned like any other source document

#### Scenario: Document selection resolves documents

- **WHEN** document ids or paths are resolved from the loaded library
- **THEN** the resolved documents preserve selection order, ignore unknown
  ids, and deduplicate repeats

#### Scenario: Selecting a section reads its full hierarchical text

- **WHEN** a piece id is resolved from the loaded library
- **THEN** the returned piece text runs from its heading through all nested
  subsections until the next heading at the same or higher level

#### Scenario: Piece selection is scoped to selected documents

- **WHEN** pieces are resolved for a selected document set
- **THEN** only pieces belonging to those selected documents can resolve, and
  unknown or out-of-scope piece ids are ignored

#### Scenario: Ancestor selection subsumes descendants

- **WHEN** both a parent piece and one of its descendant pieces are selected
- **THEN** the resolved selection includes the parent once and omits the
  duplicated descendant text
