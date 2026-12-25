# ticket-management Delta

## ADDED Requirements

### Requirement: Tickets belong to one project context

Every ticket SHALL be stamped with the active factory project at creation, and
all ticket addressing (OpenSpec change directory, sessions, transcripts, and
mutations) SHALL follow that stamp. A ticket's OpenSpec change reservation SHALL
de-collide only against change directories and tickets in the target project,
so separate projects reserve change ids independently. Ticket detail, mutations,
session opening/closing, and transcript reads SHALL be scoped to the active
project; a ticket stamped to another project SHALL be refused rather than read
or mutated through the active project's context.

#### Scenario: Change ids are reserved independently per project
- **WHEN** two projects each create a ticket with the same title and no explicit change id
- **THEN** each project reserves the same title-derived change id in its own `openspec/changes/` and neither ticket's link is affected by the other project's tickets

#### Scenario: A ticket's change directory stays in its own project
- **WHEN** a ticket is created under a project and later another project becomes active
- **THEN** the ticket's change directory, proposal reads, and session addressing continue to resolve inside its stamped project, and the ticket is hidden/refused by the active project's board and actions

#### Scenario: Cross-project ticket detail is refused
- **WHEN** a ticket detail request names a ticket stamped to a non-active project
- **THEN** the request is refused with a project mismatch error and does not read the other project's documents

#### Scenario: Cross-project mutation is refused
- **WHEN** advance, approve, escalate, resume, stop, session open, or transcript access targets a ticket stamped to a non-active project
- **THEN** the request is refused with a project mismatch error and the ticket is unchanged
