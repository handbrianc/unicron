# kanban-board Delta

## REMOVED Requirements

### Requirement: Ticket drill-down shows bestpractices audit

**Reason**: The audit now records project memory reuse/rebuild state and
removes budget usage and over-budget omission reasons.

**Migration**: Use the replacement requirement "Ticket drill-down shows
project-memory audit records" below.

## MODIFIED Requirements

### Requirement: Drill-down shows verification plan, lifecycle, and honest suite evidence

The ticket drill-down SHALL expose the ticket's verification plan (planned
suite commands, runnable status, evidence, test paths, environment summary),
the latest refused Definition of Ready evaluation (every unmet criterion and
its timestamp when the latest readiness gate result was refused), the recorded
project lifecycle report (archived/synced/committed/cleaned state, verified
project Lean proof change ids, CodeGraph update state, and guidance update
state, or failure reason), each recorded suite's execution status, evidence and
residual risk, and whether a bestpractices audit record reused or rebuilt
project memory. Suite rows SHALL distinguish executed pass/fail from
inapplicable, not-run, and manual states rather than showing only a boolean
pass/fail chip.

#### Scenario: Verification plan visible before implementation
- **WHEN** a ticket carries an attached verification plan
- **THEN** the drill-down shows the planned suites and whether each is runnable with its evidence summary

#### Scenario: Readiness refusal visible in drill-down
- **WHEN** a ready ticket's latest Definition of Ready evaluation was refused
- **THEN** the drill-down renders a Definition of Ready failure section listing every unmet criterion and the refusal timestamp

#### Scenario: No readiness refusal section when approved
- **WHEN** a ticket's latest Definition of Ready evaluation was approved or none exists
- **THEN** the drill-down does not render a Definition of Ready failure section

#### Scenario: Lifecycle outcome visible after done
- **WHEN** a ticket completes lifecycle finalization
- **THEN** the drill-down shows the archived change, synced specs, commit/branch, cleaned artifacts, verified project Lean proofs, CodeGraph update state, and guidance update state, or the lifecycle failure reason

#### Scenario: Suite status and residual risk rendered honestly
- **WHEN** a ticket records executed, inapplicable, not-run, or manual suite results
- **THEN** the drill-down renders the explicit status, evidence references, and residual risk rather than treating every recorded suite as passed

## ADDED Requirements

### Requirement: Ticket drill-down shows project-memory audit records

The ticket drill-down SHALL render a bestpractices audit section for each
role step recorded on the ticket, showing the step role and outcome, the
needfulness decision and skip reason when present, the selection and task
models with effort levels, project memory version and path, whether project
memory was reused or rebuilt, selected documents, kept pieces with their
attestation status and evidence or reason, omitted pieces with reasons
(`duplicate_subsumed` or `unknown`), total kept characters as a metric,
flagged missing attestations, and the verifier's QA adherence result. The
drill-down SHALL NOT render any bestpractices budget usage or over-budget
omission reason. When a ticket has no audit records the section SHALL state
that no bestpractices audit records exist.

#### Scenario: Audit record renders memory and pieces

- **WHEN** a user opens a ticket drill-down with a completed role step that recorded project memory guardrails
- **THEN** the bestpractices audit section shows the models, memory
  version/path and reused/rebuilt state, selected documents, kept pieces with
  attestation status, kept character total, and any omitted pieces

#### Scenario: Legacy over-budget omission renders safely

- **WHEN** an older audit record contains a legacy `over_budget` omission
- **THEN** it decodes as an unknown omission and the drill-down renders it
  without failing or presenting any budget line

#### Scenario: Memory reuse or rebuild state is visible

- **WHEN** a role step's bestpractices audit record reused or rebuilt project memory
- **THEN** the drill-down identifies the memory version/path and whether it was reused or rebuilt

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
