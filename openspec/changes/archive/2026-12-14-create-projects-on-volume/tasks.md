# Tasks

## 1. Config: projects root

- [x] 1.1 `ProjectsConfig { root: Option<PathBuf> }` (`[projects]` section,
      `deny_unknown_fields`), env override `UNICRON_PROJECTS_ROOT` (empty =
      unset), provenance `ConfigSources.projects`, relative resolution against
      `config_dir`, accessor `projects_root()`. `validate` accepts a config
      with `[project] path` **or** `[projects] root` and refuses with a
      message naming both surfaces otherwise. Unit tests: file value, env
      override, empty-env fallthrough, either-or validation, relative
      resolution, provenance reporting.

## 2. Core: ticket project stamp + factory-state store

- [x] 2.1 `Ticket.project: Option<String>` (absolute path), set by ticket
      creation callers; serde round-trips; `None` default keeps legacy
      payloads deserializing.
- [x] 2.2 Migration `0004_project_binding.sql`: `tickets.project TEXT NULL` +
      the single-row `factory_state` table (design D6).
- [x] 2.3 `FactoryStateStore` port (`get_active`/`set_active`) with Pg
      (`PgFactoryStateStore`) and in-memory implementations; compile-checked
      queries (`.sqlx` cache refreshed).
- [x] 2.4 `SessionRequest.directory: Option<String>`; struct literals updated
      workspace-wide (in-memory gateway ignores it).

## 3. Orchestrator: per-ticket addressing

- [x] 3.1 Gateway: session `location` from `SessionRequest.directory`, the
      constructor directory as fallback. Unit tests: a stamped request wins;
      an unstamped request uses the constructor directory.
- [x] 3.2 Runner: draft snapshot/attach, `resolve_new_change_dir`, and the
      verifier results attach resolve the root as `ticket.project` →
      `RunnerOptions.factory_root` → none. Unit tests: a stamped ticket
      addresses its own folder even when the boot root differs; unstamped
      legacy behavior unchanged.

## 4. Server: binding handle, boot resolution, create-project

- [x] 4.1 `ProjectHandle` in state (`Arc<RwLock<Option<PathBuf>>>`,
      `get`/`set`); `AppServices.project` replaces `project_path`; all
      readers snapshot (`change_dir_for`, `derive_change_id`, `files.rs`,
      `ticket_detail`).
- [x] 4.2 Boot resolution in `real::start` (design D2) with the pg store;
      unbound is legal when a root is configured; a persisted path whose
      directory vanished warns and falls through.
- [x] 4.3 `AppServices::create_project(name)` (design D5: name contract,
      refusal kinds, scaffold, persist, swap) + `POST /api/projects` + server
      fn `create_project` + `BoardData.project: Option<String>` +
      `TicketDetail.project` per-ticket. `create_ticket` without a binding is
      refused with guidance.
- [x] 4.4 Tests: name validation and refusals; create → binding swapped →
      second create switches → old ticket still addresses the old folder;
      boot resolution precedence (pin > persisted > file > none); unbound
      ticket-create refusal; api/proxy/link_back test fixtures updated to the
      handle field.

## 5. Board UI

- [x] 5.1 Create-project island state: form (name input + create button),
      error surfacing, success refetch; unbound board renders the form
      prominently; bound board shows the active project path and a new-project
      affordance.
- [x] 5.2 Styling consistent with the existing board css; SSR-only readable
      without JS.

## 6. Deployment + docs

- [x] 6.1 `docker-compose.yml`: named volume `projects:/projects`,
      `UNICRON_PROJECTS_ROOT: /projects`, drop `${PWD}` mount and
      `UNICRON_PROJECT_PATH` from `app` (e2e services unchanged).
- [x] 6.2 Dockerfile: baked config drops `[project] path` (the e2e app pins
      its factory via env; demo change stays at `/app/factory`).
- [x] 6.3 README: quickstart (projects are created on the volume via the
      dashboard; the repo is no longer the factory project), config surface
      (`[projects] root` / `UNICRON_PROJECTS_ROOT`), binding precedence.
- [x] 6.4 CLI: `project create <name>` subcommand (POST /api/projects) and
      `status`/`config check` project-line handling for the optional binding.

## 7. Proof

- [x] 7.1 `cargo fmt && cargo clippy --workspace` clean (both render
      configurations for the server crate).
- [x] 7.2 `cargo test --workspace` green.
- [x] 7.3 Compose E2E (stub stack) green, or the deviation documented.
