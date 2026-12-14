# kanban-board Delta

## ADDED Requirements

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
