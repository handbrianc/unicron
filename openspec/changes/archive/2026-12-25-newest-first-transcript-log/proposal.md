# Proposal

## Why

The ticket drill-down's transcript log currently renders entries oldest-first,
so the latest messages sit at the bottom and require scrolling as a session
runs. Operators watching a live session need the most recent entry immediately
visible at the top.

## What Changes

- Render the transcript pane in reverse chronological order (newest entry at
  the top), including live updates and inline subagent child transcripts.
- Keep the server's transcript API contract unchanged (still oldest-first);
  only the board UI presentation changes.
- Update the board spec, unit test, and browser E2E coverage for the new
  display order.

Non-goals: changing transcript storage, API ordering, snapshot fallback
ordering, or best practices audit ordering.

## Capabilities

### New Capabilities

### Modified Capabilities

- `kanban-board`: the transcript pane displays normalized messages
  newest-first rather than oldest-first.

## Impact

- `crates/server/src/app/board.rs`: UI ordering in `normalized_messages` and
  unit test expectations.
- `e2e/tests/board.spec.ts`: transcript locator order expectations.
- `openspec/specs/kanban-board/spec.md`: transcript display ordering
  requirement.
