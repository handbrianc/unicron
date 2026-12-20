# Spec Delta

## ADDED Requirements

### Requirement: Role steps load task-relevant bestpractices sections

Before a role performs a ticket's step, the role agent SHALL determine which
sections of the configured bestpractices sidecar library are necessary to do
the task requested by the ticket. The runner SHALL provide the agent with the
ticket's task context and the sidecar's section catalog, parse the agent's
`unicron-sections:` selection line, read the selected full sections into the
task prompt, and only then deliver the task prompt in the same session. The
selection turn SHALL NOT perform the step or write files.

#### Scenario: Agent selects sections for the ticket task

- **WHEN** a role step runs for a ticket and the sidecar library has sections
- **THEN** the role agent receives a selection prompt containing the ticket's
  task context and the section catalog (ids and headings), and answers with a
  `unicron-sections:` line naming the sections it needs

#### Scenario: Selected sections are read into the task prompt

- **WHEN** the agent's selection names one or more valid section ids
- **THEN** the runner reads those sections' full text into the task prompt
  before the step's ask and verdict protocol, in the same session

#### Scenario: No sections are necessary

- **WHEN** the agent answers `unicron-sections: none` (or an empty selection)
- **THEN** the task prompt proceeds without extra sections and is delivered
  in the same session

#### Scenario: Selection protocol violation fails the step

- **WHEN** the selection turn ends without an assistant message, without a
  `unicron-sections:` line, or with a terminal run error
- **THEN** the step is recorded as failed with a summary naming the selection
  failure, and no task prompt is delivered

#### Scenario: Unknown section ids are ignored

- **WHEN** the selection line names ids that are not in the loaded library
- **THEN** the unknown ids are ignored, the valid selected sections are loaded
  into the task prompt, and the step proceeds

#### Scenario: No library keeps single-prompt behavior

- **WHEN** no bestpractices section library is configured or it has no
  sections
- **THEN** no selection turn is sent and the role's task prompt is delivered
  once as before
