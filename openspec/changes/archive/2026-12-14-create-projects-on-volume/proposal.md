# Proposal

## Why

The factory binds exactly one project via `[project] path` / `UNICRON_PROJECT_PATH`,
and the Compose deployment mounts `${PWD}` — the unicron repository itself — as
the project the agents work in. Naming a project is therefore a deployment-time
edit of `docker-compose.yml`, and the tree the agents see is unicron's own:
its `AGENTS.md`, `README.md`, `openspec/specs/`, and every other unicron
markdown file sit inside the factory project and influence what gets built.
The operator wants the opposite shape: projects are created by unicron on a
dedicated Docker volume, the name is chosen in the dashboard at run time, and
nothing unicron-specific leaks into the project being built.

## What Changes

- A **projects root** (`[projects] root` in `unicron.toml`, overridden by
  `UNICRON_PROJECTS_ROOT`) becomes the directory UI-created projects live
  under. Compose mounts a named Docker volume at `/projects` and points the
  root there; the `app` service stops mounting `${PWD}` and stops setting
  `UNICRON_PROJECT_PATH` — the unicron checkout is no longer visible to the
  factory at all.
- The **dashboard gains a create-project form**: the operator types the name,
  unicron creates `<root>/<name>`, seeds only an empty `openspec/` root and
  the four role agent definitions (`.opencode/agents/`), persists it as the
  active project, and binds the running instance to it immediately. The name
  is the top-level folder name, validated (`A-Za-z0-9._-`, no leading
  separator) and refused when the folder already exists.
- **The active project persists** (Postgres `factory_state`, single row) and
  is re-bound at boot. Binding precedence: `UNICRON_PROJECT_PATH` (explicit
  pin) > persisted active project > `[project] path` > unbound. An unbound
  start is legal when a projects root is configured — the board shows the
  create form; with neither root nor path configured, startup is refused as
  today.
- **Tickets carry the project they were created under** (`tickets.project`):
  their OpenSpec documents, change reservations, draft attach, verifier
  results, and agent sessions always address that directory. Creating a new
  project and switching therefore never misroutes or breaks old tickets —
  they stay visible on the board and keep working against their own folder
  (operator decision: switching is always allowed, old tickets stay).
- **Created projects contain nothing from unicron**: no unicron markdown, no
  OpenSpec specs, no repo files. The role agent definitions are the factory's
  operating machinery (sessions are invoked by agent name), not project
  content; everything else the project needs is built by the agents from the
  tickets.

## Capabilities

### New Capabilities

(none — project creation extends `factory-configuration` and the board)

### Modified Capabilities

- `factory-configuration`: the one-project binding is no longer fixed only at
  configuration time — it resolves at boot (pin > persisted active project >
  file path > unbound), a projects root is configurable, projects are created
  by name from the dashboard, and a created project is clean of unicron's own
  files.
- `kanban-board`: the board creates a project by name and shows the active
  project; creating a ticket without a bound project is refused with guidance.
