# ticket-management Delta

## MODIFIED Requirements

### Requirement: Definition of Done gates completion

A ticket SHALL NOT reach done until its required tests pass in the
codebase: unit and integration tests for every ticket, browser verification
for browser-facing tickets (executed browser E2E or a recorded human
manual-smoke sign-off/waiver), and its linked OpenSpec change's
evidence-binding Lean intent proof has been verified against the actual
proposal, built-code, test-code artifacts and recorded test results. A ticket
SHALL NOT be recorded as passing its Definition of Done unless the verdict
proving it was read in full: when the transcript a verdict would be read from
is truncated, the verdict SHALL be treated as unavailable and the step SHALL
NOT complete.

#### Scenario: Failing tests block completion
- **WHEN** tests fail during verification
- **THEN** the ticket does not reach done and follows the failing-test escalation path

#### Scenario: Missing or failing intent proof blocks completion
- **WHEN** the linked change's evidence-binding Lean intent proof is missing, malformed, or fails Lean verification
- **THEN** the ticket does not reach done and the Definition of Done refusal names the unmet proof criterion

#### Scenario: Final-status prerequisite failure opens no privacy session
- **WHEN** a ticket enters the final status with failing test-results or intent proof
- **THEN** the runner records the refusal and failed step without opening a privacy role session

#### Scenario: Browser-facing ticket without browser verification blocks completion
- **WHEN** a browser-facing ticket has no executed browser E2E pass and no
  recorded human manual-smoke sign-off or waiver
- **THEN** the ticket does not reach done and the Definition of Done refusal
  names the unmet browser verification criterion

#### Scenario: Done completes the OpenSpec change
- **WHEN** all required tests pass, browser verification is satisfied, and the evidence-binding Lean intent proof verifies
- **THEN** the ticket reaches done and its OpenSpec change is synced and archived per the factory workflow

#### Scenario: Truncated transcript does not complete a step
- **WHEN** the transcript a step verdict is read from hits its pagination cap and is truncated
- **THEN** the truncation is logged, the verdict is treated as unavailable, the step does not complete, and the failure follows the normal escalation path

### Requirement: Definition of Ready requires a runnable verification plan

A ticket SHALL NOT move from ready to implementing until a verification plan is
recorded as a Definition of Ready gate input: the linked change's
`verification-plan.json` declares an explicit boolean `browser_facing`, names
a non-empty command, at least one project-relative planned test path,
capability evidence citing the canonical environment preflight explaining how
runnability was confirmed, `runnable: true` for each required suite — unit and
integration always, plus browser `e2e` when `browser_facing` is true — and a
non-empty environment summary. A `host_e2e` suite entry SHALL be distinct from
browser `e2e` and SHALL NOT satisfy the browser E2E requirement. Browser E2E
on a non-browser ticket SHALL NOT be required: an omitted browser `e2e` suite
or one explicitly recorded as not applicable SHALL be accepted, while any
`test_paths` listed for an optional suite SHALL still stay project-relative and
an invalid listed path SHALL refuse the gate naming the suite and offending
path. A browser-facing ticket whose browser `e2e` is not runnable SHALL be
refused unless the ticket carries a recorded human browser-verification waiver
approving manual browser smoke; with that waiver the plan SHALL record the
manual smoke plan and evidence instead of claiming browser E2E ran. Every path
that derives ready inputs from the change directory SHALL attach the parsed
verification plan and preflight to the ticket. A missing, malformed,
unevidenced, or `runnable: false` required suite, missing `browser_facing`
declaration, or invalid path SHALL refuse the Definition of Ready gate naming
the suite and the specific unmet field, invalid path, or recorded blocker
reason.

#### Scenario: Missing verification plan refuses ready
- **WHEN** a ticket attempts to enter implementing and its linked change has no valid `verification-plan.json`
- **THEN** the Definition of Ready is refused with an unmet criterion requiring a runnable verification plan

#### Scenario: Runnable plan satisfies the criterion
- **WHEN** the change's verification plan names runnable unit and integration commands with preflight-cited capability evidence, repository-relative test paths, and `browser_facing: false`, and the plan is attached to the ticket
- **THEN** the Definition of Ready no longer reports verification capability as unmet

#### Scenario: Unrunnable planned suite refuses ready
- **WHEN** a required suite in the verification plan records `runnable: false` with a capability limitation
- **THEN** the Definition of Ready is refused naming that suite and the limitation instead of allowing implementation to proceed

#### Scenario: Dashboard-facing ticket plans browser E2E
- **WHEN** the ticket's plan declares `browser_facing: true` and omits a runnable browser `e2e` command or its planned test path
- **THEN** the Definition of Ready is refused and names browser E2E as unmet

#### Scenario: Browser-facing ticket without browser capability refuses ready
- **WHEN** a browser-facing ticket records browser `e2e` as `runnable: false` without a recorded human browser-verification waiver
- **THEN** the Definition of Ready is refused naming the browser E2E blocker instead of accepting an inapplicable suite

#### Scenario: Recorded human waiver permits manual browser smoke plan
- **WHEN** a browser-facing ticket carries a recorded human waiver approving
  manual browser smoke and its plan records that manual smoke plan with
  repository-relative evidence paths
- **THEN** the Definition of Ready accepts the plan when unit and integration
  satisfy their requirements

#### Scenario: Missing browser-facing declaration refuses ready
- **WHEN** the verification plan omits the boolean `browser_facing` field
- **THEN** the Definition of Ready is refused naming the missing browser-facing declaration

#### Scenario: Optional browser E2E marked not applicable does not refuse ready
- **WHEN** the ticket's plan declares `browser_facing: false` and omits browser E2E or records it with `runnable: false` and no test paths as not applicable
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

### Requirement: Test results record honest execution state and evidence

Every required suite's recorded result SHALL declare an explicit execution
status — `executed`, `inapplicable`, `not_run`, or `manual` — and the
Definition of Done gate SHALL evaluate that status rather than a bare boolean.
An `executed` suite SHALL be recorded as passing only with a non-empty summary,
non-empty project-relative evidence entries, and a non-empty project-relative
`output_ref`; `not_run`, `manual`, and unspecified statuses SHALL NOT satisfy a
required suite. Host-side E2E harnesses (including Node or fake-DOM tests) SHALL
be recorded under the optional `host_e2e` suite or integration, never under
browser `e2e`; `e2e` SHALL mean browser E2E and an executed browser E2E result
SHALL declare its browser engine and browser-runner evidence. An `inapplicable`
suite SHALL be accepted for a required unit or integration suite only with a
non-empty justification summary and a recorded non-empty `residual_risk`, and
SHALL NOT be accepted for browser `e2e` on a browser-facing ticket. Absolute,
escaping, URL-like, or `tmp/` evidence/output references SHALL be rejected. The
Lean intent-proof evidence SHALL count a required suite only when the recorded
suite state satisfies its criterion by these rules.

#### Scenario: Executed pass requires real evidence
- **WHEN** a required suite is `executed` and passing but lacks a summary, repository evidence paths, or a project-relative output reference
- **THEN** the Definition of Done refuses the ticket and names the missing evidence criterion

#### Scenario: Not-run or manual suite cannot complete a ticket
- **WHEN** a required suite is recorded as `not_run`, `manual`, or without a status
- **THEN** the Definition of Done refuses the ticket and the failure follows the normal escalation path

#### Scenario: Inapplicable suite requires justification and residual risk
- **WHEN** a non-browser required suite is recorded as `inapplicable` with a justification but the test results carry no residual-risk statement
- **THEN** the Definition of Done refuses the ticket naming the missing residual risk

#### Scenario: Dashboard-facing E2E cannot be marked inapplicable
- **WHEN** a browser-facing ticket records its browser E2E suite as `inapplicable`
- **THEN** the Definition of Done refuses the ticket because browser-facing browser E2E must actually run or be covered by recorded human browser verification

#### Scenario: Host or fake-DOM harness cannot satisfy browser E2E
- **WHEN** a browser-facing ticket records a Node or fake-DOM test as `e2e`
  without a declared browser engine and browser-runner evidence
- **THEN** the Definition of Done refuses the ticket and names browser E2E as
  unmet; the host harness may satisfy only `host_e2e` or integration

#### Scenario: Placeholder pass no longer completes
- **WHEN** a verifier records `passed: true` with a placeholder or docs-only summary instead of the honest status/evidence shape
- **THEN** the Definition of Done refuses the ticket and the step is recorded as failed rather than completing

## ADDED Requirements

### Requirement: Definition of Ready requires canonical environment preflight

Before a ticket moves from ready to implementing, the Definition of Ready gate
SHALL consume the linked change's
`openspec/changes/<change-id>/environment-preflight.json` as a gate input. The
artifact SHALL parse, carry a non-empty schema and environment summary and
probed tool entries, cover every executable named by the planned suite
commands, and be cited by the plan's capability evidence. A missing, malformed,
incomplete, or non-citing preflight SHALL refuse ready naming the environment
preflight criterion and the missing executable or field.

#### Scenario: Complete preflight satisfies the criterion
- **WHEN** the change has a valid environment preflight covering every planned
  suite executable and the plan evidence cites it
- **THEN** the Definition of Ready no longer reports environment preflight as
  unmet

#### Scenario: Missing or malformed preflight refuses ready
- **WHEN** the change has no environment-preflight.json or it does not parse
- **THEN** the Definition of Ready is refused naming the environment preflight criterion

#### Scenario: Preflight missing a planned suite executable refuses ready
- **WHEN** the verification plan names a suite command whose executable has no
  entry in the environment preflight
- **THEN** the Definition of Ready is refused naming the suite and missing
  executable

#### Scenario: Preflight and plan blocker agree
- **WHEN** a planned suite executable is recorded unavailable by preflight and
  the suite records `runnable: false` with matching evidence
- **THEN** the gate refuses ready naming the suite and recorded blocker rather
  than treating the plan as runnable

### Requirement: Browser verification is recorded by humans and required before done

A ticket whose verification plan declares `browser_facing: true` SHALL satisfy
the browser verification gate input before reaching done: either its recorded
`e2e` suite is an executed passing browser E2E with browser-runner evidence, or
the ticket carries a recorded human browser-verification decision. The human
decision SHALL be recorded only through the server's human ticket action
(never accepted from an agent-authored test-result or verdict) and SHALL carry
the human actor identity, timestamp, status (`manual_smoke_passed` or
`waived`), a non-empty summary, and either a repository-relative manual-smoke
evidence path or a waiver reason. A pending or outstanding manual smoke
checklist, an absent human decision, or a documentation statement that manual
smoke remains outstanding SHALL NOT satisfy browser verification; the
Definition of Done SHALL refuse done naming browser verification unmet. A
non-browser ticket SHALL NOT require this gate input.

#### Scenario: Outstanding manual smoke blocks done
- **WHEN** a browser-facing ticket has no executed browser E2E pass and its
  release documentation or checklist still says manual browser smoke is
  outstanding
- **THEN** done is refused naming browser verification as unmet

#### Scenario: Executed browser E2E satisfies browser verification
- **WHEN** a browser-facing ticket records a passing executed browser E2E with
  browser engine and evidence
- **THEN** browser verification is satisfied without a separate human decision

#### Scenario: Human manual-smoke sign-off satisfies browser verification
- **WHEN** a human records manual-smoke sign-off with a repository-relative
  evidence path for a browser-facing ticket
- **THEN** browser verification is satisfied and done may proceed when every
  other gate input passes

#### Scenario: Human waiver satisfies browser verification
- **WHEN** a human records a browser-verification waiver with a non-empty
  reason for a browser-facing ticket
- **THEN** browser verification is satisfied and the waiver and actor are
  visible in the ticket audit and drill-down

#### Scenario: Agent cannot self-record browser sign-off or waiver
- **WHEN** a verifier or other agent writes a browser smoke result into test
  results or its final message
- **THEN** the server does not treat it as the human browser-verification
  decision and done remains refused until a human records the decision

#### Scenario: Non-browser ticket skips browser verification
- **WHEN** the verification plan declares `browser_facing: false`
- **THEN** the Definition of Done does not require browser E2E or a human
  browser-verification decision
