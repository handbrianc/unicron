# Tasks

## 1. Board refresh coordination

- [x] 1.1 Add a coalescing board refresh state in
      `crates/server/src/app/board.rs` (single in-flight request, queued
      follow-up, loop until idle) and route every `refetch_board` call site
      through the shared helper.
- [x] 1.2 Add unit tests for the board refresh state transitions and coalesced
      follow-up behavior.

## 2. Live drill-down refresh

- [x] 2.1 Thread the open `detail` signal and coalesced detail refresh state
      into `connect_events`; on board-affecting live events refresh both board
      and open drill-down, keeping `TranscriptUpdated` transcript-only.
- [x] 2.2 Guard detail responses by current ticket id and guard
      `open_detail_action` against racing responses, so a stale fetch cannot
      overwrite another ticket and live hints never open a closed drawer.
- [x] 2.3 Route local action detail refreshes through the same helper.

## 3. Browser E2E coverage

- [x] 3.1 Extend `e2e/tests/board.spec.ts` to verify an open drill-down
      updates on live state changes and a closed drill-down stays closed.
- [x] 3.2 Extend the Compose full-flow test to assert the board card and open
      drill-down follow orchestrator-driven stages without reloading or
      reopening the drawer.

## 4. Verification

- [x] 4.1 Run focused `unicron-server` unit/integration tests, workspace
      `cargo test`, `cargo clippy`, and `cargo fmt --check`.
- [x] 4.2 Run the board Playwright suite and the Compose full-flow Playwright
      suite against the updated build.
