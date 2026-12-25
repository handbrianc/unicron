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
which dashboard-created projects are built. Only the active project SHALL be
visible on the board and allowed to execute ticket work: tickets stamped to a
different project (including legacy unstamped tickets whose boot fallback
project is not active) SHALL be excluded from the board and refused by ticket
reads, mutations, sessions, transcripts, triggers, reconcile, and role steps.
Creating or activating a project rebinds the instance to it immediately.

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

#### Scenario: Non-active project ticket work is refused
- **WHEN** a ticket is stamped to a project other than the active binding
- **THEN** board reads exclude it, ticket mutations and session actions refuse it, and runtime work triggers or reconcile passes do not execute it

### Requirement: Projects are created on the projects root by name

When a projects root is configured, the dashboard SHALL create a factory
project from a name supplied by the operator: unicron SHALL create
`<projects root>/<name>` as the project's top-level folder, install the role
agent definitions, bootstrap the project before binding it (git initialized,
OpenSpec initialized via `openspec init --tools opencode`, CodeGraph indexed
and wired into the project's OpenCode MCP config, the `oh-my-opencode-slim`
plugin registered in the project's OpenCode config, and a project-specific
`AGENTS.md` created by OpenCode `/init`), persist it as the active project,
and bind the running instance to it immediately. The name SHALL be validated
(alphanumerics, `.`, `_`, `-`; no leading separator or dot; bounded length)
and an existing target folder SHALL be refused. The project name SHALL be the
folder name. A bootstrap failure during creation SHALL roll the new folder
back and leave the binding and persisted state unchanged.

#### Scenario: Operator names a project in the dashboard

- **WHEN** the operator submits a valid name in the create-project form
- **THEN** the folder `<projects root>/<name>` exists, contains the role agent
  definitions and the full bootstrap (git, initialized OpenSpec, CodeGraph
  index and MCP config, `oh-my-opencode-slim` plugin registration, project
  `AGENTS.md`), and the instance is bound to it

#### Scenario: Project bootstrap failure rolls back creation

- **WHEN** any bootstrap step fails while creating a project
- **THEN** the unpersisted folder is removed, the instance stays unbound,
  nothing is persisted, and the creation returns an error naming the failed
  bootstrap step

#### Scenario: Invalid or taken name is refused

- **WHEN** the operator submits a name with invalid characters or one whose
  folder already exists
- **WHEN** no projects root is configured
- **THEN** the creation is refused with an error naming the problem

#### Scenario: Switching projects keeps old tickets working

- **WHEN** a new project is created while tickets from a previous project exist
- **THEN** the board shows only the new active project's tickets; the old
  tickets keep their OpenSpec documents, change reservations, and session
  addressing inside their stamped folder, and are shown again when their
  project is activated. No ticket from the previous project is readable or
  actionable through the new active project's context.

#### Scenario: Creating a project isolates the previous project's tickets

- **WHEN** a new project is created while tickets from a previous project exist
- **THEN** the board response contains none of the previous project's tickets and only tickets stamped to the new active project are returned

## ADDED Requirements

### Requirement: Existing projects can be listed and activated

When a projects root is configured, unicron SHALL list the existing project
folders under the projects root and SHALL allow the operator to activate one by
name. Activation SHALL validate the name, verify the folder exists as a
directory, bootstrap any missing project pieces before binding, persist the
activated project as active, swap the live binding, and publish a board refresh.
An activation failure SHALL NOT change the active binding.

#### Scenario: Existing projects are listed
- **WHEN** the board data or project listing API is read
- **THEN** it includes the existing project folders on the projects root (valid project-name directories, sorted by name)

#### Scenario: Operator activates an existing project
- **WHEN** the operator activates an existing project by a valid name
- **THEN** its folder is verified and bootstrapped as needed, it becomes the persisted and live active project, and the board shows only that project's tickets

#### Scenario: Activating a missing project is refused
- **WHEN** the operator activates a name that does not exist under the projects root
- **THEN** activation is refused with `project_not_found` and the active binding is unchanged

#### Scenario: Activation bootstrap failure is refused
- **WHEN** bootstrapping the activated project fails
- **THEN** activation fails with `project_bootstrap` and the active binding stays on the previous project
