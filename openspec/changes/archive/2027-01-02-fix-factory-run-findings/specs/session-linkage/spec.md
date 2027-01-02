# session-linkage delta

## ADDED Requirements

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

## MODIFIED Requirements

### Requirement: Tickets link to their OpenCode sessions

Every OpenCode session opened for a ticket SHALL be linked to that ticket in
the durable session ledger before work is admitted, and the dashboard SHALL
show the ticket's linked sessions with model/effort metadata. A reused session
for a ticket and role SHALL remain linked once across its steps. Multiple
sessions per ticket remain supported across different roles and after a closed
session is replaced.

#### Scenario: Session bound on creation

- **WHEN** an OpenCode session is opened for a ticket
- **THEN** a durable session-link row binds that session id to the ticket before work begins

#### Scenario: Multiple sessions per ticket

- **WHEN** a ticket runs different role sessions or replaces a closed session
- **THEN** each session is linked to the ticket and listed in the session ledger

#### Scenario: Reused role session is not duplicated

- **WHEN** a ticket's role step reuses an open session across retries
- **THEN** the session remains a single linked row for that ticket and role while its step marker updates

#### Scenario: Concurrent bind records one link

- **WHEN** two writers bind the same session id to a ticket concurrently
- **THEN** the ledger stores one link and does not duplicate session rows
