# Spec Delta

## MODIFIED Requirements

### Requirement: bestpractices sidecar is the single source of guardrails

Configuration SHALL reference the bestpractices sidecar project, agent skills
and tools SHALL load their guidance and guardrails from it, and unicron SHALL
NOT maintain a divergent copy of that guidance. The sidecar's own repository
guidance (`AGENTS.md` at the sidecar root) SHALL NOT be injected into role
sessions or copied into projects; bestpractices guidance SHALL reach an agent
only through the task-scoped documents and pieces selected for its role and
ticket.

#### Scenario: Guardrails loaded from sidecar

- **WHEN** the sidecar is configured and reachable
- **THEN** its Markdown library is indexed, the role agent selects the
  documents and pieces relevant to its role and ticket, only those selected
  pieces appear in the task prompt, and the configuration identifies the
  sidecar as their source

#### Scenario: Sidecar repository guidance is not injected

- **WHEN** the sidecar repository contains a root `AGENTS.md` describing that
  repository's own layout, conventions, or workflow
- **THEN** that file is neither read into the library nor injected into role
  prompts or factory projects

#### Scenario: Sidecar unreachable

- **WHEN** the configured sidecar cannot be reached at startup
- **THEN** the instance reports its configuration as incomplete and does not start agents until the sidecar is reachable

### Requirement: Serve brings up the OpenCode server

When `unicron serve` starts, unicron SHALL ensure an OpenCode server is
reachable at the configured endpoint: an already-running server is used
as-is; otherwise unicron SHALL launch one bound to that endpoint and wait,
bounded, for it to answer. A spawned OpenCode server SHALL run from a
neutral, empty working directory rather than the directory `unicron serve`
was started in, so a repository checkout's `AGENTS.md` is not discovered as
ambient instructions; sessions still address their project through their
explicit location.

#### Scenario: OpenCode already running

- **WHEN** `unicron serve` starts and the configured OpenCode endpoint answers
- **THEN** unicron connects to it and starts no additional instance

#### Scenario: OpenCode not running

- **WHEN** `unicron serve` starts and the configured OpenCode endpoint does not answer
- **THEN** unicron launches an OpenCode server instance bound to the configured endpoint and waits until it answers, from a neutral working directory outside the caller's checkout

#### Scenario: Spawned server does not inherit a repository's AGENTS.md

- **WHEN** `unicron serve` is started from a repository checkout containing an `AGENTS.md`
- **THEN** the spawned OpenCode server's working directory contains no such `AGENTS.md`, and project sessions receive guidance only from their own project directory and selected bestpractices pieces

#### Scenario: OpenCode cannot be started

- **WHEN** no OpenCode binary is available, or the launched instance does not answer in time
- **THEN** `unicron serve` still starts, with a loud warning that agent sessions will fail until OpenCode is reachable

### Requirement: Sidecar documents are indexed as selectable sections

The bestpractices sidecar loader SHALL parse every Markdown document under
the sidecar's `src/` tree (including the role-foundations volume) into
documents with stable document ids, titles, and summaries and into selectable
pieces delimited by Markdown headings at all levels outside fenced code
blocks. Each piece SHALL carry a stable id, its document id and path, its
heading, and its verbatim hierarchical text, and the loader SHALL expose
deterministic catalogs for documents and for the pieces of a selected
document set, plus scoped id resolution for task-scoped context loading. The
sidecar root `AGENTS.md` SHALL NOT be loaded as guidance, and no sidecar
document SHALL be injected as a fixed baseline for every role.

#### Scenario: Sidecar library exposes a section catalog

- **WHEN** the configured sidecar is loaded
- **THEN** all of its Markdown source documents under `src/` are indexed into
  documents with stable ids, summaries, and deterministic document catalogs,
  and into pieces with stable ids and a deterministic piece catalog for a
  selected document set, available to the runner for task-scoped selection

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
