# Spec Delta

## MODIFIED Requirements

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
