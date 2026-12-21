# Spec Delta

## MODIFIED Requirements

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

## ADDED Requirements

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
