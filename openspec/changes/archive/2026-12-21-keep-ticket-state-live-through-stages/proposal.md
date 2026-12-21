# Proposal

## Why

As a ticket moves through the factory pipeline, the orchestrator emits bursts
of state changes (proposed, ready, implementing, verifying, done, or blocked).
The board fires a separate uncoordinated refetch for every live hint, so an
older response can overwrite a newer one and leave a column showing stale
state until the user reloads. In addition, an open ticket drill-down never
refetches on live events, so a ticket's status chip, escalation, sessions,
test results, and intent proof stay stale until the drawer is closed and
reopened or the page is refreshed.

## What Changes

- Coalesce and serialize board refetches so a burst of live events produces at
  most one in-flight board request and always finishes with the latest state,
  preventing out-of-order responses from regressing the board.
- Refresh the open ticket drill-down on live ticket and session events without
  opening it when closed, and guard responses so a slow fetch cannot overwrite
  a different ticket the user has since opened.
- Keep the existing SSE/NATS fan-out and API paths unchanged; the UI consumes
  the same hints but applies them reliably.
- Add unit coverage for refresh coalescing and browser E2E coverage that keeps
  the board open while the orchestrator drives a ticket through every stage
  and while the drill-down is open.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `kanban-board`: live updates now guarantee the board converges on the latest
  ticket state through rapid multi-stage transitions, and an open drill-down
  follows live state changes without closing or reloading.

## Impact

- UI: `crates/server/src/app/board.rs` refresh handling and unit tests.
- E2E: Playwright board and Compose full-flow suites.
- No new endpoints, DTOs, database migrations, or server protocol changes.
