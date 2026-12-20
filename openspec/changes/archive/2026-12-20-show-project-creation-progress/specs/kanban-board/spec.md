# kanban-board Delta

## ADDED Requirements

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
