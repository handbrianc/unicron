# Spec Delta

## MODIFIED Requirements

### Requirement: Definition of Ready requires a runnable verification plan

A ticket SHALL NOT move from ready to implementing until a verification plan is
recorded as a Definition of Ready gate input: the linked change's
`verification-plan.json` names a non-empty command, at least one project-relative
planned test path, capability evidence explaining how runnability was
confirmed, and `runnable: true` for each required suite — unit and integration
always, plus browser E2E when the ticket is dashboard-facing — and a non-empty
environment summary. Browser E2E on a non-dashboard ticket SHALL NOT be
required: an omitted browser E2E suite or one explicitly recorded as not
applicable SHALL be accepted, while any `test_paths` listed for an optional
suite SHALL still stay project-relative and an invalid listed path SHALL refuse
the gate naming the suite and offending path. Every path that derives ready
inputs from the change directory SHALL attach the parsed verification plan to
the ticket. A missing, malformed, unevidenced, or `runnable: false` required
suite SHALL refuse the Definition of Ready gate naming the suite and the
specific unmet field, invalid path, or recorded blocker reason.

#### Scenario: Missing verification plan refuses ready
- **WHEN** a ticket attempts to enter implementing and its linked change has no valid `verification-plan.json`
- **THEN** the Definition of Ready is refused with an unmet criterion requiring a runnable verification plan

#### Scenario: Runnable plan satisfies the criterion
- **WHEN** the change's verification plan names runnable unit and integration commands with capability evidence and repo-relative test paths, and the plan is attached to the ticket
- **THEN** the Definition of Ready no longer reports verification capability as unmet

#### Scenario: Unrunnable planned suite refuses ready
- **WHEN** a required suite in the verification plan records `runnable: false` with a capability limitation
- **THEN** the Definition of Ready is refused naming that suite and the limitation instead of allowing implementation to proceed

#### Scenario: Dashboard-facing ticket plans browser E2E
- **WHEN** the ticket is marked dashboard-facing and the verification plan omits a runnable browser E2E command or its planned test path
- **THEN** the Definition of Ready is refused and names browser E2E as unmet

#### Scenario: Optional browser E2E marked not applicable does not refuse ready
- **WHEN** the ticket is not dashboard-facing and its verification plan omits browser E2E or records it with `runnable: false` and no test paths as not applicable
- **THEN** the Definition of Ready accepts the plan when unit and integration satisfy their requirements

#### Scenario: Invalid optional browser E2E path still refuses
- **WHEN** a verification plan lists an absolute path, a path escaping the project, a URL-like reference, or a `tmp/` path for browser E2E even when browser E2E is optional
- **THEN** the Definition of Ready is refused naming browser E2E and the offending path

#### Scenario: Planned paths stay in the repository
- **WHEN** a verification plan names an absolute path, a path escaping the project, a URL-like reference, or a `tmp/` path
- **THEN** the plan is invalid and the Definition of Ready is refused for the affected suite

#### Scenario: Refusal names the missing plan field
- **WHEN** a required planned suite records an empty command, missing test paths, missing capability evidence, or `runnable: false`
- **THEN** the Definition of Ready refusal states which suite and field need correction, including the blocker reason when recorded

## ADDED Requirements

### Requirement: Definition of Ready refusals expose unmet criteria on ticket detail

The ticket detail API SHALL expose the ticket's latest refused Definition of
Ready evaluation, including every unmet criterion, the decider identity, and
the evaluation timestamp, and SHALL omit it when the latest Definition of Ready
evaluation was approved or none exists. Older persisted ticket detail payloads
without the field SHALL decode with no refusal recorded.

#### Scenario: Refused ready ticket exposes criteria
- **WHEN** a ticket's latest Definition of Ready result was refused and the client fetches the ticket detail
- **THEN** the detail includes the refusal's gate, decider, timestamp, and every unmet criterion

#### Scenario: Approved readiness omits stale refusal
- **WHEN** the ticket's latest Definition of Ready result was approved
- **THEN** the ticket detail does not report a Definition of Ready refusal
