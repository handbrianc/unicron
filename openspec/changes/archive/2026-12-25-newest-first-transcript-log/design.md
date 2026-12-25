# Design

## Context

`crates/server/src/app/board.rs` renders transcript entries through
`normalized_messages`, which filters unrenderable rows and sorts timed
messages oldest-first by `TranscriptMessage.at`, leaving untimed entries at
the end. Both the main transcript pane and embedded subagent child transcripts
use this helper. Server-side transcript mapping and API responses intentionally
return entries oldest-first, and that contract stays unchanged.

## Goals / Non-Goals

**Goals:**
- Show the newest transcript entry at the top of the pane.
- Keep non-chronological server output normalized deterministically.
- Keep blank-row suppression and relative order of untimed entries at the end.

**Non-Goals:**
- Do not change server transcript API ordering, mirror storage, or snapshot
  format.
- Do not change best practices audit record ordering.

## Decisions

### D1 — Reverse only the UI display order

Change `normalized_messages` to sort timed entries descending by timestamp
(newest first) while keeping untimed entries in their original relative order
at the bottom. The existing `compare_transcript_timestamps` helper remains
oldest-first for the server mapping paths. No new selector or markup is
needed; the same `.messages` / `.msg` elements render in the new order.

## Risks / Trade-offs

- Live transcript updates now prepend at the top, which can shift content
  under the reader. This matches the requested newest-first transaction-log
  behavior and keeps the latest entry visible without scrolling.
