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
documents. The piece catalog SHALL include each piece's character length and
the total character length of the listed pieces, and the piece-pruning prompt
SHALL state the applicable character budget and direct the agent to order
selected piece ids by necessity. The piece-pruning prompt SHALL tell the
agent that the runner applies its ordered selection as a budget prefix, so it
need not compute exact cumulative sums, and SHALL direct it to prefer fewer
genuinely necessary pieces over filling the budget. It SHALL parse the
agent's `unicron-pieces:` line, apply selected pieces in selection order
while the accumulated verbatim piece text fits the budget, omit any
over-budget pieces with a warning, read only the applied pieces' full text
into the task prompt, and only then deliver the task prompt in the same
session. The selection turns SHALL run with tools disabled and SHALL NOT
perform the step or write files. When a selection model is configured, the
runner SHALL switch the session to that model before the first selection
prompt and restore the role's task model before delivering the task prompt; a
failure to switch or restore SHALL fail the step and no later prompt SHALL be
delivered. The runner SHALL NOT inject the sidecar's repository guidance
(`AGENTS.md`) or any fixed baseline sidecar text outside the agent-selected
pieces; the task prompt SHALL carry bestpractices text only from pieces
selected for the current role and ticket.

#### Scenario: Agent selects sections for the ticket task

- **WHEN** a role step runs for a ticket and the sidecar library has documents
- **THEN** the role agent receives a document-selection prompt containing the
  ticket's task context and the document catalog (ids, titles, and compact
  summaries), directed to evaluate relevance to its role and ticket, and
  answers with a `unicron-documents:` line naming the documents it needs

#### Scenario: Selected documents are pruned to needed pieces

- **WHEN** the document selection names one or more valid document ids
- **THEN** the role agent receives a piece-pruning prompt with the ticket
  context and a piece catalog limited to those selected documents, directed to
  prune to pieces needed for its role and ticket, and answers with a
  `unicron-pieces:` line naming only those pieces

#### Scenario: Piece catalog shows sizes and the budget

- **WHEN** a piece-pruning prompt is built for selected documents
- **THEN** the catalog shows each piece's character length and the total
  character length, and the prompt states the configured character budget,
  asks for piece ids ordered by necessity, explains that the runner applies
  the ordered selection as a budget prefix without requiring exact sum
  arithmetic, and directs the agent to prefer fewer genuinely necessary pieces
  over filling the budget

#### Scenario: Selected sections are read into the task prompt

- **WHEN** the piece selection names one or more valid piece ids from the
  selected documents and their combined text fits the budget
- **THEN** the runner reads only those pieces' full text into the task prompt
  before the step's ask and verdict protocol, in the same session

#### Scenario: Over-budget pieces are omitted with a warning

- **WHEN** applying the selected pieces in selection order reaches a piece
  whose text would exceed the remaining character budget
- **THEN** that piece and any remaining selected pieces are omitted with a
  warning, only the pieces that fit are read into the task prompt, and the step
  proceeds

#### Scenario: Selection turns use the configured selection model

- **WHEN** a selection model is configured for the role or instance and the
  sidecar library has documents
- **THEN** the runner switches the session to the selection model before the
  document-selection prompt and restores the role's task model before the task
  prompt, so selection turns run under the selection model and the task turn
  runs under the role model

#### Scenario: Selection model switch or restore failure fails the step

- **WHEN** switching the session to the selection model or restoring the task
  model fails
- **THEN** the step is recorded as failed naming the model-switch failure, and
  no later selection or task prompt is delivered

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
  its selection line, with malformed ids, or with a terminal run error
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

### Requirement: Role prompts carry token-economical operating rules

Task prompts SHALL include concise operating rules covering: honor exact
versions pinned in the proposal/design instead of researching latest; choose a
single default when requirements already determine the choice rather than
enumerating alternatives; do not re-derive facts already present in the ticket
context; do not probe speculatively for environment tools and after a missing
tool fall back once to a simpler available approach; avoid redundant reading
by using at most one OpenSpec workflow guide (skill or command) for the step,
preferring `openspec instructions` over exploring full CLI help, and bounding
long file or shell output; avoid duplicate work by not re-running the same
build/test command within a role unless inputs changed; use CodeGraph for
symbol lookup in non-trivial indexed codebases and read known paths directly
for tiny or new workspaces or when CodeGraph output omits the source; and
prefer `cmp`/`sha256sum`-style byte checks over shell-capture tricks. The
planner task prompt SHALL additionally direct the planner to record exact
pinned versions of direct dependencies, build/test plugins, and named
toolchain commands in `design.md`, or the project-provided exact
version-resolution rule.

#### Scenario: Task prompt includes operating rules

- **WHEN** a role task prompt is built for any role
- **THEN** it includes concise operating rules for pinned versions, prompt
  decisions, environment probes, redundant workflow-document reading,
  duplicate build/test runs, CodeGraph scope, and byte checks

#### Scenario: Planner pins versions for downstream roles

- **WHEN** the planner task prompt is built
- **THEN** it directs the planner to record exact pinned versions of direct
  dependencies, build/test plugins, and named toolchain commands in
  `design.md`, or the project-provided exact version-resolution rule when no
  pin is chosen

#### Scenario: Downstream roles use pinned versions

- **WHEN** the implementer, verifier, or gatekeeper task prompt is built for a
  design that pins versions
- **THEN** it directs the role to use those pinned versions and not re-research
  latest versions unless a pin is missing or incompatible
