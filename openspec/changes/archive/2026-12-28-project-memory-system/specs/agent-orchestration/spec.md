# agent-orchestration Delta

## REMOVED Requirements

### Requirement: Role steps load task-relevant bestpractices sections

**Reason**: Task-scoped budgeted document/piece selection is replaced by the
needfulness-first, per-agent project memory system; the character budget and
over-budget omissions constrain critical guardrail content and are removed.

**Migration**: Use the replacement requirements below together with the
`project-memory` capability: needfulness is decided in a tool-free turn first,
then the agent's project memory is reused or rebuilt from role/project-focused
selection with all selected pieces applied without a budget.

### Requirement: Role task prompts reuse selection context without repeating ticket artifacts

**Reason**: Memory selection prompts are durable role/project-focused turns
and no longer carry the current ticket's artifacts, so there is no selection
context to reuse; the task prompt always carries the ticket context once.

**Migration**: Use the replacement requirement "Role task prompts carry full
ticket context without duplicates" below.

### Requirement: Bestpractices selections are cached and reused

**Reason**: The in-memory per-ticket/context/budget selection cache is
replaced by durable project memory files per agent, reused while the
bestpractices fingerprint is unchanged and rebuilt when bestpractices changes.

**Migration**: Project memory reuse/rebuild is specified in the
`project-memory` capability and the replacement agent requirement below.

### Requirement: Status agents evaluate needfulness before performing role work

**Reason**: Needfulness evaluation moves from an instruction inside the task
prompt and the `unicron-verdict: not-needed` task verdict to a dedicated
tool-free first turn with the `unicron-needfulness:` protocol, before any
other work begins; the task prompt no longer asks for needfulness.

**Migration**: Use the replacement requirement "Role steps determine
needfulness before any other work" below.

### Requirement: Role steps record structured bestpractices selection audit

**Reason**: The audit record must reflect project memory reuse/rebuild,
remove all budget and over-budget fields, and add memory version/path state.

**Migration**: Use the replacement requirement "Role steps record structured
project-memory audit" below.

## MODIFIED Requirements

### Requirement: A step waits for the agent run to finish

When a role's step delivers its prompt, the system SHALL treat the run as
finished only when the session reports idle for that run (the session
detail's `time.idle` marks completion of the delivered prompt, not an earlier
run on a reused session), and SHALL read the turn's response from the
transcript only afterwards. When the completion budget expires, the system
SHALL continue polling until termination is known before recording a timeout
failure and allowing a retry. A prompt delivery that does not return in time
SHALL fall through to the completion poll rather than re-deliver the prompt
(a re-delivery would run the agent twice).

#### Scenario: Prompt response returns before the run finishes

- **WHEN** the prompt request returns while the session is still running
- **THEN** the runner polls the session detail until the delivered run reports idle, and only then reads the transcript and parses the turn response

#### Scenario: A second prompt on a reused session

- **WHEN** a role step delivers a later prompt to a session that already completed an earlier run (such as the needfulness turn followed by memory-selection turns and the task prompt)
- **THEN** the earlier run's idle marker does not finish the later prompt, and the runner waits until the idle marker reflects that later run

#### Scenario: Session never reports idle

- **WHEN** the session does not report idle within the step's wait budget
- **THEN** the step remains non-retryable until termination is known, and only then is a named timeout failure recorded

#### Scenario: Prompt delivery does not return in time

- **WHEN** the prompt request does not return within its delivery budget
- **THEN** the prompt is not re-sent, and the runner waits for completion by polling the session detail instead

### Requirement: Needfulness decisions are recorded in the step audit

Every status step's bestpractices/audit record SHALL include the role's
needfulness decision and, when skipped, the skip reason, plus project memory
fields (version, path, reused, rebuilt) when guardrails were evaluated; the
ticket detail API and dashboard drill-down SHALL render these so a reviewer
can see why a role did or did not perform work and which memory version
supplied its guardrails. Existing audit records without the fields SHALL
decode as before.

#### Scenario: Skip reason rendered in drill-down

- **WHEN** a status step is skipped because the ticket is not needed for that role
- **THEN** the ticket's audit record exposes the not-needed decision and reason and the drill-down renders it

#### Scenario: Needed decision recorded

- **WHEN** a status step proceeds because the ticket is needed for that role
- **THEN** its audit record exposes the needed decision and its memory fields

#### Scenario: Legacy audit records decode unchanged

- **WHEN** a ticket carries audit records persisted before this change
- **THEN** they decode and render without needfulness or memory fields and
  any legacy `over_budget` omission decodes as an unknown omission rather
  than failing drill-down

### Requirement: Role prompts require per-piece bestpractices attestation

When a task prompt includes applied bestpractices guardrails from project
memory, the prompt SHALL direct the agent to attest, in its final assistant
message, each kept piece id with either an applied statement carrying concrete
evidence from the work or a not-applicable statement carrying a reason, using
a machine-readable line format. The runner SHALL parse these attestation
lines, match them against the kept pieces of that step, record each kept
piece's status (applied, not-applicable, or missing) and evidence in the
step's audit record, and flag any kept piece without an attestation. Unknown
piece ids SHALL be ignored with a warning. A missing attestation SHALL be
flagged in the audit record and ticket drill-down, and SHALL NOT by itself
fail a step whose verdict is otherwise valid.

#### Scenario: Prompt requests per-piece attestation

- **WHEN** an implementer task prompt includes project-memory guardrail pieces `vol-01-code#1-1-clarity` and `vol-02-deps#1-scope`
- **THEN** the prompt lists those kept piece ids and shows the required attestation line format with applied and not-applicable variants

#### Scenario: Applied and not-applicable attestations are recorded

- **WHEN** the final assistant message attests one kept piece as applied with evidence and another as not applicable with a reason
- **THEN** the audit record shows the applied piece with its evidence, the not-applicable piece with its reason, and no missing flags for those pieces

#### Scenario: Missing attestation is flagged

- **WHEN** a kept piece has no valid attestation line in the role's final assistant message
- **THEN** the audit record marks that piece missing and the ticket drill-down flags it, while the step's verdict outcome is unchanged

#### Scenario: Unknown piece attestation is ignored

- **WHEN** an attestation line names a piece id that was not kept for the step
- **THEN** the runner logs a warning and does not add it to the step's recorded attestations

#### Scenario: No kept pieces needs no attestation

- **WHEN** a step applies no bestpractices pieces
- **THEN** no attestation lines are required and the audit record displays no missing-attestation flags

### Requirement: Task prompts keep a stable static prefix and batch tool use

The task prompt SHALL place role-invariant static blocks (verdict protocol and
operating rules) before dynamic project-memory guardrails, ticket context,
and step asks so shared static text forms a stable prompt prefix. Operating
rules SHALL instruct agents to batch related shell/build/test actions into
fewer tool calls and to avoid leaving verification harnesses or evidence only
in `/tmp` or other ephemeral paths. Tool-free needfulness and memory-selection
turns and role tool-denial rules SHALL remain in force; verification coverage
requirements SHALL NOT be reduced.

#### Scenario: Static prefix precedes dynamic context

- **WHEN** a task prompt is built
- **THEN** the verdict protocol and operating rules appear before the dynamic project-memory guardrails and ticket context

#### Scenario: Tool batching rule present

- **WHEN** a task prompt includes operating rules
- **THEN** the rules direct batching related shell/build/test actions and keeping evidence in repository paths

## ADDED Requirements

### Requirement: Role steps determine needfulness before any other work

Before any other agent work begins for a ticket, the status-governing agent
SHALL make a quick LLM determination whether the ticket would benefit from
its role — whether working the role's goal to conclusion adds value that
justifies the time and tokens to support the work in the ticket. The runner
SHALL deliver this determination as a tool-free turn before memory
evaluation, selection, model switching, or task work, containing the
ticket's context and the role step ask and asking for only a
`unicron-needfulness:` line: `unicron-needfulness: needed` or
`unicron-needfulness: not-needed: <reason>`. A missing assistant message,
errored or interrupted run, missing marker, or malformed marker SHALL fail
the step with a `needfulness_*` failure stage and deliver no later prompt.

When the agent answers `not-needed`, it SHALL NOT perform role work or modify
files; the runner SHALL record the skipped decision and reason, count no
failure, send no memory, selection, model-switch, or task prompt, and hand
off to the next lifecycle agent through the existing skipped-step advance
when gates allow (unmet Proposal, Definition of Ready, or Definition of Done
gates still refuse crossing and record the refusal). When the agent answers
`needed`, the runner records the needed decision and continues to project
memory guardrail evaluation and the role task. The task prompt SHALL NOT ask
for needfulness again and SHALL retain the normal verdict protocol without a
`not-needed` verdict option.

#### Scenario: Needfulness turn runs before memory and task work

- **WHEN** a status agent step begins after its session opens
- **THEN** the first prompt is a tool-free needfulness determination turn
  with the ticket context and role step ask, before any memory read/rebuild,
  selection turn, selection model switch, or task prompt

#### Scenario: Needed determination proceeds

- **WHEN** the needfulness turn answers `unicron-needfulness: needed`
- **THEN** the step records the needed decision, evaluates the agent's
  project memory guardrails, and proceeds to the role task

#### Scenario: Not-needed determination skips work and hands off

- **WHEN** the needfulness turn answers `unicron-needfulness: not-needed: <reason>`
- **THEN** no memory or task work runs, no files are modified, the skipped
  decision and reason are recorded without a failure, and the next lifecycle
  agent is triggered when the advance is allowed

#### Scenario: Needfulness protocol violation fails the step

- **WHEN** the needfulness turn ends in a run error, has no assistant
  message, lacks the marker line, or carries a malformed marker
- **THEN** the step is recorded as failed naming the needfulness failure and
  no later memory-selection or task prompt is delivered

#### Scenario: Skip crossing a gate is refused

- **WHEN** a not-needed step would cross an unmet gate (for example leaving
  `idea` with no proposal or entering `done` without DoD inputs)
- **THEN** the gate refuses the transition, the refusal is recorded on the
  ticket, and the ticket does not advance

### Requirement: Role steps evaluate and apply per-agent project memory guardrails

After a status agent answers `needed` in its needfulness turn, the runner
SHALL resolve the current bestpractices library and the agent's project
memory guardrails before delivering the task prompt. With no configured or
non-empty library it SHALL skip memory evaluation and record a skip reason.
With a library it SHALL reuse a valid matching project memory file as
specified in `project-memory`, applying its Markdown body as guardrails in the
task prompt with per-piece attestation ids from its metadata; otherwise it
SHALL rebuild the memory for this agent with tool-free role/project-focused
document and piece selection, atomically write the memory file, and apply all
resolved selected pieces with no budget. The task prompt SHALL carry the
guardrails under an explicit project-memory guardrail section before the
ticket context and step ask. Memory read/rebuild/write failures, selection
protocol failures, or selection model-switch failures SHALL fail the step
with a named failure stage and deliver no task prompt. Memory reuse SHALL skip
selection turns and selection model switches; rebuild selection SHALL use the
configured selection model when present and restore the role task model
before the task prompt. The runner SHALL NOT inject the sidecar repository's
root `AGENTS.md` or any fixed baseline sidecar text; guardrail content comes
only from the agent's project memory.

#### Scenario: Needed step reuses valid memory guardrails

- **WHEN** a needed role step finds a valid project memory file matching the
  current bestpractices fingerprint
- **THEN** the task prompt carries the memory's Markdown guardrails and its
  kept piece attestation ids, no selection turns or selection model switches
  run, and the audit marks memory reused

#### Scenario: Needed step rebuilds stale or missing memory first

- **WHEN** a needed role step finds no memory file or one whose fingerprint,
  role, schema, metadata, or body markers do not match
- **THEN** the runner runs role/project-focused document and piece selection,
  writes the rebuilt memory file atomically, and uses its pieces for the task
  prompt guardrails

#### Scenario: Selection model switches around memory rebuild

- **WHEN** a selection model is configured for the role or instance and
  memory rebuild selection runs
- **THEN** the runner switches the session to the selection model before the
  document-selection prompt and restores the role task model before the task
  prompt; a switch or restore failure fails the step and sends no later prompt

#### Scenario: Memory reuse skips selection model switches

- **WHEN** memory is reused without selection turns
- **THEN** no selection model switch or restore call is made and the task
  prompt runs on the role task model

#### Scenario: No library keeps the needfulness-first task path

- **WHEN** no bestpractices library is configured or it is empty
- **THEN** the needfulness turn still runs, memory is skipped with a recorded
  reason, and a needed step proceeds to the task prompt without guardrails

#### Scenario: Project memory write failure delivers no task prompt

- **WHEN** rebuilding memory fails to write the project memory file
- **THEN** the step fails naming `project_memory_write`, no task prompt or
  verdict parsing runs, and the previously valid memory remains intact

#### Scenario: Sidecar root guidance is never injected

- **WHEN** the bestpractices sidecar repository has a root `AGENTS.md` or a
  role-foundations document
- **THEN** the root `AGENTS.md` is not read into any agent prompt or memory
  file, no fixed sidecar baseline is prepended, and only pieces selected into
  the agent's project memory appear as bestpractices guardrails

### Requirement: Role steps record structured project-memory audit

Every role step SHALL record a structured bestpractices audit record on the
ticket, stored in the ticket's existing audit event trail without requiring a
SQL schema migration. The record SHALL include the role, step outcome, the
needfulness decision and reason, task model and effort, selection model and
effort when memory rebuild selection ran, project memory version, path,
reused and rebuilt flags, selected document ids, requested piece ids in
selection order, kept pieces (id, document id, character length), omitted
pieces with an omission reason (`duplicate_subsumed` or `unknown`), total
kept characters, and whether selection was skipped (for example no library
configured, no documents selected, or memory reused). The record SHALL NOT
include any budget field or over-budget omission reason. The record SHALL be
exposed through the ticket detail API and dashboard drill-down so a reviewer
can see what guidance each role actually received and whether project memory
was reused or rebuilt.

#### Scenario: Memory rebuild selection is recorded

- **WHEN** a role step rebuilds its project memory and completes
- **THEN** its audit record names the models, memory version and path, rebuilt
  flag, selected documents, kept piece ids and lengths, omitted duplicate or
  unknown pieces, and total kept characters

#### Scenario: Memory reuse is recorded

- **WHEN** a role step reuses a valid project memory file
- **THEN** its audit record records the memory version, path, reused flag,
  selected documents/pieces from memory metadata, and no selection run

#### Scenario: Omitted pieces and reasons are recorded

- **WHEN** selected pieces are subsumed by an ancestor or unknown
- **THEN** the audit record lists each omitted piece with `duplicate_subsumed`
  or `unknown` while kept pieces remain applied

#### Scenario: No selected documents is recorded

- **WHEN** the agent answers `unicron-documents: none` or no library is configured
- **THEN** the audit record still records the step's models and that selection produced no applied pieces

#### Scenario: Selection failure is recorded

- **WHEN** a memory-selection turn fails a protocol or model-switch rule and the step fails
- **THEN** the ticket audit record records the selection failure stage, the models involved, and any documents or pieces resolved before the failure

### Requirement: Role task prompts carry full ticket context without duplicates

Every role task prompt SHALL carry the current ticket context (guided intake,
linked OpenSpec proposal, supplemental docs, and current-state documentation)
because memory-selection prompts do not carry ticket artifacts. Whenever
ticket context is rendered, each distinct artifact SHALL appear once:
current-state documentation that is also listed among supplemental documents,
or duplicate supplemental documents, SHALL be included only once. Verifier
retry failure context and role-specific instructions remain after the ticket
context and before the step ask as before.

#### Scenario: Task prompt always includes full ticket context

- **WHEN** a task prompt is built after memory reuse or rebuild selection
- **THEN** it includes the ticket intro, guided intake, proposal,
  supplemental documentation, and current-state documentation once each

#### Scenario: Current-state documentation is not duplicated

- **WHEN** the linked change's current-state documentation is also present in
  the ticket's supplemental documentation
- **THEN** the rendered ticket context includes that documentation content
  only once
