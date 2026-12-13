## ADDED Requirements

### Requirement: A step waits for the agent run to finish

When a role's step delivers its prompt, the system SHALL treat the run as
finished only when the session reports idle (the session detail's
`time.idle`), polling within a bounded wait, and SHALL read the step's
verdict from the transcript only afterwards. The wait SHALL be bounded: a
session that never reports idle fails the step with a named timeout error
instead of hanging the runner, and a prompt delivery that does not return in
time SHALL fall through to the completion poll rather than re-deliver the
prompt (a re-delivery would run the agent twice).

#### Scenario: Prompt response returns before the run finishes
- **WHEN** the prompt request returns while the session is still running
- **THEN** the runner polls the session detail until it reports idle, and only then reads the transcript and parses the verdict

#### Scenario: Session never reports idle
- **WHEN** the session does not report idle within the step's wait budget
- **THEN** the step fails with a named timeout error, the failure is recorded on the ticket, and the reconcile loop may re-derive the work

#### Scenario: Prompt delivery does not return in time
- **WHEN** the prompt request does not return within its delivery budget
- **THEN** the prompt is not re-sent, and the runner waits for completion by polling the session detail instead

### Requirement: The reconcile does not duplicate an in-flight step

While a role's step for a ticket is in flight, the reconcile loop SHALL NOT
re-derive a work trigger for that ticket and role. A step is in flight when
the role's latest session for the ticket opened after the ticket's last
save; a session opened after the last save but older than the step-duration
bound is a crashed step's remnant, and the reconcile SHALL re-derive the
work trigger for it.

#### Scenario: A multi-minute step does not accumulate duplicate triggers
- **WHEN** a role's step runs for many reconcile intervals (the completion wait makes minutes normal)
- **THEN** the reconcile publishes no further trigger for that ticket and role until the step's save lands

#### Scenario: A crashed step's trigger flows again
- **WHEN** the role's latest session for the ticket opened after the ticket's last save but is older than the step-duration bound
- **THEN** the reconcile re-derives the work trigger
