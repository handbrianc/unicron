# factory-configuration Delta

## MODIFIED Requirements

### Requirement: One factory project per instance

A unicron instance SHALL be bound to at most one active factory project — the
OpenSpec root it drives. The binding SHALL resolve at startup in this
precedence: an explicit `UNICRON_PROJECT_PATH` (environment pin), then the
persisted active project (Postgres `factory_state`), then `[project] path`
in `unicron.toml`, then unbound. A start without any binding SHALL be legal
when a projects root is configured; it SHALL be refused — with a message
naming both configuration surfaces — when neither a project path nor a
projects root is configured. Configuration SHALL also accept a projects root
(`[projects] root` in `unicron.toml`, overridden by `UNICRON_PROJECTS_ROOT`;
empty environment values mean unset; relative values resolve against the
configuration directory; provenance reported like every other value), from
which dashboard-created projects are built.

#### Scenario: Bound instance operates on its project
- **WHEN** `unicron serve` starts with a resolved project binding
- **THEN** all board tickets, sessions, and agents operate on that project only

#### Scenario: Unbound start is refused
- **WHEN** the server starts with neither a project binding nor a projects root configured
- **THEN** it exits with a setup message naming both configuration surfaces

#### Scenario: Unbound start with a projects root serves the board
- **WHEN** the server starts with no project binding but a configured projects root
- **THEN** the server starts and the board offers project creation

#### Scenario: Persisted binding survives a restart
- **WHEN** a project was created (or bound) at run time and the server restarts
- **THEN** the persisted active project is bound again, unless the explicit
  `UNICRON_PROJECT_PATH` pin says otherwise

#### Scenario: Persisted binding whose directory vanished
- **WHEN** the persisted active project's directory no longer exists at startup
- **THEN** the server warns, starts unbound, and offers project creation

## ADDED Requirements

### Requirement: Projects are created on the projects root by name

When a projects root is configured, the dashboard SHALL create a factory
project from a name supplied by the operator: unicron SHALL create
`<projects root>/<name>` as the project's top-level folder, seed it with an
empty OpenSpec root and the role agent definitions only, persist it as the
active project, and bind the running instance to it immediately. The name
SHALL be validated (alphanumerics, `.`, `_`, `-`; no leading separator or
dot; bounded length) and an existing target folder SHALL be refused. The
project name SHALL be the folder name.

#### Scenario: Operator names a project in the dashboard
- **WHEN** the operator submits a valid name in the create-project form
- **THEN** the folder `<projects root>/<name>` exists, contains only the
  OpenSpec root and the agent definitions, and the instance is bound to it

#### Scenario: Invalid or taken name is refused
- **WHEN** the operator submits a name with invalid characters or one whose
  folder already exists
- **WHEN** no projects root is configured
- **THEN** the creation is refused with an error naming the problem

#### Scenario: Switching projects keeps old tickets working
- **WHEN** a new project is created while tickets from a previous project are on the board
- **THEN** the board still shows the old tickets and their OpenSpec documents,
  change reservations, and agent sessions continue to address the folder they
  were created under

### Requirement: Created projects are free of unicron's own files

A dashboard-created project SHALL NOT contain any unicron-specific markdown
files, OpenSpec specifications, or repository files from the unicron checkout:
the only seeded content is the empty `openspec/` root and the role agent
definitions the factory invokes sessions with. The Compose deployment SHALL
NOT mount the unicron checkout into the app container.

#### Scenario: A fresh project contains only factory machinery
- **WHEN** a project is created on the projects root
- **THEN** its tree holds `openspec/` (empty) and `.opencode/agents/` with the
  four role definitions, and nothing from the unicron repository
