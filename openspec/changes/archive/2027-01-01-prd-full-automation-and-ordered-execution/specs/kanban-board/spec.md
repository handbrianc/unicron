# kanban-board delta

## MODIFIED Requirements

### Requirement: The board creates and shows the factory project

The board SHALL let the operator create a factory project by name (the name
becomes the project's top-level folder on the projects root) whenever no
binding blocks it, SHALL show the active project, and SHALL render a
prominent create-project form while the instance is unbound. Creating a
ticket without a bound project SHALL be refused with guidance to create a
project first. When a project is bound, the board SHALL render a PRD
discovery panel with a native multi-file input accepting Markdown, PDF, Word,
PowerPoint, Excel, draw.io, web, and XML formats, a submit control, and a
result/error area; submitting valid documents SHALL show the verified proof
summary, present candidates in evaluated work order with their rank/stage and
promotion progress (promoted versus remaining candidates), and refresh the
board so promoted idea tickets appear in the `idea` column. Because verified
discoveries auto-promote in controlled batches, the panel SHALL communicate
that processing continues automatically and that only the earliest unfinished
ticket is worked at a time, while retaining the explicit selection/promote
controls for manual batches. Board ticket summaries SHALL show persisted work
order and order cards by it within their status columns.

#### Scenario: Unbound board invites project creation
- **WHEN** the instance has no active project and a projects root is configured
- **THEN** the board shows the create-project form; a ticket creation attempt
  is refused with "no factory project bound" guidance

#### Scenario: Bound board shows the project and allows another
- **WHEN** the instance has an active project
- **THEN** the board shows its path and offers project creation, and a
  successful creation rebinds the board immediately

#### Scenario: PRD discovery upload creates idea cards
- **WHEN** the operator uploads PRD documents from the bound board's discovery panel and the proof verifies
- **THEN** the board shows the proof outcome, evaluated work order, and automatic promotion progress, and promoted idea tickets appear in the `idea` column without a manual reload

#### Scenario: Refused PRD discovery shows the refusal
- **WHEN** the operator uploads an unsupported document or the proof is refused
- **THEN** the panel shows the named refusal and no idea tickets are added

#### Scenario: Board reflects work-order cards
- **WHEN** tickets carry persisted work-order ranks
- **THEN** the board renders cards in execution/work order and surfaces the rank so the operator can see which ticket is next
