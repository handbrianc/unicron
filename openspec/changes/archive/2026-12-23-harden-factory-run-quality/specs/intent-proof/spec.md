# Spec Delta

## ADDED Requirements

### Requirement: Proof suites honor recorded execution status

Generated intent-proof evidence SHALL mark a suite as passing only when its
recorded `test-results.json` suite satisfies the Definition of Done suite
criterion: an `executed` suite that passed, or a justified `inapplicable` suite
with recorded residual risk. Suites recorded as `not_run`, `manual`, or without
a valid status SHALL be encoded as not passing, so a claim requiring that suite
fails Lean verification even when a legacy boolean-style placeholder was
present.

#### Scenario: Not-run suite does not satisfy a proof claim
- **WHEN** a claim requires the unit suite and `test-results.json` records unit as `not_run`
- **THEN** generated evidence marks the unit suite not passing and Lean verification refuses the claim

#### Scenario: Executed passing suite satisfies a proof claim
- **WHEN** a claim requires the integration suite and `test-results.json` records an executed passing integration suite with evidence
- **THEN** generated evidence marks the integration suite passing and the claim can verify when its artifacts and proof hold

#### Scenario: Inapplicable suite counts only when honestly justified
- **WHEN** a non-E2E required suite is recorded as `inapplicable` with justification and residual risk
- **THEN** the proof evidence counts that suite as satisfying the claim; without justification or residual risk the gate refuses the result before proof completion
