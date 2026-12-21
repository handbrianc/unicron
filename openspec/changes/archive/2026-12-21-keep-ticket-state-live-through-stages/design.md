# Design

## Root causes

1. **Uncoordinated board refetches.** The hydrated island starts a fresh
   `get_board` request for every SSE hint (`refetch_board`), and actions trigger
   the same helper. Bursts of orchestrator events (a runner step publishes
   several domain events through the NATS bridge) produce concurrent requests;
   responses can arrive out of order, so an older snapshot overwrites a newer
   one and the card appears stuck in an earlier stage.
2. **Open drill-down is never refreshed by live hints.** The SSE handler only
   refetches the board; the open `TicketDetail` signal is refreshed only after
   local card/detail actions. Runner-driven status changes, escalation, new
   sessions, test results, and intent proofs stay stale until the drawer is
   closed and reopened or the page reloads.

The server event path itself is already complete: API mutations publish
`BoardEvent` directly, the orchestrator's `NatsEventFanout` publishes every
persisted domain event on `factory.ticket.<id>.<event>`, and
`real.rs::nats_bridge` turns those subjects into `BoardEvent::TicketUpdated`
frames on the SSE stream. No server protocol change is needed.

## Coalesced board refresh

Add a `BoardRefreshState` beside the existing transcript refresh state in
`crates/server/src/app/board.rs`:

- at most one `get_board` request is in flight per island;
- hints arriving while in flight set a queued flag;
- when the in-flight request finishes, a queued hint starts exactly one
  follow-up request against the latest server state; the loop repeats until
  no hint is queued.

That ordering guarantee means the last applied board snapshot is fetched
after the last live hint, regardless of burst size. All refetch sites (SSE
handler, connect, local actions, project creation, transcript poll) go through
one helper carrying the shared state. Existing transcript refresh coalescing
stays unchanged.

## Live drill-down refresh

Thread the `detail` signal and a small coalesced detail-refresh state into
`connect_events`. Board-affecting events (`TicketCreated`, `TicketUpdated`,
`SessionActivity`, `Refresh`) refresh the board and, when a drill-down is open,
its ticket detail. `TranscriptUpdated` remains transcript-only.

The detail refresh helper:

- reads the currently open ticket id at request time and skips when closed,
  so live events never open a drawer;
- coalesces concurrent hints with the same in-flight/queued pattern;
- applies a response only when the open drill-down still has the requested id,
  so a slow fetch cannot replace a different ticket opened meanwhile and a
  "not found" response only closes the matching drawer.

Local actions reuse the same helpers instead of raw one-shot refreshes, and
`open_detail_action` applies the same current-id guard against a racing
refresh after switching cards.

## Verification

- Unit tests cover the refresh state's in-flight/queued transitions and
  coalescing loop behavior in `board.rs`.
- Playwright board suite adds a drill-down live-update case (external API
  state change while the drawer is open updates status/escalation without
  reload; closed drawer stays closed).
- Compose full-flow E2E keeps the board open across orchestrator-driven stages
  and asserts the card and the open drill-down follow status, escalation, and
  completion without navigation or reopening the drawer.
