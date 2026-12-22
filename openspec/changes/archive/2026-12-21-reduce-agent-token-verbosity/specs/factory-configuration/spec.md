# Spec Delta

## MODIFIED Requirements

### Requirement: Per-role model configuration

Configuration SHALL assign an LLM model to each agent role, and the
orchestrator SHALL invoke each role with its configured model. Model references
SHALL have the form `<provider>/<model>` with an optional `#variant` suffix
selecting an OpenCode V2 model variant. Provider, model id, and variant (when
present) SHALL be non-empty and contain no whitespace; a reference SHALL NOT
contain more than one `#` separator. Configuration SHALL also accept an
optional selection model for bestpractices selection turns, resolvable per role
and as an instance default: a role selection-model override beats the instance
default, and when neither is configured selection turns use the role model.
`unicron config check` SHALL report where the effective selection model came
from when one is configured.

#### Scenario: Role override honored
- **WHEN** configuration assigns a distinct model to the reviewer role
- **THEN** reviewer sessions run with that model

#### Scenario: Role falls back to instance default
- **WHEN** a role has no model configured
- **THEN** it runs with the instance default model and the effective model is recorded on its sessions

#### Scenario: Model variant is applied to the session

- **WHEN** a configured model or selection model carries a `#variant` suffix
- **THEN** the session's model reference sent to OpenCode carries that variant

#### Scenario: Invalid model reference is rejected

- **WHEN** a model reference has an empty provider, model id, or variant, or
  contains whitespace or multiple `#` separators
- **THEN** configuration validation refuses the value naming the offending key

#### Scenario: Role selection model override honored

- **WHEN** a role has a configured selection model
- **THEN** that role's bestpractices selection turns use the role's selection
  model, taking precedence over any instance selection model

#### Scenario: Instance selection model is the fallback

- **WHEN** a role has no selection-model override and an instance selection
  model is configured
- **THEN** the role's bestpractices selection turns use the instance selection
  model

#### Scenario: No selection model configured keeps role model

- **WHEN** neither the role nor the instance configures a selection model
- **THEN** bestpractices selection turns run with the role's configured task
  model

#### Scenario: Provenance covers the selection model

- **WHEN** an effective selection model is configured and `unicron config
  check` prints its summary
- **THEN** the selection model's source (role override, instance default, or
  role model fallback) is reported

### Requirement: Sidecar documents are indexed as selectable sections

The bestpractices sidecar loader SHALL parse every Markdown document under
the sidecar's `src/` tree (including the role-foundations volume) into
documents with stable document ids, titles, and summaries and into selectable
pieces delimited by Markdown headings at all levels outside fenced code
blocks. Each piece SHALL carry a stable id, its document id and path, its
heading, its verbatim hierarchical text, and its character length, and the
loader SHALL expose deterministic catalogs for documents and for the pieces of
a selected document set, plus scoped id resolution for task-scoped context
loading. The piece catalog for a selected document set SHALL show each piece's
character length and the total character length. The sidecar root `AGENTS.md`
SHALL NOT be loaded as guidance, and no sidecar document SHALL be injected as
a fixed baseline for every role.

#### Scenario: Sidecar library exposes a section catalog

- **WHEN** the configured sidecar is loaded
- **THEN** all of its Markdown source documents under `src/` are indexed into
  documents with stable ids, summaries, and deterministic document catalogs,
  and into pieces with stable ids and a deterministic piece catalog for a
  selected document set, available to the runner for task-scoped selection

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

### Requirement: Application project toolchains stay outside the Unicron image

The Unicron Compose runtime image SHALL remain stack-agnostic: it SHALL NOT
install language-specific SDKs or build toolchains for factory application
projects (for example JDK, Maven, Python, or Go). It SHALL carry Unicron's own
runtime, the OpenCode CLI, Unicron's own bootstrap and verification tooling,
and general-purpose non-SDK shell utilities needed by agents to inspect and
verify files (`uname`, `cmp`, `od`, `base64`), so application build and test
commands execute in whichever OpenCode server runs the session while basic
POSIX verification tooling is always available. A project's language toolchain
SHALL be provided by either the host running OpenCode or the project's own
Docker image (or both).

#### Scenario: App image omits application stacks

- **WHEN** the Compose app image is built
- **THEN** it contains Unicron's runtime and bootstrap/verifier tooling but does not install application-project SDKs such as JDK or Maven

#### Scenario: App image carries basic verification utilities

- **WHEN** the Compose app image is built
- **THEN** `uname`, `cmp`, `od`, and `base64` are available on `PATH` without
  installing any application SDK

#### Scenario: Compose pointer can target an external execution environment

- **WHEN** the operator sets `OPENCODE_BASE_URL` for the Compose app service
- **THEN** Unicron uses that OpenCode server for sessions and resolves the host via `host.docker.internal`, allowing the project toolchain to live on the host or in the project's own image rather than in Unicron's image

## ADDED Requirements

### Requirement: Bestpractices piece budget is environment-configurable

The runner's maximum bestpractices piece text per role step SHALL be
configurable through the environment-only variable
`UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS`, expressed as a positive integer
character count, with a built-in default of 12,000 characters. An empty value
SHALL mean unset; a non-numeric or zero value SHALL refuse startup naming the
variable.

#### Scenario: Default budget applies when unset

- **WHEN** `UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS` is unset or empty
- **THEN** the runner applies the built-in 12,000-character piece budget

#### Scenario: Override budget is honored

- **WHEN** `UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS` is set to a positive
  integer
- **THEN** the runner uses that character budget for every role's
  bestpractices selection

#### Scenario: Invalid budget refuses startup

- **WHEN** `UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS` is non-numeric or zero
- **THEN** startup fails with an error naming the variable and its expected
  positive-integer character count
