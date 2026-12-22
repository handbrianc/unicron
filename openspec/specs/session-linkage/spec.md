# session-linkage Specification

## Purpose

Factory tickets are executed by OpenCode agent sessions; this capability binds those sessions to tickets so any human can watch the work as it happens, inline on the board, and jump into the full OpenCode panels when needed.

## Requirements

### Requirement: Tickets link to their OpenCode sessions

The system SHALL record every OpenCode session created for a ticket and
present the sessions, in order with their roles, on the ticket's
drill-down. Concurrent attempts to bind the same session SHALL record it
once.

#### Scenario: Session bound on creation
- **WHEN** an agent session is started for a ticket
- **THEN** the session is bound to that ticket and appears in its drill-down

#### Scenario: Multiple sessions per ticket
- **WHEN** several sessions work one ticket across roles (for example planning then implementing)
- **THEN** all sessions are listed in order, each labeled with its role

#### Scenario: Concurrent bind records one link
- **WHEN** an explicit watch and the session-created stream both try to bind the same session at the same time
- **THEN** the session is bound to the ticket exactly once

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

Each linked session SHALL offer a deep link that opens that session in
OpenCode. The OpenCode deep link SHALL be a same-origin URL on the dashboard's
own origin — served by the dashboard's OpenCode proxy through its `/opencode/`
UI mount with the session id in the `session` query parameter — so it works
from any browser location, without the browser holding OpenCode's basic-auth
credentials, and with OpenCode's relative web UI assets loading fully.

#### Scenario: Session deep link is shown
- **WHEN** a linked session appears on the ticket drill-down
- **THEN** it shows an OpenCode deep link to that session at
  `/opencode/?session=<session-id>`

#### Scenario: Deep link works from any browser location
- **WHEN** a user opens the board from a machine other than the one running the OpenCode server and follows a session's OpenCode deep link
- **THEN** the session opens through the dashboard's proxy, without a basic-auth prompt for OpenCode's password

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
