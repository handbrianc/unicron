# Spec Delta

## ADDED Requirements

### Requirement: Definition of Ready requires a runnable verification plan

A ticket SHALL NOT move from ready to implementing until a verification plan is
recorded as a Definition of Ready gate input: the linked change's
`verification-plan.json` names a non-empty command, at least one project-relative
planned test path, capability evidence explaining how runnability was
confirmed, and `runnable: true` for each required suite — unit and integration
always, plus browser E2E when the ticket is dashboard-facing — and a non-empty
environment summary. Every path that derives ready inputs from the change
directory SHALL attach the parsed verification plan to the ticket. A missing,
malformed, unevidenced, or `runnable: false` suite SHALL refuse the Definition
of Ready gate naming the unmet criterion and any recorded blocker reason.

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

#### Scenario: Planned paths stay in the repository
- **WHEN** a verification plan names an absolute path, a path escaping the project, a URL-like reference, or a `tmp/` path
- **THEN** the plan is invalid and the Definition of Ready is refused for the affected suite

### Requirement: Test results record honest execution state and evidence

Every required suite's recorded result SHALL declare an explicit execution
status — `executed`, `inapplicable`, `not_run`, or `manual` — and the
Definition of Done gate SHALL evaluate that status rather than a bare boolean.
An `executed` suite SHALL be recorded as passing only with a non-empty summary,
non-empty project-relative evidence entries, and a non-empty project-relative
`output_ref`; `not_run`, `manual`, and unspecified statuses SHALL NOT satisfy a
required suite. An `inapplicable` suite SHALL be accepted for a required unit
or integration suite only with a non-empty justification summary and a
recorded non-empty `residual_risk`, and SHALL NOT be accepted for browser E2E
on a dashboard-facing ticket. Absolute, escaping, URL-like, or `tmp/`
evidence/output references SHALL be rejected. The Lean intent-proof evidence
SHALL count a required suite only when the recorded suite state satisfies its
criterion by these rules.

#### Scenario: Executed pass requires real evidence
- **WHEN** a required suite is `executed` and passing but lacks a summary, repository evidence paths, or a project-relative output reference
- **THEN** the Definition of Done refuses the ticket and names the missing evidence criterion

#### Scenario: Not-run or manual suite cannot complete a ticket
- **WHEN** a required suite is recorded as `not_run`, `manual`, or without a status
- **THEN** the Definition of Done refuses the ticket and the failure follows the normal escalation path

#### Scenario: Inapplicable suite requires justification and residual risk
- **WHEN** a non-E2E required suite is recorded as `inapplicable` with a justification but the test results carry no residual-risk statement
- **THEN** the Definition of Done refuses the ticket naming the missing residual risk

#### Scenario: Dashboard-facing E2E cannot be marked inapplicable
- **WHEN** a dashboard-facing ticket records its browser E2E suite as `inapplicable`
- **THEN** the Definition of Done refuses the ticket because dashboard-facing browser E2E must actually run

#### Scenario: Placeholder pass no longer completes
- **WHEN** a verifier records `passed: true` with a placeholder or docs-only summary instead of the honest status/evidence shape
- **THEN** the Definition of Done refuses the ticket and the step is recorded as failed rather than completing

### Requirement: Done requires completed project lifecycle hygiene

A ticket SHALL NOT reach done until its linked OpenSpec change has completed
the project lifecycle: the change is archived and its specs synced under the
project's `openspec/` tree, the project's `AGENTS.md` implemented-changes block
is refreshed for the change, stray verified ELF core dumps and temporary
debris under the project root are removed without touching proof/result
artifacts, and the resulting repository state is committed with git. The
lifecycle outcome SHALL be recorded on the ticket as a gate input; a failed
lifecycle step SHALL refuse the `done` advance naming the failure and count as
a failed verifier step through the normal escalation path.

#### Scenario: Completed lifecycle lets done proceed
- **WHEN** every other Definition of Done criterion is met and the project lifecycle archived the change, refreshed guidance, cleaned stray artifacts, and committed the repository
- **THEN** the lifecycle report is recorded on the ticket and the ticket advances to done

#### Scenario: Archive or commit failure refuses done
- **WHEN** the project lifecycle cannot archive the OpenSpec change, update guidance, clean debris, or commit the repository
- **THEN** the Definition of Done refuses the advance with the lifecycle failure and the verifier step is recorded as failed for escalation

#### Scenario: Lifecycle is idempotent on retry
- **WHEN** a verifier step retries after a partially completed lifecycle
- **THEN** already archived changes, existing guidance entries, absent debris, and nothing-to-commit states are handled as successful no-ops rather than errors
