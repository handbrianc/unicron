# session-linkage Delta

## MODIFIED Requirements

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
