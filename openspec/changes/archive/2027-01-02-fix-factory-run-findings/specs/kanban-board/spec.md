# kanban-board delta

## ADDED Requirements

### Requirement: Drill-down shows ticket changed files and a side-by-side diff

The ticket drill-down SHALL present a "Changed files" section for tickets with
a linked OpenSpec change, listing files with status and addition/deletion
counts from the ticket's baseline/head diff (including working-tree files for
active tickets). Selecting a text file SHALL open a responsive two-column
side-by-side diff view with line numbers, added/deleted/context highlighting,
accessible labels, and truncation/binary indicators when applicable. Paths
SHALL stay confined to the project repository and internal directories SHALL be
excluded from selection.

#### Scenario: Drill-down lists changed files

- **WHEN** a user opens a ticket whose linked change changed repository files
- **THEN** the drill-down shows the changed-file list with each path's status and stats

#### Scenario: Selecting a file shows side-by-side diff

- **WHEN** the user selects a changed text file
- **THEN** the drill-down renders old and new columns with line numbers and added, deleted, and context markers

#### Scenario: Binary or truncated file renders honest state

- **WHEN** a selected changed file is binary or exceeds response limits
- **THEN** the drill-down shows a binary/truncated notice instead of rendering incomplete diff content

#### Scenario: Changed-files section handles missing or empty diff state

- **WHEN** a ticket has no linked change, no diff baseline, or no changed files
- **THEN** the drill-down shows a clear empty state without breaking other ticket content

### Requirement: Board exposes a persisted host terminal opt-out

The dashboard settings SHALL expose a host terminal opt-out control showing
effective state and whether an environment override applies. Toggling the
setting SHALL persist the preference, update the terminal control visibility
and endpoint behavior immediately, and survive reload; an explicit environment
override SHALL disable the control with an explanation.

#### Scenario: Toggle hides host terminal and persists

- **WHEN** the operator enables the terminal opt-out with no explicit environment override
- **THEN** the dashboard hides the host terminal control, terminal endpoint requests are refused, and the setting remains enabled after reload

#### Scenario: Environment override explains disabled control

- **WHEN** `UNICRON_TERMINAL` explicitly forces the terminal on or off
- **THEN** the settings control reflects the effective state and indicates that the environment override takes precedence

### Requirement: PRD panel presents grouped promotion candidates

The PRD discovery panel SHALL show derived promotion groups, member idea
counts, and promotion progress in terms of grouped tickets while retaining
selection of idea candidates. Selecting a candidate SHALL promote its whole
group and the board SHALL show the resulting broader ticket carrying all
member intents, without mutating or hiding any candidate/intent coverage.

#### Scenario: Grouped candidate displays member relationships

- **WHEN** a verified discovery contains related candidates in one derived group
- **THEN** the PRD panel shows the group and its member idea count alongside the candidates

#### Scenario: Selecting one member promotes the whole group

- **WHEN** the operator selects one candidate in a derived group and promotes
- **THEN** one broader idea ticket is created carrying every member intent and constraint while unselected groups remain unpromoted

### Requirement: Active-window copy reflects concurrent admission

Board and PRD automation copy SHALL describe the configured active-ticket
window and note that blocked tickets do not pause later work; copy SHALL NOT
claim that only the single earliest unfinished ticket can ever run.

#### Scenario: Board copy names active window

- **WHEN** the board renders the PRD or ordering hints with concurrency enabled
- **THEN** the text describes the first configured active tickets in work order rather than "only the earliest ticket"

## MODIFIED Requirements

### Requirement: Board exposes the auto-approve proposals toggle

The board settings SHALL expose the auto-approve proposals toggle and a
persisted host terminal opt-out control. Each control SHALL reflect its
persisted setting, persist changes through the settings API, and show pending
or error states. The terminal control SHALL also show effective state and any
explicit environment override.

#### Scenario: Toggle reflects persisted setting

- **WHEN** the board loads with auto-approval and terminal opt-out settings stored
- **THEN** the controls reflect the persisted values and the effective terminal state

#### Scenario: Toggle persists a change

- **WHEN** the operator changes a settings toggle
- **THEN** the dashboard calls the settings API, persists the value, and reflects the updated state without reload

#### Scenario: Terminal setting toggle respects environment override

- **WHEN** `UNICRON_TERMINAL` is explicitly set and overrides the persisted opt-out
- **THEN** the terminal setting control shows the effective state and explains that the environment override takes precedence
