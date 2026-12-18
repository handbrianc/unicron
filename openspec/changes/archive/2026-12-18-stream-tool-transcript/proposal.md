# Proposal

## Why

The dashboard's transcript pane currently flattens each assistant message to
plain text and `[tool <name> — <state>]` markers, and refreshes only on
completed text/tool events. While an agent works, users cannot see what a tool
is doing (its input or streaming output), cannot read reasoning, and cannot
watch a subagent's child session as it produces output. The transcript pane is
meant to let a human observe the work as it happens inline on the board.

## What Changes

- Transcript DTOs gain structured parts per message: text, reasoning, tool
  blocks (name, status, input, output, error), and subagent blocks carrying the
  live child-session transcript. Existing `text` fields remain for backward
  compatibility and the mirrored fallback.
- The server's passive transcript read enriches running shell tools with live
  output from OpenCode's shell-output endpoint, embeds subagent child-session
  transcripts (resolved from the tool's `metadata.sessionID`), and reports
  whether any part of the shown transcript is still live.
- The event relay publishes transcript-update hints for all tool streaming
  events (input deltas, called, progress, durable, success/failed), content
  updates, background job updates, and child-session content events mapped to
  the linked parent session.
- The transcript UI renders reasoning, tool, and subagent blocks, nests the
  subagent child transcript inline, and polls passively while the transcript is
  live (handling shell output that has no per-line SSE event). Viewing stays
  strictly passive.
- The OpenCode client types the missing streaming/tool/job events and supports
  location-scoped shell output reads.
- The stub OpenCode server and tests simulate tool/subagent streaming for API
  and browser E2E coverage.

## Capabilities

### New Capabilities

### Modified Capabilities

- `session-linkage`: live inline transcripts now include streaming tool output,
  reasoning, and nested subagent output in addition to plain messages.

## Impact

- `crates/opencode-client`: event/message types, shell output client method,
  type-decode tests.
- `crates/server`: transcript DTOs and mapping, passive transcript read,
  relay event handling, board transcript view and hydration polling, CSS.
- `crates/server/examples/stub_opencode.rs`: simulate streaming tool and
  subagent output.
- `crates/server/tests/api.rs`, `e2e/tests/board.spec.ts`: API and browser E2E
  coverage.
- `openspec/specs/session-linkage/spec.md` after sync; OpenSpec context note.
