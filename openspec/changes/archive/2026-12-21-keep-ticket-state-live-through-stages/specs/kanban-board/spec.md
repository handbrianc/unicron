# kanban-board Delta

## MODIFIED Requirements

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

## ADDED Requirements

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
