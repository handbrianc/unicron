# Tasks

- [x] 1.1 Add `AppServices` active-project helpers (`ticket_project`,
  `ticket_in_project`, `active_project_or_refuse`,
  `ensure_ticket_in_active_project`) and `wrong_project` error code.
- [x] 1.2 Gate `ensure_ticket_project_bootstrapped` on the active project so
  runner work gates, trigger preparation, and reconcile refuse non-active
  tickets.
- [x] 1.3 Filter `AppServices::board()` to tickets belonging to the active
  binding (empty while unbound).
- [x] 1.4 Scope `derive_change_id` linked-id collision set to the target
  project only.
- [x] 1.5 Add active-project guards to `ticket_detail`, `advance`, `approve`,
  `escalate`, `resume`, `open_session`, `stop_sessions`, and `transcript`.
- [x] 1.6 Scope `reconcile_once` to the active project (skip other projects'
  tickets before draft refresh/attach/trigger work).
- [x] 1.7 Add `available_projects()` and `activate_project(name)` under
  `binding_lock` with bootstrap/persist/swap/refresh semantics; include
  `projects` in `BoardData`.
- [x] 1.8 Add `GET /api/projects` and `POST /api/projects/{name}/activate`,
  server fn `activate_project`, and API error mappings
  (`wrong_project` 409, `project_not_found` 404).
- [x] 2.1 Update the board project strip to list available projects and activate
  one, refetching the board; preserve create-project progress and form behavior.
- [x] 2.2 Add CSS for the project switch controls consistent with the existing
  project strip.
- [x] 3.1 Add server API/unit tests: board filters to active project; creating
  project B hides A's tickets; B ticket creation reserves its own change id and
  directory; cross-project detail/mutation/session/transcript refused; project
  list and activation (including errors, bootstrap failure, persistence);
  switching back restores A's tickets; change-id independence per project.
- [x] 3.2 Add orchestrator/runner tests: work gate refuses non-active ticket;
  reconcile skips non-active tickets; active ticket session addresses its stamp.
- [x] 3.3 Update existing server tests that asserted cross-project reads after a
  switch to assert isolation semantics.
- [x] 3.4 Add browser E2E coverage for creating a second project (empty board),
  new ticket in the active project only, and switching between existing
  projects showing independent story sets.
- [x] 4.1 Update `openspec/config.yaml` implemented baseline with the project
  isolation behavior.
- [x] 4.2 Run `cargo fmt --check`, `cargo clippy --workspace --all-targets`,
  `cargo test --workspace`, and the local browser E2E suite.
- [x] 4.3 Sync specs into `openspec/specs/` via archive and open the PR.
