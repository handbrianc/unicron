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

The board SHALL reflect ticket state changes without a manual page reload, and SHALL visibly mark tickets whose linked agent session is currently generating. When state changes arrive in rapid succession — for example while the orchestrator moves a ticket through several factory stages — the board SHALL serialize and coalesce its refreshes so every open view converges on the latest server state and an older response never overwrites a newer one.

#### Scenario: Ticket moves between columns
- **WHEN** a ticket's status changes on the server
- **THEN** any open board view shows the card in the new column without a manual reload

#### Scenario: Rapid stage transitions converge on the latest state
- **WHEN** the orchestrator moves a ticket through multiple pipeline stages within a short burst of events
- **THEN** the open board converges on the ticket's latest column and state without a manual reload and without regressing to an earlier stage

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

### Requirement: The board creates and shows the factory project

The board SHALL let the operator create a factory project by name (the name
becomes the project's top-level folder on the projects root) whenever no
binding blocks it, SHALL show the active project, and SHALL render a
prominent create-project form while the instance is unbound. Creating a
ticket without a bound project SHALL be refused with guidance to create a
project first.

#### Scenario: Unbound board invites project creation
- **WHEN** the instance has no active project and a projects root is configured
- **THEN** the board shows the create-project form; a ticket creation attempt
  is refused with "no factory project bound" guidance

#### Scenario: Bound board shows the project and allows another
- **WHEN** the instance has an active project
- **THEN** the board shows its path and offers project creation, and a
  successful creation rebinds the board immediately

### Requirement: The board shows project-creation progress

While a project creation is underway, the board SHALL show a visible status
indication naming the project and the bootstrap activity currently executing.
The indication SHALL update as bootstrap steps advance and SHALL clear when
creation succeeds or fails. A pending project left behind without an active
creation request SHALL be shown as paused at its current step with guidance to
submit the same name again to resume.

#### Scenario: Creation underway shows the current activity
- **WHEN** the operator submits a project name and the server is bootstrapping it
- **THEN** the board shows a progress indicator naming the project and describing the current bootstrap step, and keeps the submit control disabled until the attempt settles

#### Scenario: Long-running OpenCode init is explained
- **WHEN** project bootstrap is running OpenCode `/init` to generate `AGENTS.md`
- **THEN** the progress indication says that step is running and that it may take a few minutes

#### Scenario: Progress follows bootstrap steps without a reload
- **WHEN** the pending project folder gains the next bootstrap marker
- **THEN** an open board updates the displayed activity without a manual page reload

#### Scenario: Progress clears on completion or failure
- **WHEN** project creation succeeds or fails
- **THEN** the progress indication disappears and the board shows the bound project or the error respectively

#### Scenario: Interrupted creation is shown as paused
- **WHEN** a pending project folder exists without an active creation request
- **THEN** the board shows the last bootstrap step and tells the operator to submit the same project name again to resume

### Requirement: Open ticket drill-down follows live state changes

An open ticket drill-down SHALL reflect live changes to that ticket — including its status, escalation, approval, sessions, test results, and intent proof — without closing the drawer or reloading the page. Live board events SHALL refresh the open drill-down for its ticket, SHALL NOT open a drill-down when none is open, and a slow response SHALL NOT replace a different ticket's drill-down that the user has since opened.

#### Scenario: Open drill-down shows runner-driven escalation
- **WHEN** a user has the drill-down open for a ticket and the orchestrator changes that ticket's state (for example escalates it to blocked)
- **THEN** the open drill-down updates its status and escalation content without the user closing or reopening it or reloading the page

#### Scenario: Closed drill-down stays closed
- **WHEN** a ticket state changes while no drill-down is open
- **THEN** the board updates the card and no drill-down panel opens

#### Scenario: Stale drill-down response does not replace another ticket
- **WHEN** a drill-down refresh for one ticket is in flight and the user opens a different ticket before the response arrives
- **THEN** the first response is discarded and the newly opened ticket's drill-down stays displayed
