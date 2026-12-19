# Spec Delta

## MODIFIED Requirements

### Requirement: Role steps load task-relevant bestpractices sections

Before a role performs a ticket's step, the role agent SHALL first determine
which bestpractices documents must be read into context to do the task
requested by the ticket, and then prune only the pieces of those selected
documents that are needed for the current agent's context of the current
ticket. The selection prompts SHALL direct the agent to evaluate which
documents and pieces are relevant to its role and the task being worked. The
runner SHALL provide the agent with the ticket's task context and the sidecar
document catalog in a document-selection turn, parse the agent's
`unicron-documents:` line, resolve the selected documents, and run a
piece-pruning turn offering the piece catalog only for those selected
documents. It SHALL parse the agent's `unicron-pieces:` line, read only the
selected pieces' full text into the task prompt, and only then deliver the
task prompt in the same session. The selection turns SHALL NOT perform the
step or write files. The runner SHALL NOT inject the sidecar's repository
guidance (`AGENTS.md`) or any fixed baseline sidecar text outside the
agent-selected pieces; the task prompt SHALL carry bestpractices text only
from pieces selected for the current role and ticket.

#### Scenario: Agent selects sections for the ticket task

- **WHEN** a role step runs for a ticket and the sidecar library has documents
- **THEN** the role agent receives a document-selection prompt containing the
  ticket's task context and the document catalog (ids, titles, and summaries),
  directed to evaluate relevance to its role and ticket, and answers with a
  `unicron-documents:` line naming the documents it needs

#### Scenario: Selected documents are pruned to needed pieces

- **WHEN** the document selection names one or more valid document ids
- **THEN** the role agent receives a piece-pruning prompt with the ticket
  context and a piece catalog limited to those selected documents, directed to
  prune to pieces needed for its role and ticket, and answers with a
  `unicron-pieces:` line naming only those pieces

#### Scenario: Selected sections are read into the task prompt

- **WHEN** the piece selection names one or more valid piece ids from the
  selected documents
- **THEN** the runner reads only those pieces' full text into the task prompt
  before the step's ask and verdict protocol, in the same session

#### Scenario: No sections are necessary

- **WHEN** the agent answers `unicron-documents: none` (or an empty document
  selection)
- **THEN** the piece-pruning turn is skipped and the task prompt proceeds
  without extra pieces in the same session
- **AND WHEN** the agent answers `unicron-pieces: none` (or an empty piece
  selection)
- **THEN** the task prompt proceeds without extra pieces in the same session

#### Scenario: Selection protocol violation fails the step

- **WHEN** either selection turn ends without an assistant message, without
  its selection line, or with a terminal run error
- **THEN** the step is recorded as failed with a summary naming the selection
  failure, and no later selection or task prompt is delivered

#### Scenario: Unknown section ids are ignored

- **WHEN** the document selection names unknown document ids, or the piece
  selection names unknown piece ids or pieces outside the selected documents
- **THEN** those ids are ignored with a warning, valid selected pieces are
  loaded into the task prompt, and the step proceeds

#### Scenario: No library keeps single-prompt behavior

- **WHEN** no bestpractices library is configured or it has no documents or
  pieces
- **THEN** no selection turns are sent and the role's task prompt is delivered
  once as before

#### Scenario: Sidecar repository guidance is never injected

- **WHEN** the bestpractices sidecar repository has a root `AGENTS.md` or a
  role-foundations document
- **THEN** the root `AGENTS.md` is not read into any agent prompt, no fixed
  sidecar baseline is prepended to the task prompt, and only pieces the agent
  selected as relevant to its role and ticket appear as bestpractices content
