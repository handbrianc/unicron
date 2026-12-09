# session-linkage Specification

## Purpose

Factory tickets are executed by OpenCode agent sessions; this capability binds those sessions to tickets so any human can watch the work as it happens, inline on the board, and jump into the full OpenChamber/OpenCode panels when needed.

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
afterwards, and the mirrored transcript SHALL keep receiving events for as
long as the session is live.

#### Scenario: Watching a generating session
- **WHEN** a user opens the transcript of a session that is currently running
- **THEN** new messages appear as they are generated without a manual reload

#### Scenario: Finished session
- **WHEN** a session has completed
- **THEN** its full transcript remains viewable from the ticket

#### Scenario: Snapshot survives the close
- **WHEN** a session linked to a ticket is closed and OpenCode discards its transcript
- **THEN** the transcript snapshotted before the close remains viewable from the ticket's drill-down

#### Scenario: Transient store error does not sever the mirror
- **WHEN** a session-close event cannot be recorded in the store (for example a transient database error)
- **THEN** the session stays watched and its subsequent events continue to be mirrored

### Requirement: Deep links to OpenChamber and OpenCode

Each linked session SHALL offer a deep link that opens that session in
OpenChamber when OpenChamber is configured, and in OpenCode otherwise. The
OpenCode deep link SHALL be a same-origin URL on the dashboard's own origin
— served by the dashboard's OpenCode proxy — so it works from any browser
location and without the browser holding OpenCode's basic-auth credentials.

#### Scenario: OpenChamber configured
- **WHEN** OpenChamber is configured and reachable
- **THEN** every linked session shows a working deep link to that session in OpenChamber

#### Scenario: OpenChamber not configured
- **WHEN** OpenChamber is not configured
- **THEN** deep links to OpenChamber are hidden, the board states it is not connected, and each session's OpenCode deep link opens that session on the dashboard's own origin while inline transcripts still work

#### Scenario: Deep link works from any browser location
- **WHEN** a user opens the board from a machine other than the one running the OpenCode server and follows a session's OpenCode deep link
- **THEN** the session opens through the dashboard's proxy, without a basic-auth prompt for OpenCode's password

### Requirement: Transcript viewing is passive

Viewing transcripts SHALL NOT send messages into, restart, or otherwise disturb the linked session.

#### Scenario: Viewer does not disturb the session
- **WHEN** a user opens and reads a generating session's transcript
- **THEN** the session continues uninterrupted and no viewer action is written to the session
