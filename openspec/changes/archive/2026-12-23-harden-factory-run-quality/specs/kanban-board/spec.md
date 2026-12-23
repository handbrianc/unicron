# Spec Delta

## ADDED Requirements

### Requirement: Drill-down shows verification plan, lifecycle, and honest suite evidence

The ticket drill-down SHALL expose the ticket's verification plan (planned
suite commands, runnable status, evidence, test paths, environment summary),
the recorded project lifecycle report (archived/synced/committed/cleaned state
or failure reason), each recorded suite's execution status, evidence and
residual risk, and whether a bestpractices audit record reused a cached
selection. Suite rows SHALL distinguish executed pass/fail from inapplicable,
not-run, and manual states rather than showing only a boolean pass/fail chip.

#### Scenario: Verification plan visible before implementation
- **WHEN** a ticket carries an attached verification plan
- **THEN** the drill-down shows the planned suites and whether each is runnable with its evidence summary

#### Scenario: Lifecycle outcome visible after done
- **WHEN** a ticket completes lifecycle finalization
- **THEN** the drill-down shows the archived change, synced specs, commit/branch, cleaned artifacts, and guidance update state, or the lifecycle failure reason

#### Scenario: Suite status and residual risk rendered honestly
- **WHEN** a ticket records executed, inapplicable, not-run, or manual suite results
- **THEN** the drill-down renders the explicit status, evidence references, and residual risk rather than treating every recorded suite as passed

### Requirement: Transcript tool blocks show exit, truncation, and output reference

The transcript pane SHALL render a structured tool call's exit status when
present, mark truncated output distinctly, and display the stored
`output_ref` so a reviewer can identify the source invocation. Tool blocks
reconstructed from closed-session fallback data SHALL use the same rendering
as live tool blocks without breaking the existing tool block selectors.

#### Scenario: Fallback tool block shows recorded details
- **WHEN** the closed-session fallback serves a transcript whose stored tool record includes exit status, truncated output, and output reference
- **THEN** the transcript pane renders the tool block with those details

#### Scenario: Existing tool block selectors remain stable
- **WHEN** a live or fallback transcript renders a tool part
- **THEN** it keeps the existing tool block name/status/input/output/error markup and selectors
