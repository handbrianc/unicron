# Spec Delta

## ADDED Requirements

### Requirement: Sidecar documents are indexed as selectable sections

The bestpractices sidecar loader SHALL parse the sidecar's Markdown documents
under `src/` (excluding the role-foundations volume already loaded as shared
role guidance) into selectable sections delimited by levels 1-2 Markdown
headings outside fenced code blocks. Each section SHALL carry a stable id, its
document path and title, its heading, and its verbatim hierarchical text, and
the loader SHALL expose a deterministic catalog and id resolution for
task-scoped context loading. The existing baseline role guidance SHALL remain
loaded for every role.

#### Scenario: Sidecar library exposes a section catalog

- **WHEN** the configured sidecar is loaded
- **THEN** its Markdown source documents are indexed into sections with stable
  ids and a deterministic catalog is available to the runner, alongside the
  existing per-role guidance

#### Scenario: Selecting a section reads its full hierarchical text

- **WHEN** a section id is resolved from the loaded library
- **THEN** the returned section text runs from its heading through all nested
  subsections until the next heading at the same or higher level

#### Scenario: Ancestor selection subsumes descendants

- **WHEN** both a parent section and one of its descendant sections are
  selected
- **THEN** the resolved selection includes the parent once and omits the
  duplicated descendant text
