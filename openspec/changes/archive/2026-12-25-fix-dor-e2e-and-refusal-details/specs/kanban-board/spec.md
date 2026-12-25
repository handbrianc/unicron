# Spec Delta

## MODIFIED Requirements

### Requirement: Drill-down shows verification plan, lifecycle, and honest suite evidence

The ticket drill-down SHALL expose the ticket's verification plan (planned
suite commands, runnable status, evidence, test paths, environment summary),
the latest refused Definition of Ready evaluation (every unmet criterion and
its timestamp when the latest readiness gate result was refused), the recorded
project lifecycle report (archived/synced/committed/cleaned state, verified
project Lean proof change ids, CodeGraph update state, and guidance update
state, or failure reason), each recorded suite's execution status, evidence and
residual risk, and whether a bestpractices audit record reused a cached
selection. Suite rows SHALL distinguish executed pass/fail from inapplicable,
not-run, and manual states rather than showing only a boolean pass/fail chip.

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
