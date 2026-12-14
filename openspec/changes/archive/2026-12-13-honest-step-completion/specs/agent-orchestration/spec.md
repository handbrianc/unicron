## ADDED Requirements

### Requirement: A step's verdict reflects the run's outcome

A step SHALL be recorded as completed only when its transcript yields an
explicit verdict line. A run that ended in error (the session's terminal
outcome carries an error), a transcript with no assistant message, and an
assistant message without a verdict line SHALL all be recorded as a
failed step — never as completed — with the failure surfaced on the
ticket and counted toward the consecutive-failure threshold.

#### Scenario: Provider error ends the run

- **WHEN** the session's terminal outcome reports an error (for example
  the provider refuses the request with a usage limit)
- **THEN** the step is recorded as failed with the error surfaced on the
  ticket, and the failure counts toward the consecutive-failure threshold

#### Scenario: Run finishes without a verdict line

- **WHEN** the run finishes without an error but the transcript's
  assistant messages contain no verdict line (or there is no assistant
  message at all)
- **THEN** the step is recorded as failed rather than completed

### Requirement: The planner's draft links to its ticket

When the planner completes having drafted an OpenSpec change into the
factory repo, the runner SHALL attach that change to the ticket — set the
ticket's change link and re-derive the gate inputs — before the advance
attempt, so a raw-idea ticket advances off `idea` on the same completion
flow. The change id SHALL come from the planner's verdict line; when the
verdict carries no id, the runner SHALL fall back to the change directory
newly created under the factory's `openspec/changes/` during the step,
attaching only when exactly one candidate exists. When no draft can be
located, the link SHALL stay unset and the advance SHALL be refused as
today.

#### Scenario: Verdict names the change id

- **WHEN** the planner's verdict line carries the drafted change id
- **THEN** the runner attaches that change to the ticket before the
  advance attempt, and the proposal gate passes on the same completion
  flow

#### Scenario: Verdict carries no id

- **WHEN** the verdict has no change id but exactly one change directory
  with a proposal was created under the factory's `openspec/changes/`
  during the step
- **THEN** the runner attaches that change

#### Scenario: No draft can be located

- **WHEN** the verdict names no id and no unambiguous new change directory
  exists
- **THEN** the ticket's link stays unset, the advance is refused, and the
  refusal is recorded on the ticket
