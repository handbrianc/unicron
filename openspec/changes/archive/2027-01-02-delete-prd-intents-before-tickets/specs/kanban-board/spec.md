# kanban-board Delta

## ADDED Requirements

### Requirement: PRD discovery panel deletes intents before promotion

The PRD discovery panel SHALL render a delete control for each unpromoted idea
candidate row, SHALL hide or disable deletion for promoted candidates, and
SHALL disable delete controls while a deletion request is pending. Activating
the control SHALL call the discovery deletion endpoint, replace the displayed
result with the returned record so candidate, group, and progress counts update
without reloading, and surface any structured refusal as an error. Deletion
SHALL NOT create, modify, or remove tickets by itself.

#### Scenario: Unpromoted candidate exposes delete control

- **WHEN** a verified discovery renders active unpromoted idea candidates
- **THEN** each unpromoted candidate row exposes an accessible delete control and promoted candidates do not

#### Scenario: Deletion updates the panel preview

- **WHEN** the operator activates delete on an unpromoted candidate
- **THEN** the panel removes that candidate and its covered intent count from the preview, updates group and progress counts, and reports the deletion outcome

#### Scenario: Failed deletion surfaces error

- **WHEN** the server refuses a deletion request
- **THEN** the panel clears the pending state and displays the structured error without fabricating a changed preview
