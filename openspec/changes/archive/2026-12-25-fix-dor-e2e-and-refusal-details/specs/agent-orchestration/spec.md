# Spec Delta

## MODIFIED Requirements

### Requirement: Verification-plan prompts specify the exact JSON shape

The planner and gatekeeper step asks SHALL state the exact
`verification-plan.json` snake_case shape: `unit`, `integration`, and
(when dashboard-facing) `e2e` suites with `command`, `runnable`, string
`evidence`, and repository-relative `test_paths` array, plus a plain-string
`environment` summary. The ask SHALL warn against camelCase aliases such as
`testPaths`/`capabilityEvidence` and against an object `environment`. The ask
SHALL state that browser E2E is optional for non-dashboard tickets and may be
omitted or explicitly marked `runnable: false` with evidence explaining it is
not applicable, while any listed `test_paths` remain repository-relative.

#### Scenario: Planner ask names exact schema
- **WHEN** the planner step ask is built for a ticket linked to change `<change-id>`
- **THEN** it includes the exact verification-plan JSON shape with snake_case keys and string environment

#### Scenario: Gatekeeper ask names exact schema
- **WHEN** the gatekeeper step ask is built for a proposed ticket
- **THEN** it includes the exact verification-plan JSON shape when confirming or correcting the plan

#### Scenario: Prompts explain optional browser E2E
- **WHEN** the planner or gatekeeper step ask is built
- **THEN** it states that optional browser E2E for non-dashboard tickets may be omitted or marked not applicable
