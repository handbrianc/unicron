# Proposal

## Why

The ticket drill-down transcript shows the conversation parts and run markers
but not which model or effort level produced an assistant turn. OpenCode
records the active model and its `variant` (the effort-level selector, e.g.
`low` or `default`) on every assistant message and writes a `model-switched`
message with the old and new model references whenever the session model
changes. The dashboard drops that information: assistant messages lose their
`model` field during mapping, and `model-switched` entries render as blank
message boxes.

Operators and reviewers need to see the model and effort level directly in
the transcript, including a clear from → to record when a session changes
model or effort (for example when a selection turn switches the session and
restores the task model).

## What Changes

- Carry model and effort metadata from OpenCode into transcript messages:
  assistant entries expose the model they ran under; `model-switched` entries
  expose both the previous and current model and effort.
- Render the model and effort on assistant messages in the transcript pane,
  and render `model-switched` entries as a distinct change notice showing the
  previous and new model and effort.
- Persist the metadata in transcript entries (and in stop snapshots) so the
  mirrored fallback for a closed session retains assistant model/effort and
  model-switch records.
- Extend the OpenCode stub and tests (server API, mapper, E2E UI) to cover
  live transcripts, model-switch notices, and the closed-session fallback.
- Update the session-linkage specification, README, and OpenSpec project
  context.

Out of scope: changing model selection/switching behavior, adding effort
controls to the UI, showing token usage or cost in the transcript, or
changing the OpenCode client event stream.

## Capabilities

### New Capabilities

### Modified Capabilities

- `session-linkage`: transcripts now include the model and effort level for
  assistant turns and record model/effort changes from previous to new.

## Impact

- `crates/core/src/ports.rs` (and `lib.rs`): optional model/previous-model
  metadata on `TranscriptEntry`; JSONB payloads stay backward compatible via
  serde defaults.
- `crates/server/src/dto.rs`: transcript message model DTO and display
  helpers.
- `crates/server/src/state/mapping.rs` and `crates/server/src/state/mod.rs`:
  live message mapping, persisted snapshot entries, and fallback mapping.
- `crates/server/src/app/board.rs` and `crates/server/assets/board.css`:
  transcript model/effort display and model-switch rendering.
- `crates/server/examples/stub_opencode.rs`, `crates/server/tests/api.rs`,
  and `e2e/tests/board.spec.ts`: stub support and test coverage.
- Existing test fixtures constructing `TranscriptEntry` gain the optional
  fields; no database migration is required.
