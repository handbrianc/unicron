# Proposal

## Why

The factory can create multiple projects on the projects root and switch the
active binding, but projects do not actually stand on their own:

- The board lists every ticket in Postgres regardless of which project is
  active, so creating a new project and a new ticket leaves the previous
  project's stories mixed into the same board.
- Ticket reads, mutations, session opens, and the reconcile/runner work path do
  not refuse tickets from another project, so work for one project can continue
  to run and build code in a folder other than the project shown on the UI.
- Change-id derivation de-collides against every project's tickets instead of
  only the target project's stories, so a new project's reserved ids are
  affected by another project's context.

The operator expects each project to be an independent context: only the active
project's stories are visible, ticket work and code changes happen only in the
project referenced on the board, and switching projects selects an independent
story set.

## What Changes

- Scope the board payload (and rendered columns) to the active project's
  tickets; unbound boards show no tickets.
- Enforce active-project scoping on every ticket entry point: detail, advance,
  approve, escalate, resume, stop sessions, open session, transcript, and
  trigger/work gates refuse tickets stamped to another project (or to the
  boot-time legacy project when it is not active).
- Scope reconcile and the orchestrator work gate to the active project: a
  trigger for a ticket outside the active project never opens a session, sends a
  prompt, or builds code, and the reconcile loop skips it until its project is
  active again.
- Scope ticket change-id de-collision to the target project's own change
  directories and linked tickets, so projects reserve independent change ids.
- Add project listing and activation (`GET /api/projects`, server function and
  board data, `POST /api/projects/{name}/activate`, server fn
  `activate_project`) so an operator can switch to an existing project and see
  its own stories again; activation bootstraps missing pieces, persists the
  active project, and swaps the live binding.
- Expose the available projects in the board's project strip so the operator can
  switch projects from the UI.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `factory-configuration`: active-project isolation and project reactivation
  (listing/activating existing projects on the projects root, refusing ticket
  work for non-active projects).
- `kanban-board`: the board renders only the active project's stories and shows
  project switching controls.
- `ticket-management`: tickets are stamped and addressed per project; detail,
  mutations, sessions, transcripts, and change-id reservation are scoped to the
  active project.
- `agent-orchestration`: role steps, work triggers, and reconcile only operate
  on tickets belonging to the active project.

## Impact

- `crates/server/src/state/mod.rs`: active-project helpers, board filtering,
  scoped change-id derivation, ticket entry-point guards, project listing and
  activation.
- `crates/server/src/dto.rs`, `crates/server/src/api.rs`,
  `crates/server/src/serve.rs`, `crates/server/src/app/fns.rs`: DTO fields,
  new project list/activate endpoints and error mapping.
- `crates/server/src/real.rs`: reconcile active-project filtering.
- `crates/server/src/bootstrap.rs`: work gate inherits active-project refusal.
- `crates/server/src/app/board.rs`, `crates/server/assets/board.css`: project
  strip lists available projects and activation controls.
- `openspec/config.yaml`: record the implemented isolation behavior.
- Tests in server API/state, orchestrator/runner, and browser E2E coverage for
  project-scoped boards and switching.
