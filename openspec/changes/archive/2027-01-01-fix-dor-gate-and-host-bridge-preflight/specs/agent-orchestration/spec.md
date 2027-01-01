# Agent Orchestration Spec Delta

## ADDED Requirements

### Requirement: Change preflight takes precedence over the project cache in planner prompts

A planner task prompt SHALL include the linked change's canonical environment
preflight summary when one is present, taking precedence over the shared
project cache. The cached project preflight summary SHALL remain the fallback
when the linked change has no preflight yet. Prompt text SHALL identify whether
the summary came from the change or the shared project cache, and SHALL direct
the planner to copy or adapt the summary into the change preflight using only
targeted probes for missing or stale entries. Valid change preflights SHALL
continue to refresh the shared project cache.

#### Scenario: Existing change preflight wins over stale cache

- **WHEN** a planner step runs for a ticket whose linked change has a valid environment-preflight.json while the project cache records stale unavailable tools
- **THEN** the planner prompt uses the linked change preflight summary and does not replace it with the stale cache

#### Scenario: New change reuses project cache

- **WHEN** a planner step runs for a ticket whose linked change has no preflight yet and the project cache has a valid cached preflight
- **THEN** the prompt includes the cached project preflight summary as fallback guidance

### Requirement: Planner and gatekeeper prompts state the canonical preflight shape

The planner and gatekeeper step asks SHALL state the canonical
`environment-preflight.json` shape with `schema`, plain-string `environment`,
a `tools` array of entries carrying `name`, `available`, `path`, `version`,
`probe_command`, `exit_code`, and bounded output, and `missing_required`.
Prompts SHALL direct host-only tools to be probed through
`unicron host-exec <tool> ...` and recorded as host-bridge evidence, and SHALL
warn against unsupported probe wrappers or renamed tool-list keys.

#### Scenario: Planner prompt contains canonical preflight shape

- **WHEN** a planner task prompt is built for an idea ticket
- **THEN** the step ask contains the canonical preflight JSON field names and host-bridge probe guidance

#### Scenario: Gatekeeper remediation prompt contains canonical preflight shape

- **WHEN** a gatekeeper remediation prompt is built for a refused ready ticket
- **THEN** the prompt includes the refusal criteria, the canonical preflight shape, and instructions to repair verification-plan.json or environment-preflight.json within the recorded environment

### Requirement: Gatekeeper failed verdict at Proposed is a review refusal

When a gatekeeper step in the `proposed` status ends with
`unicron-verdict: failed: <summary>`, the runner SHALL treat it as a review
refusal rather than an ordinary failed step: it SHALL record the failed agent
action for audit, record a refused Proposal gate result whose unmet criterion
names the review summary, emit the gate-failed event, and leave the ticket in
`proposed`, without incrementing the consecutive-failure counter or invoking
the repeated-failure block. A gatekeeper retry prompt SHALL include the latest
Proposed review refusal summary. A `contradictory-requirements` verdict SHALL
still escalate immediately to blocked.

#### Scenario: Repeated Proposed review refusals do not block by failure loop

- **WHEN** a proposed ticket receives gatekeeper `failed:` verdicts more times than the configured failure threshold
- **THEN** the ticket remains proposed with recorded review refusals and zero added consecutive failures, not blocked as a repeatedly-failing loop

#### Scenario: Retry prompt carries review refusal

- **WHEN** a gatekeeper step is retried at Proposed after a review refusal
- **THEN** its task prompt includes the latest review refusal summary so it can correct the proposal or verification plan

#### Scenario: Contradictory requirements still blocks immediately

- **WHEN** a proposed ticket receives a gatekeeper `contradictory-requirements:` verdict
- **THEN** the ticket escalates immediately to blocked with the contradictory-requirements case

### Requirement: Verification progression requires a successful implementation checkpoint

The runner SHALL invoke the project lifecycle checkpoint port after a
completed pre-verification implementation role step and before applying or
delegating the outcome that advances toward verification. A checkpoint error
SHALL convert the step outcome into a failed outcome with the checkpoint error
as failure context, so the failure escalation rules bound retries and the
ticket does not advance with uncommitted implementation work.

#### Scenario: Checkpoint runs after implementer completes

- **WHEN** an implementer step completes before verification
- **THEN** the lifecycle checkpoint port is called once for the ticket's project root before the next status trigger is published

#### Scenario: Checkpoint failure becomes a failed step

- **WHEN** the checkpoint port returns an error for a completed implementation step
- **THEN** the step outcome is failed, the ticket records the checkpoint failure, and the step does not advance toward verification

### Requirement: Typed 404 transcript and session closure is handled gracefully

When OpenCode returns a typed HTTP 404 for a session's transcript or session
close, the system SHALL treat the remote session as already gone rather than a
retryable snapshot failure. Session finalization SHALL close the persisted
session record on a typed 404 snapshot failure even without a prior
`snapshot_saved` marker, while preserving any durable transcript rows already
stored. Non-404 snapshot failures SHALL retain the existing retryable
open-session behavior.

#### Scenario: Typed 404 snapshot closes session cleanly

- **WHEN** terminal ticket finalization snapshots a session whose remote OpenCode transcript returns HTTP 404
- **THEN** the session record is recorded closed and no warning leaves it open for repeated retries

#### Scenario: Transient snapshot failure still retries

- **WHEN** the transcript fetch fails with a non-404 error or cannot replace durable rows with empty output
- **THEN** the session stays open, the failure warning is logged, and a later finalization retries the snapshot
