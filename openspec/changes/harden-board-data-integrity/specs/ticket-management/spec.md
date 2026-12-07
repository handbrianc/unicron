# Spec Delta

## MODIFIED Requirements

### Requirement: Definition of Done gates completion

A ticket SHALL NOT reach done until its required tests pass in the
codebase: unit and integration tests for every ticket, plus browser E2E
for dashboard-facing behavior. A ticket SHALL NOT be recorded as passing
its Definition of Done unless the verdict proving it was read in full:
when the transcript a verdict would be read from is truncated, the
verdict SHALL be treated as unavailable and the step SHALL NOT complete.

#### Scenario: Failing tests block completion
- **WHEN** tests fail during verification
- **THEN** the ticket does not reach done and follows the failing-test escalation path

#### Scenario: Done completes the OpenSpec change
- **WHEN** all required tests pass
- **THEN** the ticket reaches done and its OpenSpec change is synced and archived per the factory workflow

#### Scenario: Truncated transcript does not complete a step
- **WHEN** the transcript a step verdict is read from hits its pagination cap and is truncated
- **THEN** the truncation is logged, the verdict is treated as unavailable, the step does not complete, and the failure follows the normal escalation path
