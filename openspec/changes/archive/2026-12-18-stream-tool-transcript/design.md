# Design

## Context

See `proposal.md` — Why. Live probing of OpenCode 2.5.1 established the wire
shapes this design builds on:

- Assistant messages carry `content` parts: `text`, `reasoning`, and `tool`.
  A tool part's `state.status` is `streaming` (`input` raw string), `running`
  (`input`, optional `metadata`), `completed` (`input`, `content` blocks,
  optional `metadata`), or `error` (`input`, `error`, optional `content` and
  `metadata`).
- A running shell tool's metadata carries `shellID`. Current output is read
  from `GET /api/shell/:id/output?cursor=<byte>&limit=<bytes>` with location
  context via `x-opencode-directory: <percent-encoded directory>`; the
  response is `{location, data: {output, cursor, size, truncated}}`. There is
  no per-line shell SSE event (only `shell.created`, `shell.exited`,
  `shell.deleted`, and one `session.tool.progress` when the shell starts), so
  live shell lines require reading the output endpoint.
- The `subagent` tool completes immediately with a boilerplate content text and
  `metadata: {sessionID, status: "running"}` pointing at the child session.
  The child session streams ordinary `session.*` events under its own
  sessionID; `experimental.job.updated` carries `{info: {kind: "subagent",
  sessionID: <parent>, childSessionID: <child>, status}}` (and `kind: "shell"`
  job updates). Child transcripts are readable through the normal message
  endpoint.
- The relay currently subscribes only to text/reasoning/completed-tool events
  and only for sessions in the ticket registry, so child events and tool
  streaming events are dropped.

`openspec/specs/session-linkage/spec.md` requires live inline transcripts that
update while generating and that viewing stays passive.

## Decisions

### D1 — Structured transcript parts, not rendered HTML

`TranscriptMessage` keeps its existing `{id, role, text, at}` fields (for
backward-compatible API consumers and the mirrored fallback) and adds
`parts: Vec<TranscriptPart>` where `TranscriptPart` is internally tagged by
`type` with `text`, `reasoning`, `tool`, and `subagent` variants. Tool parts
carry `id`, `name`, `status`, `input` (preformatted string), `output`,
`error`. Subagent parts carry `id`, `name`, `status`, `description`, `agent`,
`prompt`, `session_id`, `transcript` (nested `Vec<TranscriptMessage>`), and
`error`. The UI renders parts when present and falls back to `text` otherwise;
the WASM hydrate build needs no heavy JSON dependency (serde_json is already a
shared dependency, but parts are plain strings/vecs).

`TranscriptData` gains `live: bool`: true while the linked session is
generating or any embedded subagent child session is active. `generating`
keeps its existing meaning (the linked session's registry state).

Unknown content part kinds continue to be ignored (as today), preserving the
existing resilience to API drift.

### D2 — Passive read enriches running shell tools and subagent transcripts

`AppServices::transcript` continues to read messages with
`list_messages(session_id)`; on success it maps each message into a structured
`TranscriptMessage` with an async mapping helper:

- `text`/`reasoning` parts map directly.
- Regular tool parts map name, status, input (pretty JSON, or raw partial
  input for `streaming`), output (joined text of `content` blocks), and error
  message.
- For a `running` shell tool whose metadata has `shellID`, the server reads
  `GET /api/shell/:id/output?cursor=0&limit=1048576` (location directory from
  the session detail, fetched lazily and cached for the read) and uses the
  returned output. Failures are best-effort: the tool still renders without
  output.
- For a `subagent` tool whose metadata (or input) names a child session, the
  server reads the child's messages via `list_messages(child_id)` (bounded
  recursion depth to prevent runaway nesting), maps them recursively, and
  embeds them as the subagent part's transcript. Subagent status reflects the
  child: `error` from the tool state, `running` while the child is in
  `list_active_sessions`, `completed`/`error` from the child transcript's
  terminal idle message once active work stops.
- `list_active_sessions` is read once to compute both subagent status and
  `TranscriptData.live` (recursively checking embedded child session ids).

All calls are GET reads; nothing is posted to OpenCode (passive viewing).

### D3 — Relay publishes update hints for all streaming and child events

Extend `KnownEvent` in `unicron-opencode-client` with the missing typed kinds
used by the relay: `session.tool.input.delta` (`delta`), `session.tool.durable`
(`data` value), `session.message.content.updated` (`messageID`, `content`
value array), and `experimental.job.updated` (job info with
`sessionID`/`childSessionID`/`kind`/`status`). The `Event` untagged fallback
still passes any truly new kinds through as `Unknown`.

The relay keeps a child→parent session map in its task loop. It records
parent/child pairs from `session.created` (`parentID`) and
`experimental.job.updated` (`info.sessionID` + `childSessionID`). On content
movement events, it resolves the event's session to the linked parent ticket:

1. if the session is directly linked in the registry, publish
   `TranscriptUpdated` for it;
2. otherwise, resolve its parent (cached map, else `get_session(child)`'s
   `parent_id`), walking up at most a few ancestors, and publish
   `TranscriptUpdated` for the linked parent session (the transcript pane's
   transcript embeds child output).

Triggering events include all text/reasoning events, all tool streaming events
(`input.started/delta/ended`, `called`, `progress`, `durable`,
`success/failed`), `message.content.updated`, `experimental.job.updated`, and
all content events from a mapped child session. Shell job updates also trigger
the parent's transcript refetch. Activity (`generating`) tracking stays keyed
to directly linked sessions; child activity is covered by `live` and polling.

### D4 — Passive polling while the transcript is live

Because shell output has no per-line SSE event, the hydrated board polls
`get_transcript` on a short interval (about 750 ms) while the transcript pane
is open and the latest `TranscriptData.live` is true, and stops once `live`
is false. SSE-driven refetches remain the primary path for text, tool-input,
and child-session updates; polling fills in shell output lines and recovers
from missed hints. Polling performs only the same passive GET transcript read.

### D5 — UI renders structured blocks while preserving existing selectors

`transcript_view` keeps `.transcript`, `.messages`, `.msg`, `.msg-{role}`,
`.msg-role`, and `.msg-text` for user/plain messages so existing E2E checks
stay valid. Assistant messages render their parts:

- `.part-text` for text blocks,
- `.part-reasoning` (labelled) for reasoning,
- `.part-tool` with `data-status` showing tool name, status badge, input,
  output, and error,
- `.part-subagent` showing agent/description/status, the child transcript
  nested in `.subagent-messages` (rendered recursively with the same message
  view), and child tool blocks streaming inside it.

Live parts show a status marker/class for streaming/running states.

### D6 — OpenCode client shell-output method

Add `OpenCodeClient::get_shell_output(shell_id, cursor, limit, directory)`
performing GET `/api/shell/{id}/output` with `cursor`/`limit` query
parameters and `x-opencode-directory` set to the percent-encoded directory
(encodeURIComponent-style: unreserved `A-Za-z0-9-_.~` left as-is, everything
else `%XX`). Decode the `{data}` envelope into the existing `ShellOutput`
type.

### D7 — Stub and test strategy

Extend `stub_opencode.rs` with:

- shell output endpoint `GET /api/shell/{id}/output` backed by per-shell
  output state; emitted `session.tool.input.started/delta/ended`, `called`,
  `progress` (with `shellID`), `success` tool states over time; and shell job
  updates, so a running tool's output grows across polls.
- a subagent simulation: tool part with `metadata.sessionID` pointing at a
  child session stored in the stub, child messages that stream/append over
  time, and `experimental.job.updated` events, configurable through
  `/stub/emit` (e.g. `tool`/`subagent` triggers) so Playwright can observe
  the transcript pane update as output streams in.

Unit/integration tests cover event decode for the new event kinds, shell
output client request (wiremock: query, header, decode), server transcript
mapping/enrichment (tool statuses, reasoning, shell live output, subagent
child transcript, live flag), relay child→parent mapping and update hints
(using a stub HTTP server), and the browser E2E asserts tool and subagent
output appear/stream in the transcript pane without reload.

## Risks

- **API drift**: all new wire types remain backward compatible via
  `Unknown(Value)` fallback; enrichment failures degrade to partial rendering
  rather than failing the transcript.
- **Polling load**: polling is scoped to an open pane while `live` is true;
  finished transcripts make no repetitive reads.
- **Deep nesting**: child transcript recursion is depth-bounded (e.g. 2
  levels) to avoid runaway calls.
- **Privacy/safety**: transcript reads remain passive; shell output uses the
  same location context as the session, and no query parameters are injected
  outside the documented endpoint.
