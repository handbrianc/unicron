# Spec Delta

## ADDED Requirements

### Requirement: Verification plan parsing accepts agent field aliases

The verification-plan reader SHALL accept canonical snake_case JSON and common
agent aliases: `testPaths` for `test_paths`, `capabilityEvidence` for
`evidence`, and `browser_e2e`/`browserE2e` for `e2e`; suite evidence and test
paths SHALL accept either a string/single path or a list; the environment
summary SHALL accept a string or be rendered as a non-empty summary from an
object. Syntactically malformed JSON SHALL still fail closed to no plan.

#### Scenario: Planner camelCase plan parses into the gate input
- **WHEN** a change's verification-plan.json uses testPaths and capabilityEvidence arrays plus an environment object
- **THEN** the reader attaches the parsed plan with non-empty test paths, evidence, and environment summary

#### Scenario: Malformed JSON still refuses
- **WHEN** verification-plan.json is not valid JSON
- **THEN** no plan is attached and the Definition of Ready refuses naming the verification-plan criterion

### Requirement: Refused ready tickets refresh on-disk ready inputs during reconciliation

When a `ready` ticket's latest Definition of Ready result was refused, the
reconcile pass SHALL re-derive its ready inputs from the linked change
directory and save only when those inputs changed. Once the refreshed inputs
satisfy the Definition of Ready, reconcile SHALL publish the ready work trigger
instead of skipping the ticket forever. Re-derivation SHALL be idempotent so
unchanged on-disk artifacts do not churn ticket timestamps or versions.

#### Scenario: Corrected verification plan unblocks ready
- **WHEN** a ready ticket with a refused Definition of Ready has its verification-plan.json corrected on disk
- **THEN** reconcile refreshes the ticket's verification plan and re-derives the ready trigger

#### Scenario: Unchanged missing plan waits without churn
- **WHEN** the change directory still lacks a valid verification plan across reconcile ticks
- **THEN** the ticket stays ready without saving unchanged ready inputs
