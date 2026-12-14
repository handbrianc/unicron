# Design

## Context

Code facts (observed on `main` @ the change point):

- The binding is a plain `PathBuf` resolved once at startup and cloned
  everywhere: `Config::project_path()` (`crates/config/src/config.rs`),
  `AppServices.project_path` (`crates/server/src/state/mod.rs` — used by
  `change_dir`, `derive_change_id`, `ticket_detail`, and `files.rs`'s
  OpenSpec file serving), `OpenCodeSessionGateway` (`directory: String`,
  `crates/orchestrator/src/gateway.rs`), and `RunnerOptions.factory_root`
  (draft snapshot/attach + verifier results, `crates/orchestrator/src/runner.rs`).
- `Config::validate` refuses a config without `[project] path`
  ("missing [project] `path`"); `Config::fallback` binds the cwd.
- The Dockerfile bakes `unicron.toml` with `[project] path = "factory"` and a
  demo change at `/app/factory`; the compose `app` overrides the path with
  `UNICRON_PROJECT_PATH: ${PWD}` and mounts `${PWD}:${PWD}`. The `e2e-app`
  service sets `UNICRON_PROJECT_PATH: /app/factory` explicitly.
- Sessions are opened with
  `CreateSessionRequest::new(title).with_agent(role).with_location(directory)`
  (`crates/orchestrator/src/gateway.rs`): the project's `.opencode/agents/`
  definitions are how OpenCode resolves the role agents — they are factory
  machinery, written by `unicron_config::install_agent_definitions`.
- Tickets (`crates/core/src/ticket.rs`, `crates/core/src/pg/ticket_repo.rs`,
  migrations `0001..0003`) carry no project notion; `SessionRequest`
  (`crates/core/src/ports.rs`) carries `{ticket_id, role, model}`.

## Goals / Non-Goals

**Goals:**

- Projects are created at run time, by name, from the dashboard, under a
  configured projects root backed by a Docker volume.
- The name is the top-level folder name; the created folder is the directory
  every session, draft, and spec lookup for that project addresses.
- Nothing unicron-specific (markdown, OpenSpec specs, repo files) ends up in
  a created project or is readable by its agent sessions.
- Switching projects is always allowed; old tickets keep working against
  their own folder.

**Non-Goals:**

- No per-project board filtering (all tickets always visible — operator's
  choice).
- No project renaming/deletion, no template scaffolding beyond the factory
  machinery, no auth on the create form (v0 board has none).
- No multi-instance management (one active project per instance, as before).

## Decisions

**D1 — Projects root in config: `[projects] root`, env `UNICRON_PROJECTS_ROOT`.**
New `ProjectsConfig { root: Option<PathBuf> }` section following the existing
layering (file < environment, empty env = unset, relative resolves against
`config_dir`, provenance in `ConfigSources.projects`). `validate` requires
`[project] path` **or** `[projects] root` — the refusal message names both
surfaces and keeps `UNICRON_PROJECT_PATH` as the env spelling of the former.
Compose sets `UNICRON_PROJECTS_ROOT=/projects` with a named volume
`projects:/projects` (operator decision); the host-bind variant stays a
one-line compose edit.

**D2 — Binding resolution at boot: pin > persisted > file > unbound.**
`real::start` resolves the active project as: `UNICRON_PROJECT_PATH`
(`config.sources.project == Env`) > `factory_state.active_project` (Postgres,
single row; ignored when the directory no longer exists — warn and fall
through) > `[project] path` (`sources.project == File`) > `None`. `None` is
legal only because D1 guarantees a root exists. `Config::project_path()` keeps
merging env+file for the CLI surfaces (`status`, `config check`); the server
distinguishes env-pin from file via the existing `sources.project`.

**D3 — The live binding is a shared handle, not a start-time clone.**
`AppServices.project_path: PathBuf` becomes `project: ProjectHandle` —
`Arc<RwLock<Option<PathBuf>>>` with `get() -> Option<PathBuf>` and `set()`,
cloned by every holder (fanout bridge, reconcile loop, relay, proxy, file
routes). Reads snapshot; the swap is a single assignment inside the
create-project action. The orchestrator does NOT get the handle: it never
needs the live value (D4), so `RunnerOptions.factory_root` stays a plain
`Option<PathBuf>` (the boot-time binding, now often `None`).

**D4 — Tickets are stamped with their project; everything per-ticket follows
the stamp.** `Ticket` gains `project: Option<String>` (absolute path, set at
creation from the then-active binding). All per-ticket filesystem and session
addressing resolves `ticket.project` first, falling back to the boot-time
root for legacy rows: `change_dir` becomes `change_dir_for(&ticket, …)`
(state), the runner's draft snapshot/attach and verifier-results attach use
`ticket.project` (fallback `RunnerOptions.factory_root`), and
`SessionRequest` gains `directory: Option<String>` — both callers (runner
step, dashboard `open_session`) stamp it from the ticket, and the gateway
uses it with its constructor directory as fallback. Consequence: a ticket
created under project A keeps drafting, testing, and running sessions in A
after the instance switches to B. Legacy rows (pre-change, `project` NULL)
fall back to the boot binding — exactly where they lived before.

**D5 — Create-project is a state action with a strict name contract.**
`AppServices::create_project(name) -> ProjectData`:
`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$` (the name is the folder name; leading
`.`, separators, and empties are refused); refuses when no projects root is
configured or the target already exists; creates `<root>/<name>`, seeds
`openspec/` (empty OpenSpec root, parity with `unicron init`) and
`.opencode/agents/` via `install_agent_definitions`; persists
`factory_state.active_project`; swaps the handle; returns
`ProjectData { name, path }`. No ticket/board precondition (operator chose
always-allowed switching). API: `POST /api/projects`; server fn
`create_project(name) -> Result<ProjectData, MutationError>`. Errors as
`MutationError` kinds: `no_projects_root`, `invalid_name`, `project_exists`,
`storage`.

**D6 — Active project persists in a single-row table.**
Migration `0004_project_binding.sql`:
`ALTER TABLE tickets ADD COLUMN project TEXT NULL;` and

```sql
CREATE TABLE factory_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    active_project TEXT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
INSERT INTO factory_state (id, active_project, updated_at) VALUES (1, NULL, now());
```

A `FactoryStateStore` port (`get_active() -> Option<String>`,
`set_active(Option<&str>)`) with Pg and in-memory implementations, mirroring
the existing port pattern. Setting `None` is unused for now but keeps the
port honest.

**D7 — The board knows the binding.** `BoardData` gains
`project: Option<String>` (the active binding's path); `TicketDetail.project`
becomes the ticket's own stamped project (fallback active). Without a binding
the island renders the create-project form (and `create_ticket` is refused
server-side with "no factory project bound — create a project first"); with
one it shows the path and a new-project affordance. After a successful create
the island refetches the board (no new SSE event variant needed — the
response carries the answer).

**D8 — Compose: the volume is the only project source.** The `app` service
mounts the named volume `projects:/projects`, sets
`UNICRON_PROJECTS_ROOT: /projects`, and loses `${PWD}` + `UNICRON_PROJECT_PATH`.
The baked image config drops `[project] path` (the `e2e-app` pins its factory
via `UNICRON_PROJECT_PATH=/app/factory`, which now takes the pin precedence —
e2e behavior unchanged; the demo change stays at `/app/factory`). A bare
`docker run` without either variable refuses startup with D1's message.

**D9 — Unicron's own files never reach a created project.** The created
folder receives exactly: `openspec/` (empty) and `.opencode/agents/*.md` (the
four role definitions). No copy from the unicron checkout happens anywhere in
the flow, and after D8 the checkout is not even mounted in the `app`
container, so nothing unicron-specific can leak through the filesystem. The
sidecar remains a read-only reference (guardrails are injected as session
context, never written into the project).

## Risks / Trade-offs

- **Runner holds a stale root after a switch** → mitigated by D4: per-ticket
  addressing means the boot-time root is only a legacy fallback; new tickets
  always carry their project. A legacy-row step after a switch drafts into
  the boot directory — same as pre-change behavior, visible in the drill-down.
- **Name/folder drift** (operator renames the folder outside unicron) → the
  binding is a path, not a registry; a missing directory warns at boot and
  falls through to unbound (D2), the same honesty the file binding has today.
- **Concurrent creates** racing on the same name → `create_dir` is atomic;
  the loser of the mkdir gets `project_exists`.
- **`create-a-hello-world-application-in-java` change dir** sits in the
  repo's own openspec — irrelevant to created projects (D8 unmounts the repo).

## Open Questions

(none — the switching policy and volume shape were decided with the operator:
always-allowed switching with per-ticket project stamps; named volume.)
