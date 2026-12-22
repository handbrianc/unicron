# Spec Delta

## ADDED Requirements

### Requirement: Session rows show task model, effort, and persisted closed state

Every linked session SHALL display its role, session id and OpenCode deep
link, its task model (`provider/model`), its effort level (the model
reference's `#variant`, or `default` when absent), and whether it is active,
idle, or closed. The closed state SHALL come from the persisted session state
so a session closed before a server restart still shows as closed afterwards,
and a session without a recorded model SHALL still render with an explicit
unknown-model indication rather than disappearing.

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
- **THEN** the ticket drill-down still shows that session as closed rather than open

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
