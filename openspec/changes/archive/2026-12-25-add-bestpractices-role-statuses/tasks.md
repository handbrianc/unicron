# Tasks

## 1. Domain and persistence statuses

- [x] 1.1 Extend `Status` in `crates/core/src/status.rs` with the twelve new role statuses, update `ALL`, `Display`, `next_pipeline` (leaving the existing automated chain unchanged), and `default_role` (none for the new statuses).
- [x] 1.2 Update `crates/core/src/pg/mod.rs` status name/parse mappings and add migration `crates/core/migrations/0008_role_statuses.sql` widening the `tickets.status` CHECK constraint.
- [x] 1.3 Update core tests for the expanded status vocabulary and unreachable role-lane iteration; verify `cargo test -p unicron-core`.

## 2. Board, wire DTO, and CLI

- [x] 2.1 Update `COLUMNS` in `crates/server/src/dto.rs` to nineteen columns in lifecycle order and add a pipeline-order constant/test tying the advance chain to `Status::next_pipeline`.
- [x] 2.2 Update `crates/server/src/app/board.rs` column labels for the new role statuses and make the advance target follow the existing pipeline order instead of adjacent display columns.
- [x] 2.3 Update CLI/board status tests and server API expectations affected by the nineteen-column list.

## 3. Specs and E2E coverage

- [x] 3.1 Update the kanban-board and ticket-management specs with the role-status column contract and delta evidence.
- [x] 3.2 Update browser E2E column expectations from seven to nineteen columns, including labels/data-column slugs.
- [x] 3.3 Run `openspec validate add-bestpractices-role-statuses --strict`, workspace tests, workspace/hydrate clippy, fmt, and a local SSR render check of all nineteen columns.
- [x] 3.4 After the operator reviews the outcome, sync the delta specs into `openspec/specs/`, archive the change, commit on the change branch, push, and open a PR.
