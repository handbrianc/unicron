# kanban-board Delta

## ADDED Requirements

### Requirement: The board shows only the active project's stories and lets the operator switch projects

The board SHALL render tickets belonging to the active factory project only.
Tickets stamped to another project (or legacy tickets whose boot-fallback
project is not active) SHALL NOT appear on the board. The project strip SHALL
list the existing projects under the projects root and SHALL let the operator
activate another project, after which the board refetches and shows that
project's own stories. The project path referenced in the project strip SHALL
be the same project whose tickets and code work are active.

#### Scenario: Create a new project and see an empty independent board
- **WHEN** the operator creates a second project after tickets existed in the first project
- **THEN** the board refetches to the second project's path and shows no tickets from the first project

#### Scenario: New ticket appears only in its own project's board
- **WHEN** the operator creates a ticket while a project is active
- **THEN** the ticket is stamped to that active project, reserved inside that project's OpenSpec changes, and appears on that project's board only

#### Scenario: Switch to an existing project shows its own stories
- **WHEN** the operator activates another existing project from the project strip
- **THEN** the board refetches and displays only that project's tickets, and ticket actions operate on that project's tickets

#### Scenario: Stale cross-project action is refused
- **WHEN** a ticket action targets a ticket that is not in the active project
- **THEN** the action is refused with a clear project mismatch error and no code or status mutation happens in the other project

#### Scenario: Project list in board data
- **WHEN** the board payload is read while a projects root is configured
- **THEN** it includes the existing project names and paths alongside the active project path
