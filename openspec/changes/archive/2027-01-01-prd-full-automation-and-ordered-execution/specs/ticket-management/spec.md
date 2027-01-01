# ticket-management delta

## ADDED Requirements

### Requirement: Tickets persist a project work-order rank

Tickets SHALL persist an optional project-scoped `work_order` sequence (Postgres
column `tickets.work_order`, serialized field defaulting for legacy payloads).
New tickets SHALL receive the next sequential rank above existing tickets of
their project; candidates promoted from a verified PRD discovery SHALL receive
ranks in evaluated work order so the promoted sequence matches the evaluated
order. Ticket listings and summaries SHALL expose the persisted rank. Tickets
without a persisted rank (legacy rows) SHALL fall back to creation order
(created-at then id) and sort before ranked rows. Execution order is
deterministic: persisted `work_order` ascending, then created-at, then id.
Rank assignment SHALL be additive and SHALL NOT rewrite existing ticket ids or
manifest proof inputs.

#### Scenario: New ticket gets next work-order rank
- **WHEN** a ticket is created in a project whose highest persisted work-order rank is N
- **THEN** the new ticket is saved with `work_order = N + 1`

#### Scenario: Promoted PRD tickets receive evaluated ranks
- **WHEN** multiple PRD candidates are promoted in one request or batch
- **THEN** their persisted work orders increase in evaluated work-order sequence

#### Scenario: Legacy ticket without rank still orders deterministically
- **WHEN** a ticket row predates the migration and has no persisted work order
- **THEN** it reads with `work_order = null` and orders before ranked rows by creation time then id

#### Scenario: Ticket summary exposes rank
- **WHEN** the board or API returns ticket summaries
- **THEN** each ranked ticket summary includes its persisted work-order rank
