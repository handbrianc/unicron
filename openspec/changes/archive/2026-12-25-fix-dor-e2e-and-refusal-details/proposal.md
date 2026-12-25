# Proposal

## Why

A live Pong run stalled in `ready` even though its pinned Python toolchain was
provisioned and its unit and integration suites were runnable. The
planner/gatekeeper marked the optional browser E2E suite as not applicable
(`command: "n/a"`, `runnable: false`, empty `test_paths`) because the ticket is
a desktop game and not dashboard-facing. The Definition of Ready gate validated
that optional suite as if it were required and refused the ticket with
browser-E2E path and runnability criteria. The refusal was recorded only in
gate results and events and was not exposed by the ticket detail API or the
board drill-down, so the operator saw a ticket stuck in `ready` without an
explained cause.

## What Changes

- Treat browser E2E as optional when the ticket is not dashboard-facing: an
  omitted suite or an explicitly non-applicable suite SHALL NOT refuse the
  Definition of Ready, while any listed optional `test_paths` must still remain
  repository-relative and invalid paths still refuse.
- Keep required suites strict (unit and integration always; browser E2E when
  dashboard-facing) and make refusal criteria more specific, naming the suite,
  missing field, offending invalid path, or recorded blocker reason.
- Expose the latest refused Definition of Ready evaluation on `TicketDetail`
  and render its unmet criteria and timestamp in the ticket drill-down, so
  readiness failures are visible where the operator watches the ticket.
- Clarify planner/gatekeeper prompts that optional browser E2E may be omitted or
  explicitly marked not applicable.
- Update the ticket-management, kanban-board, and agent-orchestration specs and
  their tests.

Non-goals: changing Definition of Done rules, auto-approving proposals, adding
database migrations, or altering the ready-ticket reconciliation trigger path.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `ticket-management`: Definition of Ready accepts explicitly non-applicable
  optional browser E2E suites, keeps invalid optional paths refused, and
  records and surfaces detailed refusal criteria.
- `kanban-board`: the ticket drill-down shows the latest Definition of Ready
  refusal criteria and timestamp.
- `agent-orchestration`: verification-plan prompt shape tells agents optional
  browser E2E may be omitted or marked not applicable.

## Impact

- `crates/core/src/gate.rs`: optional-suite validation and more specific unmet
  criteria.
- `crates/server/src/dto.rs`, `crates/server/src/state/mod.rs`,
  `crates/server/src/app/board.rs`: expose and render the latest Definition of
  Ready refusal.
- `crates/orchestrator/src/runner.rs`: clarify optional browser E2E in the
  verification-plan prompt shape.
- Tests in core gate, server board/API, and orchestrator prompt coverage.
