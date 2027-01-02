# session-linkage Specification

## Purpose

Factory tickets are executed by OpenCode agent sessions; this capability binds those sessions to tickets so any human can watch the work as it happens, inline on the board, and jump into the full OpenCode panels when needed.

## Requirements

### Requirement: Tickets link to their OpenCode sessions

Every OpenCode session opened for a ticket SHALL be linked to that ticket in
the durable session ledger before work is admitted, and the dashboard SHALL
show the ticket's linked sessions with model/effort metadata and the current
role plus recent role history. In ticket-scoped mode one shared session SHALL
remain linked once across its steps while its role/model/history update as the
ticket advances; a fresh session opens when no reusable open session exists,
the project directory differs, or the remote session is gone. Multiple
sessions per ticket remain supported after a closed session is replaced or
when the role-scoped fallback is configured.

#### Scenario: Session bound on creation

- **WHEN** an OpenCode session is opened for a ticket
- **THEN** a durable session-link row binds that session id to the ticket before work begins

#### Scenario: Multiple sessions per ticket

- **WHEN** a ticket replaces a closed session, needs a fresh session after a directory or remote-gone failure, or runs under role-scoped mode
- **THEN** each session is linked to the ticket and listed in the session ledger

#### Scenario: Reused ticket session is not duplicated

- **WHEN** a ticket advances statuses and reuses its shared open session across role steps
- **THEN** the session remains a single linked row for that ticket while its current role/model, role history, and step marker update

#### Scenario: Concurrent bind records one link

- **WHEN** two writers bind the same session id to a ticket concurrently
- **THEN** the ledger stores one link and does not duplicate session rows

### Requirement: Live inline transcripts

The ticket drill-down SHALL render the transcript of a linked session and
SHALL update it while that session is still generating. A transcript
snapshotted when a session is closed SHALL remain viewable from the ticket
afterwards, retaining the conversation prompts, assistant text, and run
markers (raw reasoning remains live-only as specified separately), and the
mirrored transcript SHALL keep receiving events for as long as the session is
live.

#### Scenario: Watching a generating session
- **WHEN** a user opens the transcript of a session that is currently running
- **THEN** new messages appear as they are generated without a manual reload

#### Scenario: Finished session
- **WHEN** a session has completed
- **THEN** its conversation transcript of prompts, assistant text, and run markers remains viewable from the ticket

#### Scenario: Snapshot survives the close
- **WHEN** a session linked to a ticket is closed and OpenCode discards its transcript
- **THEN** the transcript snapshotted before the close remains viewable from the ticket's drill-down with prompts, assistant text, and run markers

#### Scenario: Transient store error does not sever the mirror
- **WHEN** a session-close event cannot be recorded in the store (for example a transient database error)
- **THEN** the session stays watched and its subsequent events continue to be mirrored

### Requirement: Transcript viewing is passive

Viewing transcripts SHALL NOT send messages into, restart, or otherwise disturb the linked session.

#### Scenario: Viewer does not disturb the session
- **WHEN** a user opens and reads a generating session's transcript
- **THEN** the session continues uninterrupted and no viewer action is written to the session

### Requirement: Deep links to OpenCode

Each linked session that is still open in OpenCode SHALL offer a deep link
that opens that session in OpenCode. The OpenCode deep link SHALL be a
same-origin URL on the dashboard's own origin — served by the dashboard's
OpenCode proxy through its `/opencode/` UI mount with the session id in the
`session` query parameter — so it works from any browser location, without the
browser holding OpenCode's basic-auth credentials, and with OpenCode's relative
web UI assets loading fully. A closed session SHALL remain listed and keep its
durable transcript access, but SHALL NOT offer an OpenCode deep link, because
Unicron deletes the session from OpenCode when it closes it.

#### Scenario: Session deep link is shown
- **WHEN** a linked session that is not closed appears on the ticket drill-down
- **THEN** it shows an OpenCode deep link to that session at
  `/opencode/?session=<session-id>`

#### Scenario: Closed session has no dead deep link
- **WHEN** a linked session is closed
- **THEN** its row shows the closed state and offers no OpenCode deep link, while its transcript remains viewable

#### Scenario: Deep link works from any browser location
- **WHEN** a user opens the board from a machine other than the one running the OpenCode server and follows a live session's OpenCode deep link
- **THEN** the session opens through the dashboard's proxy, without a basic-auth prompt for OpenCode's password, and its interactive terminal WebSocket connects through the proxy

#### Scenario: Deep link loads the OpenCode UI assets
- **WHEN** the browser follows the deep link
- **THEN** the OpenCode page's relative scripts, WASM, and other assets resolve under the `/opencode/` mount and are served through the dashboard proxy as their real asset content, not the SPA HTML fallback

### Requirement: Transcripts show streaming tool and subagent output

The transcript pane SHALL render each assistant message's structured parts —
text, reasoning, and tool invocations — and SHALL expose tool input, tool
output, errors, and status as they become available while the session or a
subagent is still working. Subagent invocations SHALL show the child session's
transcript inline, updating as child output streams in. The server SHALL read
this data passively from OpenCode and SHALL update the pane automatically
without a manual reload while any shown work is live.

#### Scenario: Running tool output streams into the pane
- **WHEN** a linked session invokes a tool whose output is still being produced
- **THEN** the transcript pane shows the tool's name, status, input, and
  growing output without a manual reload

#### Scenario: Tool completion and error are shown
- **WHEN** a tool invocation completes or fails
- **THEN** its block shows the completed status, result output, or error
  message

#### Scenario: Reasoning is shown
- **WHEN** an assistant message contains reasoning content
- **THEN** the transcript renders it distinctly from the final response text

#### Scenario: Subagent output streams inline
- **WHEN** an agent launches a subagent and the child session produces text or
  tool output while the parent transcript is open
- **THEN** the subagent block shows the child transcript inline and updates as
  the child output streams in

#### Scenario: Finished subagent output remains viewable
- **WHEN** the child session has finished
- **THEN** its transcript remains viewable inside the parent subagent block

#### Scenario: Viewing remains passive while polling
- **WHEN** the transcript pane refreshes while work is live
- **THEN** it only reads transcript, session, and shell-output data and sends
  no prompts, tool calls, or other writes to the session

### Requirement: Mirrored transcripts omit raw reasoning

The transcript mirror SHALL persist assistant text streams and execution run
markers, and SHALL NOT create transcript entries for reasoning streams. Live
transcript reads from OpenCode SHALL continue to expose reasoning parts as
before. When the server serves the mirrored fallback (OpenCode unreachable or
closed), it SHALL omit reasoning entries from the response while retaining
prompts, assistant text, and run markers.

#### Scenario: Reasoning stream is not mirrored

- **WHEN** a tracked session emits a reasoning-ended event
- **THEN** no reasoning transcript entry is stored, while assistant text and
  run-marker entries continue to be mirrored

#### Scenario: Live reasoning remains visible

- **WHEN** a user views the live transcript of a session whose OpenCode
  messages contain reasoning parts
- **THEN** the pane still renders the reasoning parts distinctly from the
  response text

#### Scenario: Mirrored fallback omits reasoning

- **WHEN** the transcript API falls back to the mirrored store and the store
  contains pre-existing reasoning entries from older sessions
- **THEN** the response omits reasoning entries and still includes prompts,
  assistant text, and run markers

### Requirement: Transcripts show model and effort level

The transcript pane SHALL display the model and effort level for each
assistant message and SHALL record model changes as a transition from the
previous model and effort to the new one. OpenCode model references name the
provider and model id; the optional `#variant` (OpenCode's effort-level
selector) is displayed as the effort level, with `default` shown when the
variant is absent. The persisted transcript snapshot SHALL retain this model
metadata and model-switch records so the mirrored fallback for a closed
session shows them too.

#### Scenario: Assistant message shows its model and effort

- **WHEN** a linked session's assistant message carries a model reference
  from OpenCode
- **THEN** the transcript renders the model (`provider/id`) and its effort
  level (the variant, or `default` when absent) with that message

#### Scenario: Model change shows from what to what

- **WHEN** OpenCode's transcript contains a `model-switched` message with
  previous and current model references
- **THEN** the transcript renders a model-change entry showing the previous
  model and effort and the new model and effort

#### Scenario: Model switch without a previous reference

- **WHEN** a `model-switched` message has no previous model reference
- **THEN** the transcript renders the new model and effort without a from
  side

#### Scenario: Closed-session fallback retains model metadata

- **WHEN** a linked session is closed and its transcript is served from the
  mirrored snapshot
- **THEN** assistant entries retain their model and effort and model-switch
  entries retain the previous and new model and effort

### Requirement: Session rows show task model, effort, and persisted closed state

Every linked session SHALL display its role, session id, its task model
(`provider/model`), its effort level (the model reference's `#variant`, or
`default` when absent), and whether it is active, idle, or closed. A linked
session that is not closed SHALL also display its OpenCode deep link; a closed
session SHALL NOT display an OpenCode deep link. The closed state SHALL come
from the persisted session state so a session closed before a server restart
still shows as closed afterwards, and a session without a recorded model SHALL
still render with an explicit unknown-model indication rather than
disappearing.

#### Scenario: Session shows model and effort
- **WHEN** a ticket drill-down lists a session whose recorded task model is `litellm/deepseek-ai/DeepSeek-V4-Flash#high`
- **THEN** the session row shows the model `litellm/deepseek-ai/DeepSeek-V4-Flash` and the effort level `high`

#### Scenario: Session without a variant shows default effort
- **WHEN** a listed session's task model has no `#variant` suffix
- **THEN** its effort level is displayed as `default`

#### Scenario: Model-less historical session remains listed
- **WHEN** a listed session has no recorded model
- **THEN** the session row remains listed and visibly indicates the model is unknown

#### Scenario: Closed state survives a restart
- **WHEN** a session was closed before the server restarted and is loaded from persisted session state afterwards
- **THEN** the ticket drill-down still shows that session as closed rather than open and omits its OpenCode deep link

### Requirement: Transcript snapshots are complete and durable

The mirrored transcript fallback SHALL retain every SQL-mirrored conversation
element for a session — user prompts, assistant text, model-switch entries
with previous and new model and effort, tool/action summaries, and run markers
— and SHALL NOT omit them through a fixed row cap. Raw reasoning SHALL remain
live-only and omitted from the fallback. The snapshot SHALL be idempotent so
repeated snapshots of the same transcript do not duplicate entries, and a
snapshot SHALL be persisted after each role step as well as before session
closure. The fallback SHALL return all stored entries for the session in
chronological order.

#### Scenario: Long transcript is not truncated
- **WHEN** a session has more stored transcript entries than one OpenCode message page or a six-row sample
- **THEN** the fallback returns every stored entry for that session in chronological order

#### Scenario: Fallback retains prompts, assistant text, tools, model switches, and run markers
- **WHEN** a session's mirrored snapshot contains prompts, assistant text, tool/action summaries, model-switch entries, and run markers
- **THEN** the fallback serves all of them with model metadata and model-switch transitions intact

#### Scenario: Snapshot is idempotent
- **WHEN** the same transcript is snapshotted more than once for a session
- **THEN** the stored fallback does not contain duplicate entries from repeated snapshots

### Requirement: Transcripts are delivered complete and chronologically

Live transcript reads SHALL paginate through all message pages from OpenCode
and SHALL return messages ordered oldest-first by their creation time. The
server SHALL return the mirrored fallback not only when the live read fails
but also when OpenCode returns an empty message list for a closed session.
Messages that cannot be rendered (blank unknown message kinds) SHALL NOT be
served as empty transcript rows.

#### Scenario: Multi-page live transcript is complete and ordered
- **WHEN** OpenCode returns a session's messages across multiple pages or out of chronological order
- **THEN** the transcript API returns all pages ordered oldest-first

#### Scenario: Closed session returns empty live list
- **WHEN** a closed session's live OpenCode message list succeeds but is empty while the mirrored fallback has entries
- **THEN** the server serves the mirrored fallback instead of an empty transcript

#### Scenario: Unrenderable message kinds are omitted
- **WHEN** a live message decodes to an unknown or empty message kind with no renderable content
- **THEN** no blank transcript row is returned for it

### Requirement: Role steps and terminal tickets snapshot and finalize sessions

After each role step, the system SHALL snapshot the session's transcript
into the durable fallback. Whenever a ticket reaches a terminal status (`done`
or `blocked`), the system SHALL finalize every open linked session: snapshot
the transcript first, close the OpenCode session only after a successful
snapshot, record the closed state, and update live session state. Finalizing
an already closed session SHALL be a no-op. A snapshot failure SHALL NOT be
followed by closing the session (which would discard the only transcript);
the session SHALL remain open for a later retry and the failure SHALL be
logged and visible.

#### Scenario: Role step completion snapshots the transcript
- **WHEN** a role step finishes and its session transcript exists in OpenCode
- **THEN** the transcript is snapshotted into the durable fallback before the step outcome is applied

#### Scenario: Reaching done finalizes linked sessions
- **WHEN** a ticket transitions to `done`
- **THEN** every open linked session is snapshotted and then closed, and its persisted state records the closure

#### Scenario: Reaching blocked finalizes linked sessions
- **WHEN** a ticket transitions to `blocked`
- **THEN** every open linked session is snapshotted and then closed, and its persisted state records the closure

#### Scenario: Finalization is idempotent
- **WHEN** finalization runs again for a ticket whose linked sessions are already closed
- **THEN** no duplicate snapshot, close, or closure record is created

#### Scenario: Snapshot failure prevents data loss
- **WHEN** snapshotting an open session fails during finalization
- **THEN** the session is left open, the failure is logged, and the transcript data is not discarded by closing it

### Requirement: Saved transcripts record structured tool observability

Durable transcript entries for assistant tool calls and shell messages SHALL
retain structured tool-call records containing the tool name, bounded
redacted/truncated arguments, status, exit status when available, bounded
redacted/truncated output with an explicit truncation flag and an `output_ref`
identifying the source invocation, and any error text. Secrets, bearer tokens,
credential assignments, and URL userinfo SHALL be redacted before persistence.
Oversized arguments/output/errors SHALL be truncated with an explicit
truncation indication rather than stored unbounded. Existing rows without the
optional tool records SHALL decode and render unchanged. The closed-session
fallback SHALL reconstruct structured tool parts from the stored records, and
the transcript board SHALL display each tool block's exit status, truncation
state, and output reference when present.

#### Scenario: Assistant tool call retains arguments, output, and reference
- **WHEN** a snapshotted assistant message includes a completed tool call with input, result content, and metadata
- **THEN** the stored transcript entry contains a structured tool record with its name, redacted input, status, redacted output, truncation flag, and output reference, and the fallback renders it as a structured tool part

#### Scenario: Shell message preserves exit and truncation
- **WHEN** a snapshotted shell message carries an exit value and output exceeding the storage bound
- **THEN** the stored tool record preserves the exit value, truncated redacted output, truncation flag, and output reference

#### Scenario: Secrets are redacted before storage
- **WHEN** tool arguments or output contain a bearer token, credential environment assignment, common API token prefix, or URL password
- **THEN** the persisted tool record replaces the secret with a redaction marker while retaining the surrounding diagnostic text

#### Scenario: Legacy transcript rows remain readable
- **WHEN** a stored transcript row predates tool records and carries no tool field
- **THEN** it decodes and renders as before without error

### Requirement: Saved transcripts include explicit ticket context

When snapshotting a session whose ticket carries meaningful context — guided
intake, a linked proposal, or current-state documentation — the server SHALL
include a dedicated ticket-context transcript entry containing the ticket
title, status, intake if present, linked change id, and bounded excerpts of the
proposal and current-state documentation. The context entry SHALL survive the
closed-session fallback and be ordered chronologically with the transcript;
raw tickets without such context do not require an extra entry.

#### Scenario: Snapshot records ticket context
- **WHEN** a session for a ticket with intake or a linked proposal is snapshotted
- **THEN** the durable transcript contains a context entry with the ticket's title and context summary, available in the closed-session fallback

#### Scenario: Context survives fallback
- **WHEN** OpenCode is unreachable or the session is closed and the transcript is served from the store
- **THEN** the fallback includes the saved ticket-context entry in chronological order

### Requirement: Remote-gone session 404 bookkeeping closes cleanly

When OpenCode reports a typed HTTP 404 for a linked session during transcript
snapshot or remote close, the server SHALL treat the remote session as already
closed. Snapshot finalization SHALL mark the remote-closed phase and close the
persisted session record without leaving it open for retry, preserving any
durable snapshot rows already stored. Best-effort snapshot calls SHALL treat a
typed 404 as an already-closed remote rather than logging repeated snapshot
warnings. Existing retry behavior for transient network errors and durable
snapshot protection against empty replacement SHALL remain unchanged.

#### Scenario: First-attempt typed 404 closes session

- **WHEN** a terminal transition finalizes a session with no prior closure marker and the transcript fetch returns HTTP 404
- **THEN** the session record is marked closed and removed from the open set instead of remaining open forever

#### Scenario: Typed 404 on remote close is accepted

- **WHEN** session finalization attempts remote close and the remote server reports the session is already gone or closed
- **THEN** closure proceeds to record the persisted session closed without a warning loop

#### Scenario: Non-404 errors remain retryable

- **WHEN** transcript snapshot fails with a network or server error other than 404
- **THEN** the session remains open for a later retry and the failure is logged

### Requirement: Role sessions are reused per ticket and role

The runner SHALL reuse the latest open OpenCode session for a `(ticket_id,
role)` pair across retries and status reappearance when the session is open,
not closing, and its model and project directory still match. Each reused or
newly opened session step SHALL update a per-step activity marker (`last_step_at`)
used to determine in-flight work; legacy sessions without a marker fall back to
`opened_at`. When no reusable session exists, or the session is closed,
closing, changed model/directory, or missing remotely, the runner SHALL open a
fresh session and record it. Each role step SHALL snapshot the session
transcript, and terminal finalization SHALL close and snapshot each open
session once.

#### Scenario: Retry reuses the open role session
- **WHEN** a role step fails and is retried for the same ticket and role while its session remains open
- **THEN** the runner reuses that session id and updates `last_step_at` instead of creating a new session

#### Scenario: Closed or remote-gone session opens fresh
- **WHEN** the latest session for the ticket and role is closed, closing, missing remotely, or uses a different model or directory
- **THEN** the runner opens a fresh OpenCode session and records it for the ticket

#### Scenario: Reused transcript snapshots every step and finalizes once
- **WHEN** a session is reused across multiple steps and the ticket reaches `done` or `blocked`
- **THEN** each step snapshots the session transcript, and terminal finalization snapshots and closes the session once with all step evidence retained

#### Scenario: Reused session remains visible in ticket session list
- **WHEN** a ticket detail lists sessions after a reused step
- **THEN** the reused session appears once with its current model, effort, and open/closed state rather than as duplicate rows
