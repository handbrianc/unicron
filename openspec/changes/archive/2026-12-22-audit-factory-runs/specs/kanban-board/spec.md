# Spec Delta

## ADDED Requirements

### Requirement: Session list shows model, effort, and closed state

The ticket drill-down's session list SHALL show each session's task model and
effort level next to its role and session id, and SHALL label closed sessions
as closed based on persisted state. The existing model and effort display
SHALL preserve the documented transcript selectors (`.msg-model`,
`.msg-effort`, `.msg-model-switched`).

#### Scenario: Session row shows model and effort badges
- **WHEN** a user opens a ticket drill-down containing a session with a recorded model and variant
- **THEN** the session row displays the model and effort level, and closed sessions are visibly labeled closed

#### Scenario: Closed session stays closed after reload
- **WHEN** a user reloads a ticket drill-down whose session was closed before the server restarted
- **THEN** the session row still shows the closed state

### Requirement: Transcript renders normalized chronological messages

The transcript pane SHALL display messages in chronological order regardless
of the server's raw ordering, SHALL suppress blank or unrenderable rows, and
SHALL present a session's system prompt as a collapsed detail block instead of
an empty or raw row. Assistant model/effort labels, model-switch entries, tool
output, run markers, and live updates SHALL remain visible as specified.

#### Scenario: Out-of-order response renders oldest-first
- **WHEN** the transcript API returns messages in non-chronological order
- **THEN** the pane renders them oldest-first by timestamp

#### Scenario: Blank message rows are not rendered
- **WHEN** a message has an unknown or generic kind with no renderable text or parts
- **THEN** the pane renders no blank row for it

#### Scenario: System prompt appears collapsed
- **WHEN** a transcript contains a system prompt message
- **THEN** the pane presents it as a collapsed detail block that the user can expand

### Requirement: Ticket drill-down shows bestpractices audit

The ticket drill-down SHALL render a bestpractices audit section for each
role step recorded on the ticket, showing the step role and outcome, the
selection and task models with effort levels, selected documents, kept pieces
with their attestation status and evidence or reason, omitted pieces with
reasons, budget and characters used, flagged missing attestations, and the
verifier's QA adherence result. When a ticket has no audit records the section
SHALL state that no bestpractices audit records exist.

#### Scenario: Audit record renders pieces and attestations
- **WHEN** a user opens a ticket drill-down with a completed role step that kept bestpractices pieces
- **THEN** the bestpractices audit section shows the models, selected documents, kept pieces with attestation status, budget usage, and any omitted pieces

#### Scenario: Missing attestation is flagged in the drill-down
- **WHEN** a recorded step has a kept piece without an attestation
- **THEN** the drill-down visibly flags that piece as missing attestation

#### Scenario: Verifier QA result is shown
- **WHEN** a verifier step recorded a QA adherence result
- **THEN** the audit section shows whether QA adherence passed, failed, or was missing

#### Scenario: Empty audit state
- **WHEN** a ticket has no bestpractices audit records
- **THEN** the drill-down states that no bestpractices audit records exist

#### Scenario: Open drill-down refreshes audit on live ticket changes
- **WHEN** an open ticket drill-down receives a live update for its ticket carrying new bestpractices audit records
- **THEN** the audit section updates without closing or reloading the drawer
