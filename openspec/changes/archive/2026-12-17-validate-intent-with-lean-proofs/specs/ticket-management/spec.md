# Spec Delta

## MODIFIED Requirements

### Requirement: Definition of Done gates completion

A ticket SHALL NOT reach done until its required tests pass in the
codebase: unit and integration tests for every ticket, plus browser E2E
for dashboard-facing behavior, and its linked OpenSpec change's Lean intent
proof has been verified against the actual proposal, built-code, test-code
artifacts and recorded test results. A ticket SHALL NOT be recorded as
passing its Definition of Done unless the verdict proving it was read in
full: when the transcript a verdict would be read from is truncated, the
verdict SHALL be treated as unavailable and the step SHALL NOT complete.

#### Scenario: Failing tests block completion
- **WHEN** tests fail during verification
- **THEN** the ticket does not reach done and follows the failing-test escalation path

#### Scenario: Missing or failing intent proof blocks completion
- **WHEN** the linked change's Lean intent proof is missing, malformed, or fails Lean verification
- **THEN** the ticket does not reach done and the Definition of Done refusal names the unmet proof criterion

#### Scenario: Done completes the OpenSpec change
- **WHEN** all required tests pass and the Lean intent proof verifies
- **THEN** the ticket reaches done and its OpenSpec change is synced and archived per the factory workflow

#### Scenario: Truncated transcript does not complete a step
- **WHEN** the transcript a step verdict is read from hits its pagination cap and is truncated
- **THEN** the truncation is logged, the verdict is treated as unavailable, the step does not complete, and the failure follows the normal escalation path
