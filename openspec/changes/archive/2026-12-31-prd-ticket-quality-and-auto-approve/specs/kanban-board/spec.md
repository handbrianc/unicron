# kanban-board Delta

## ADDED Requirements

### Requirement: Board exposes the auto-approve proposals toggle

The dashboard SHALL render a clearly labelled toggle for the persisted
`auto_approve_proposals` setting, reflect its current value in both the initial
server-rendered state and hydrated UI, expose its on/off state accessibly, and
persist changes through the settings API so a reload shows the chosen state.

#### Scenario: Toggle reflects persisted setting

- **WHEN** the board loads while auto-approval is enabled or disabled
- **THEN** the rendered toggle shows the persisted state

#### Scenario: Toggle persists a change

- **WHEN** the user changes the auto-approve proposals toggle
- **THEN** the setting is saved and the board reflects the new state after reload
