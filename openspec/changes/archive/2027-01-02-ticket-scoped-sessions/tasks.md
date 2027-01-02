# Tasks

## 1. Core session model and ledger

- [x] 1.1 Add migration `0017_ticket_scoped_sessions.sql` for session directory and role/model history.
- [x] 1.2 Extend `StoredSession`, `SessionStore` with `latest_open_for_ticket`, `record_opened_in`, `record_switch`, and history loading; implement in Postgres and in-memory stores.
- [x] 1.3 Add core tests for ticket-scoped latest-open, directory recording, and switch history.

## 2. Gateway and runner

- [x] 2.1 Add `switch_agent` to `SessionGateway`, OpenCode gateway, and in-memory gateway; update test doubles.
- [x] 2.2 Add `SessionScope` config enum and `UNICRON_SESSION_SCOPE` env knob (ticket default, role fallback) with tests.
- [x] 2.3 Wire `RunnerOptions.session_scope` and implement ticket-scoped reuse: directory check, agent/model switching before needfulness, gone-session fallback, switch-failure stages, ledger switch recording.
- [x] 2.4 Update runner tests and add tests for ticket-scoped reuse across roles, switching, gone sessions, and role-scope fallback.

## 3. Server admission, mirror, UI, stub

- [x] 3.1 Implement ticket-wide admission/in-flight checks and reusable lookup in ticket scope; preserve role scope.
- [x] 3.2 Implement manual `open_session` shared-session reuse with explicit `fresh` option; update API/fn request.
- [x] 3.3 Persist directory/switch updates through the server finalizer; merge current role/model/history into session DTOs; add `role_history` and board rendering.
- [x] 3.4 Render `agent-switched` transcript entries with dedicated styling.
- [x] 3.5 Add `/api/session/{id}/agent` to the OpenCode stub and emit the transcript entry.
- [x] 3.6 Update server/mirror/core Postgres tests and add ticket-scoped behavior coverage.

## 4. Specs and verification

- [x] 4.1 Sync delta specs into `openspec/specs/` and archive the change.
- [x] 4.2 Run `cargo fmt --all --check`, `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`; commit on the branch and open a stacked PR.
