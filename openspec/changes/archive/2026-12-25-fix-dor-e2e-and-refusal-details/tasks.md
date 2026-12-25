# Tasks

## 1. Definition of Ready optional suite and refusal details

- [x] 1.1 Update `validate_planned_suite` in `crates/core/src/gate.rs` so non-required suites accept omission or explicit not-applicable entries while still rejecting invalid named paths, and make refusal messages name the missing field, offending path, or blocker reason.
- [x] 1.2 Add core gate tests for a non-dashboard ticket with an explicit not-applicable browser E2E suite, invalid optional paths naming the offending path, and required-suite detail messages; verify with `cargo test -p unicron-core gate::tests`.

## 2. Ticket detail and board drill-down

- [x] 2.1 Add `GateRefusalDto` and a serde-defaulted `definition_of_ready_refusal` field to `TicketDetail` in `crates/server/src/dto.rs`, populate it from the latest refused Definition of Ready gate result in `crates/server/src/state/mod.rs`.
- [x] 2.2 Render a Definition of Ready refusal section with every unmet criterion and timestamp in `crates/server/src/app/board.rs`, and add a board unit test plus an API detail test.
- [x] 2.3 Verify targeted mapping, board, and API tests pass.

## 3. Prompt clarification

- [x] 3.1 Clarify the verification-plan shape prompt in `crates/orchestrator/src/runner.rs` that optional browser E2E may be omitted or explicitly marked not applicable, and update the prompt test.

## 4. Documentation and verification

- [x] 4.1 Update specs for ticket-management, kanban-board, and agent-orchestration; validate with `openspec validate fix-dor-e2e-and-refusal-details --strict`.
- [x] 4.2 Run `cargo fmt --all --check`, workspace clippy with `-D warnings`, hydrate clippy, and `cargo test --workspace`.
- [ ] 4.3 Archive the change, commit on the change branch, push, open a PR, merge it, and rebuild/restart the running Unicron app so the stuck ticket advances.
