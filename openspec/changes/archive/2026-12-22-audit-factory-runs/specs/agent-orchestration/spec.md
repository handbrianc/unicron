# Spec Delta

## ADDED Requirements

### Requirement: Role steps record structured bestpractices selection audit

Every role step SHALL record a structured bestpractices audit record on the
ticket, stored in the ticket's existing audit event trail without requiring a
SQL schema migration. The record SHALL include the role, step outcome, task
model and effort, selection model and effort when selection ran, selected
document ids, requested piece ids in selection order, kept pieces (id,
document id, character length), omitted pieces with an omission reason
(over-budget, duplicate/subsumed, or unknown), total kept characters,
configured budget, and whether selection was skipped because no library or no
documents were chosen. The record SHALL be exposed through the ticket
detail API and dashboard drill-down so a reviewer can see what guidance each
role actually received.

#### Scenario: Successful selection is recorded
- **WHEN** a role step selects documents and pieces within the budget and completes
- **THEN** its ticket audit record names the selection model, task model, selected documents, kept piece ids and lengths, total characters, and budget

#### Scenario: Omitted pieces and reasons are recorded
- **WHEN** selected pieces exceed the budget or are subsumed or unknown
- **THEN** the audit record lists each omitted piece with its omission reason while kept pieces remain applied

#### Scenario: No selected documents is recorded
- **WHEN** the agent answers `unicron-documents: none` or no library is configured
- **THEN** the audit record still records the step's models and that selection produced no applied pieces

#### Scenario: Selection failure is recorded
- **WHEN** a selection turn fails a protocol or model-switch rule and the step fails
- **THEN** the ticket audit record records the selection failure stage, the models involved, and any documents or pieces resolved before the failure

### Requirement: Role prompts require per-piece bestpractices attestation

When a task prompt includes applied bestpractices pieces, the prompt SHALL
direct the agent to attest, in its final assistant message, each kept piece id
with either an applied statement carrying concrete evidence from the work or
a not-applicable statement carrying a reason, using a machine-readable line
format. The runner SHALL parse these attestation lines, match them against
the kept pieces of that step, record each kept piece's status (applied,
not-applicable, or missing) and evidence in the step's audit record, and
flag any kept piece without an attestation. Unknown piece ids SHALL be
ignored with a warning. A missing attestation SHALL be flagged in the audit
record and ticket drill-down, and SHALL NOT by itself fail a step whose
verdict is otherwise valid.

#### Scenario: Prompt requests per-piece attestation
- **WHEN** an implementer task prompt includes kept pieces `vol-01-code#1-1-clarity` and `vol-02-deps#1-scope`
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

### Requirement: Verifier QA adherence is recorded

Every verifier task prompt SHALL require the verifier to state whether the
verified artifacts satisfy the bestpractices guardrails applied in the step,
using a machine-readable QA adherence line in addition to per-piece
attestations. The runner SHALL parse the verifier's QA adherence result and
record it with the verifier step's bestpractices audit record. A missing or
failing QA adherence statement SHALL be flagged in the audit record and
ticket drill-down; non-verifier roles SHALL NOT be asked for this line.

#### Scenario: Verifier prompt requests QA adherence
- **WHEN** a verifier task prompt is built for a ticket in `verifying`
- **THEN** it asks for a machine-readable QA adherence line stating pass or fail with a reason and the per-piece attestations

#### Scenario: Verifier QA result is recorded
- **WHEN** the verifier's final assistant message contains a pass QA adherence line
- **THEN** the verifier step's audit record shows QA adherence as passing

#### Scenario: Missing or failing verifier QA is flagged
- **WHEN** the verifier's final assistant message has no QA adherence line or reports a failing QA adherence
- **THEN** the audit record flags QA adherence as missing or failing and shows it in the ticket drill-down

#### Scenario: Non-verifier roles do not receive QA adherence instructions
- **WHEN** a planner, implementer, or gatekeeper task prompt is built
- **THEN** it does not contain the verifier QA adherence line instruction
