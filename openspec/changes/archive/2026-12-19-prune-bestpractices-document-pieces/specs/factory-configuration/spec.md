# Spec Delta

## MODIFIED Requirements

### Requirement: Sidecar documents are indexed as selectable sections

The bestpractices sidecar loader SHALL parse the sidecar's Markdown documents
under `src/` (excluding the role-foundations volume already loaded as shared
role guidance) into documents with stable document ids, titles, and summaries
and into selectable pieces delimited by Markdown headings at all levels
outside fenced code blocks. Each piece SHALL carry a stable id, its document
id and path, its heading, and its verbatim hierarchical text, and the loader
SHALL expose deterministic catalogs for documents and for the pieces of a
selected document set, plus scoped id resolution for task-scoped context
loading. The existing baseline role guidance SHALL remain loaded for every
role.

#### Scenario: Sidecar library exposes a section catalog

- **WHEN** the configured sidecar is loaded
- **THEN** its Markdown source documents are indexed into documents with
  stable ids, summaries, and deterministic document catalogs, and into pieces
  with stable ids and a deterministic piece catalog for a selected document
  set, available to the runner alongside the existing per-role guidance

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
