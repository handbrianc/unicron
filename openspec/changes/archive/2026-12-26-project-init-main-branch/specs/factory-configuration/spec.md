# Spec Delta

## MODIFIED Requirements

### Requirement: Projects are created on the projects root by name

When a projects root is configured, the dashboard SHALL create a factory
project from a name supplied by the operator: unicron SHALL create
`<projects root>/<name>` as the project's top-level folder, install the role
agent definitions, bootstrap the project before binding it (git initialized on
the `main` branch, OpenSpec initialized via `openspec init --tools opencode`,
CodeGraph indexed and wired into the project's OpenCode MCP config, the
`oh-my-opencode-slim` plugin registered in the project's OpenCode config, and a
project-specific `AGENTS.md` created by OpenCode `/init`), persist it as the
active project, and bind the running instance to it immediately. The name SHALL
be validated (alphanumerics, `.`, `_`, `-`; no leading separator or dot;
bounded length) and an existing target folder SHALL be refused. The project
name SHALL be the folder name. A bootstrap failure during creation SHALL roll
the new folder back and leave the binding and persisted state unchanged.

#### Scenario: Operator names a project in the dashboard

- **WHEN** the operator submits a valid name in the create-project form
- **THEN** the folder `<projects root>/<name>` exists, contains the role agent
  definitions and the full bootstrap (git initialized with its initial branch
  set to `main`, initialized OpenSpec, CodeGraph index and MCP config,
  `oh-my-opencode-slim` plugin registration, project `AGENTS.md`), and the
  instance is bound to it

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
