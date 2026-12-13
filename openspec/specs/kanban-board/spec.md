# kanban-board Specification

## Purpose

The Kanban board is the factory's visual control plane: it shows every ticket's position in the left-to-right pipeline, makes blocked work that needs a human impossible to miss, and lets anyone drill into a story's proposal and documentation.

## Requirements


### Requirement: Board renders the pipeline as left-to-right columns

The board SHALL display the factory pipeline statuses (idea, proposed, ready, implementing, verifying, done, blocked) as columns ordered left to right, with each ticket rendered as a card in its current status column.

#### Scenario: Board loads with tickets
- **WHEN** a user opens the dashboard
- **THEN** all configured columns appear in pipeline order and every active ticket is rendered as a card in its status column

#### Scenario: Empty board
- **WHEN** no tickets exist
- **THEN** the board renders all columns with an empty-state hint explaining how to create the first ticket

### Requirement: Board updates live

The board SHALL reflect ticket state changes without a manual page reload, and SHALL visibly mark tickets whose linked agent session is currently generating.

#### Scenario: Ticket moves between columns
- **WHEN** a ticket's status changes on the server
- **THEN** any open board view shows the card in the new column without a manual reload

#### Scenario: Active work indicator
- **WHEN** an agent session linked to a ticket is generating
- **THEN** the ticket's card shows an active-work indicator

### Requirement: Story drill-down shows proposal and documentation

Opening a ticket SHALL show a drill-down view containing the ticket's OpenSpec proposal (INVEST format), its supplemental documentation, and its linked sessions.

#### Scenario: Drill into a prepared ticket
- **WHEN** a user opens a ticket whose proposal and supplemental docs exist
- **THEN** the drill-down renders the proposal content and the supplemental documents

#### Scenario: Ticket without proposal
- **WHEN** a user opens a ticket that has no proposal attached
- **THEN** the drill-down states that no proposal exists and links the factory rule requiring one before code is written — a working HTTP URL served by the dashboard, never a `file://` path

### Requirement: Blocked tickets are distinct and actionable

Blocked tickets SHALL be visually distinct from flowing work, SHALL show the escalation reason and which human-in-the-loop case triggered it, and a human SHALL be able to resume or stop a blocked ticket from the board.

#### Scenario: Escalated ticket appears blocked
- **WHEN** a ticket escalates to blocked
- **THEN** the card appears in the blocked column with the escalation reason and the triggering case

#### Scenario: Human unblocks
- **WHEN** a human resolves a blocked ticket and resumes it
- **THEN** the ticket returns to the appropriate pipeline status and the board reflects the change

### Requirement: Dashboard binds to localhost by default

The dashboard SHALL bind to loopback by default and SHALL NOT listen on a non-loopback interface unless explicitly configured.

#### Scenario: Default bind
- **WHEN** `unicron serve` starts with default configuration
- **THEN** the dashboard is reachable only from the local machine

#### Scenario: Explicit exposure
- **WHEN** configuration requests a non-loopback bind
- **THEN** the dashboard listens on that interface and the startup log records that it is unauthenticated
