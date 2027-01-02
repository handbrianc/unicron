# agent-orchestration Delta

## MODIFIED Requirements

### Requirement: Tickets execute in strict project work order

Only the earliest unfinished ticket in a project's persisted work order SHALL
be eligible for agent work. `done` SHALL be the only finished status; a
`blocked` earliest ticket SHALL count as unfinished and pause every later
ticket until a human resolves it. The system SHALL enforce this both when
publishing status triggers and at work admission: the server work gate SHALL
hold the project binding lock, refuse any non-earliest ticket with
`out_of_order`, and refuse a duplicate step with `step_in_flight` when an open,
not-closing session for the ticket has a step marker after the ticket's last
save. In ticket-scoped mode the duplicate check SHALL be ticket-wide across
roles; in role-scoped mode it SHALL remain restricted to the ticket's eligible
status roles. Runner delegation and retry trigger publications SHALL remain
subject to the admission gate. Manual session opening on a ticket SHALL also
refuse out-of-order tickets and SHALL reuse the ticket's open shared session in
ticket-scoped mode unless an explicit fresh session is requested. After a human
resumes a blocked earliest ticket, its resumed status trigger SHALL publish
only if it remains the earliest unfinished ticket.

#### Scenario: Later ticket trigger is refused at admission
- **WHEN** a role runner receives a trigger for a ticket that is not earliest unfinished in its project
- **THEN** the work gate refuses with `out_of_order`, no session opens, and the trigger is consumed without modifying the ticket

#### Scenario: Duplicate trigger for the earliest ticket cannot start a second step
- **WHEN** an open session for the ticket has a step marker after the ticket's last save
- **THEN** the work gate refuses the duplicate with `step_in_flight` and no second session opens

#### Scenario: Runner delegation stays ordered
- **WHEN** the earliest ticket advances to its next role status and the runner publishes the next trigger directly to the queue
- **THEN** the admission gate still verifies the ticket is earliest before opening the next session

#### Scenario: Blocked earliest ticket pauses the queue
- **WHEN** the earliest unfinished ticket is `blocked`
- **THEN** no later ticket is triggered, admitted, or reconciled until the human resumes the blocked ticket

#### Scenario: Manual session for a later ticket refused
- **WHEN** an operator requests a session for a ticket that is not earliest unfinished in its project
- **THEN** the request is refused with `out_of_order` and no session opens

#### Scenario: Manual session reuses the shared session
- **WHEN** an operator requests a session for a ticket that already has an open shared session in ticket-scoped mode
- **THEN** the existing session is reused (switching agent/model when needed) unless a fresh session is explicitly requested

#### Scenario: Resumed earliest ticket resumes work
- **WHEN** a human resumes the blocked earliest ticket
- **THEN** its prior status trigger is published and the work order continues from that ticket

### Requirement: Role sessions are reused per ticket and role

The runner SHALL reuse the latest open OpenCode session for the ticket across
retries and status transitions when ticket-scoped mode is active (the
default), switching the session's agent and model to the role's agent
definition and configured task model before the needfulness prompt when they
differ. A reused session SHALL be claimed with a per-step activity marker used
for ticket-wide in-flight checks. When no reusable session exists, or the
session is closed, closing, in a different known project directory, or missing
remotely, the runner SHALL open a fresh session. Agent/model switch failures
SHALL fail the step with a named stage, except a typed remote-gone session
which closes the ledger row and opens one fresh session. When role-scoped mode
is configured via `UNICRON_SESSION_SCOPE=role`, the previous `(ticket_id,
role)` reuse behavior and model-match rule apply. Each role step SHALL snapshot
the session transcript, and terminal `done` or `blocked` finalization SHALL
close and snapshot each reused session once.

#### Scenario: Retry reuses the open ticket session

- **WHEN** a role step fails and is retried for the same ticket while its shared session remains open
- **THEN** the runner reuses that session id and updates its step marker instead of creating a new session

#### Scenario: Advancing to a new role switches the shared session

- **WHEN** the ticket advances to a new status role and reuses the open ticket session
- **THEN** the runner switches the session agent and configured model before the needfulness prompt and records the switch and current role/model in the ledger

#### Scenario: Closed or remote-gone session opens fresh

- **WHEN** the latest session for the ticket is closed, closing, in a different known directory, missing remotely, or an agent/model switch reports the session gone
- **THEN** the runner closes any stale ledger row and opens a fresh OpenCode session for the ticket

#### Scenario: Switch failures fail the step

- **WHEN** an agent or model switch on a reused session fails for a reason other than the session being gone
- **THEN** the step fails with the named switch stage and no fresh session opens

#### Scenario: Reused session finalizes once

- **WHEN** a ticket reaches done or blocked after reusing a shared session across multiple steps
- **THEN** finalization snapshots and closes that session once and retains all step evidence in the durable transcript

#### Scenario: Role-scoped fallback preserves previous reuse

- **WHEN** `UNICRON_SESSION_SCOPE=role` is configured
- **THEN** sessions are reused only for the same ticket and role with matching model, and mismatches open a fresh session
