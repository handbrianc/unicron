# Design

## Context

Observed on `main` at the change point:

- `AppServices::board()` (`crates/server/src/state/mod.rs`) calls
  `self.tickets.list()` and returns every ticket in Postgres, filtering only by
  status in the UI — not by project. `BoardData.project` carries the active
  binding, so the board shows project B's path while listing projects A and B's
  tickets together.
- Every ticket already carries `project: Option<String>` (migration
  `0004_project_binding.sql`, `create-projects-on-volume` design D4). Per-ticket
  addressing in the server (`project_dir_for`/`change_dir_for`) and runner
  (`root_for`) already follows that stamp, with `boot_binding`/`factory_root`
  as the legacy fallback.
- Ticket entry points (`ticket_detail`, `advance`, `approve`, `escalate`,
  `resume`, `open_session`, `stop_sessions`, `transcript`) load the ticket by id
  and never check whether its project is the active binding.
- `derive_change_id` collects `linked_change_ids()` across every project's
  tickets, so project B's change id reservation is de-collided against project
  A's tickets.
- `reconcile_once` (`crates/server/src/real.rs`) iterates every ticket; the
  runner's `WorkGate` calls `AppServices::ensure_ticket_project_bootstrapped`,
  which resolves the ticket's stamp but never compares it to the active binding.
  Consequence: switching the board to B leaves A's tickets running and building
  code in A.
- There is no way to activate an existing project from the API or UI; only
  `create_project` creates and binds a new folder.

## Goals / Non-Goals

**Goals:**

- One active project context at a time: board, ticket reads/mutations, sessions,
  transcripts, reconcile, and role steps are scoped to the active binding.
- Ticket creation and change-id reservation are independent per project.
- Existing projects on the projects root can be listed and activated from the
  API and the board UI, restoring their own story set.
- Work gates refuse any ticket whose effective project differs from the active
  binding; nothing in another project is opened, prompted, or written.

**Non-Goals:**

- No project renaming/deletion.
- No per-ticket cross-project view or "all projects" board.
- No cancellation of an already-running agent session at the moment of switch
  (the gate prevents new triggers/steps; in-flight work finishes in its stamped
  project).
- No auth on project admin endpoints (v0 board has none).

## Decisions

**D1 — Effective ticket project + active-project guard.**
Add helpers on `AppServices`:
- `ticket_project(&Ticket) -> Option<PathBuf>`: `ticket.project` if present,
  else `boot_binding` (legacy fallback, unchanged).
- `ticket_in_project(&Ticket, &Path) -> bool`: path equality.
- `active_project_or_refuse() -> Result<PathBuf, MutationError>` (`no_project`
  when unbound).
- `ensure_ticket_in_active_project(&Ticket) -> Result<PathBuf, MutationError>`:
  compares effective ticket project with the live `project` handle; mismatch
  returns new `MutationError` code `wrong_project` naming both projects and
  never touches the ticket. Unbound returns `no_project`.

`ensure_ticket_project_bootstrapped` (the existing gate shared by
`save_and_publish`, reconcile, and the runner's `WorkGate`) first calls
`ensure_ticket_in_active_project` before bootstrapping/working. This single
choke point makes work/runtime obey the active binding.

**D2 — Board scoping.** `AppServices::board()` lists tickets, then filters to
tickets whose effective project equals the live active binding. When unbound,
no tickets are returned (the create-project screen is shown). Summaries and
sorting are unchanged.

**D3 — Ticket entry-point scoping.** `ticket_detail`, `advance`, `approve`,
`escalate`, `resume`, `open_session`, and `stop_sessions` call
`ensure_ticket_in_active_project` after loading the ticket; `transcript` loads
the ticket and applies the same guard before serving transcript data.
`files.rs` already serves only the active project's `openspec/` tree. Internal
`save_and_publish` trigger preparation and bootstrapping gates also inherit D1.
`attach_drafted_proposal` and `refresh_ready_inputs` are internal to reconcile
and inherit reconcile's D5 filter.

**D4 — Per-project change-id reservation.** `derive_change_id(project, title)`
now builds its linked-id set from tickets whose effective project equals
`project` only (the target project directory's own `openspec/changes/` half is
already scoped). Two projects can reserve the same title-derived id
independently.

**D5 — Reconcile and runner scoping.** `reconcile_once` snapshots the live
active binding and skips any ticket not in that project before refreshing ready
inputs, attaching drafts, or publishing triggers. The runner's `WorkGate`
(D1's `ensure_ticket_project_bootstrapped`) refuses triggers for non-active
tickets without opening sessions or sending prompts; stale/queued triggers are
consumed and reconcile re-derives them when their project becomes active again.
When active project changes, a board refresh event is published.

**D6 — Project listing and activation.**
- `AppServices::available_projects()` scans `projects_root` for directories with
  valid project names, excludes pending/incomplete folders carrying a pending
  marker, sorts by name, and returns `Vec<ProjectData>`. Included in `BoardData`
  as `projects` (`#[serde(default)]` for compatibility).
- `AppServices::activate_project(name)` validates the name (`invalid_name`),
  requires a projects root (`no_projects_root`), verifies
  `<root>/<name>` exists as a directory (`project_not_found`), bootstraps
  missing project pieces (`project_bootstrap` on failure, binding unchanged),
  then persists `factory_state.active_project`, swaps the live `project`
  handle, publishes `BoardEvent::Refresh`, and returns `ProjectData`. Runs under
  `binding_lock` so it serializes with `create_project`.
- API: `GET /api/projects` returns `Vec<ProjectData>`; `POST
  /api/projects/{name}/activate` calls `activate_project`. Server fns:
  `activate_project(name)` (and board carries the list).
- Error mapping: `wrong_project` -> 409 CONFLICT; `project_not_found` -> 404
  NOT_FOUND. `MutationError` docs updated.

**D7 — Board project strip UI.** The project strip shows the active path, lists
available projects from `BoardData.projects` as switch controls, and keeps the
existing New project form. Activating a project calls the server fn, resets
project notices/errors, and refetches the board so the ticket columns converge
on the newly active project's stories. Existing create-project progress behavior
is preserved.

**D8 — Legacy rows.** An unstamped legacy ticket's effective project is
`boot_binding` (unchanged addressing). If the live active binding is a
different project (for example after boot-binding A -> create B), the legacy
ticket is hidden/refused like any other non-active ticket; it remains addressable
when its boot project is active.

## Risks / Trade-offs

- **Existing tests that expected cross-project reads after a switch** (e.g.
  `switching_projects_keeps_old_tickets_addressing_their_folder`,
  `a_legacy_ticket_reads_the_boot_binding_not_the_live_one`) assert previous
  behavior. They will be updated to assert the new isolation semantics while
  still proving ticket addressing follows the ticket stamp / boot fallback
  within its own active context.
- **Project list sees folders not created by unicron** -> only valid project
  names with a directory are listed; activation bootstraps missing pieces, and
  pending-marker folders are excluded. A user-created valid-name folder under
  the projects root becomes activatable by design (the root is the project
  registry).
- **Switch during an in-flight step** -> the running step finishes in its
  stamped project (already open); no new trigger/step runs for that project
  while inactive.
- **No path canonicalization** -> comparisons use the exact binding path strings
  written at creation/boot; both sides originate from the same config/root
  resolution, matching existing stamp semantics.

## Open Questions

(none)
