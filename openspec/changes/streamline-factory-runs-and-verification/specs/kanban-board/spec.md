# kanban-board Delta

## MODIFIED Requirements

### Requirement: Drill-down shows verification plan, lifecycle, and honest suite evidence

The ticket drill-down SHALL expose the ticket's verification plan (planned
suite commands, runnable status, evidence, test paths, environment summary,
`browser_facing` declaration, distinct host and browser E2E suites), the
canonical environment preflight summary and blockers, the latest refused
Definition of Ready evaluation (every unmet criterion and its timestamp when
the latest readiness gate result was refused), the recorded project lifecycle
report (archived/synced/committed/cleaned state, verified evidence-binding
project Lean proof change ids, CodeGraph update state, and guidance update
state, or failure reason), each recorded suite's execution status, evidence,
browser engine or residual risk, the human browser-verification decision or
outstanding manual-smoke state, the evidence-binding label on the intent proof,
and whether a bestpractices audit record reused or rebuilt project memory.
Suite rows SHALL distinguish executed pass/fail from inapplicable, not-run, and
manual states and SHALL render host E2E separately from browser E2E rather than
showing only a boolean pass/fail chip.

#### Scenario: Verification plan visible before implementation
- **WHEN** a ticket carries an attached verification plan
- **THEN** the drill-down shows the planned suites, whether each is runnable
  with its evidence summary, the `browser_facing` declaration, and the preflight
  summary

#### Scenario: Browser verification state is visible
- **WHEN** a browser-facing ticket has executed browser E2E, a human manual-smoke
  sign-off/waiver, or outstanding manual smoke
- **THEN** the drill-down shows which browser verification state applies and
  names outstanding manual smoke as not satisfied

#### Scenario: Host and browser E2E rows stay distinct
- **WHEN** a ticket records both `host_e2e` and browser `e2e` results
- **THEN** the drill-down renders them as distinct suites and does not label a
  host harness as browser E2E

#### Scenario: Readiness refusal visible in drill-down
- **WHEN** a ready ticket's latest Definition of Ready evaluation was refused
- **THEN** the drill-down renders a Definition of Ready failure section listing every unmet criterion and the refusal timestamp

#### Scenario: No readiness refusal section when approved
- **WHEN** a ticket's latest Definition of Ready evaluation was approved or none exists
- **THEN** the drill-down does not render a Definition of Ready failure section

#### Scenario: Lifecycle outcome visible after done
- **WHEN** a ticket completes lifecycle finalization
- **THEN** the drill-down shows the archived change, synced specs, commit/branch, cleaned artifacts, verified project Lean proofs, CodeGraph update state, and guidance update state, or the lifecycle failure reason

#### Scenario: Evidence-binding proof label is shown
- **WHEN** a ticket carries an intent-proof result
- **THEN** the drill-down labels it as an evidence-binding proof over manifest
  metadata, artifact digests, and suite records rather than a behavioral proof

#### Scenario: Suite status and residual risk rendered honestly
- **WHEN** a ticket records executed, inapplicable, not-run, or manual suite results
- **THEN** the drill-down renders the explicit status, evidence references, and residual risk rather than treating every recorded suite as passed

### Requirement: Ticket drill-down shows project-memory audit records

The ticket drill-down SHALL render a bestpractices audit section for each
role step recorded on the ticket, showing the step role and outcome, the
needfulness decision and skip reason when present, the task model and effort
(and legacy selection model fields only for older records), the bestpractices
library fingerprint and bundle manifest identity, the shared base and role
memory paths with their reused/rebuilt flags, the bundle's kept pieces with
their compact attestation status (applied or waived) and evidence or reason,
any unknown, duplicate, malformed, or over-limit attestation warnings, omitted
pieces with the `duplicate_subsumed` reason, total kept characters as a metric,
and the verifier's QA adherence result. The drill-down SHALL NOT render any
bestpractices budget usage, over-budget omission reason, or per-piece missing
flags for new compact reports; an absent compact compliance report SHALL be
flagged once as missing, and legacy records with per-piece missing flags or
over-budget omissions SHALL decode and render safely. When a ticket has no
audit records the section SHALL state that no bestpractices audit records
exist.

#### Scenario: Audit record renders memory and pieces

- **WHEN** a user opens a ticket drill-down with a completed role step that
  recorded deterministic project-memory guardrails
- **THEN** the bestpractices audit section shows the models, fingerprint,
  bundle manifest, base/role memory paths and reused/rebuilt state, kept pieces
  with compact applied or waived attestations, kept character total, and any
  omitted duplicate pieces

#### Scenario: Unknown or over-limit attestation warning is visible

- **WHEN** a role's compact attestation lines name unkept piece ids, duplicate
  lines, malformed lines, or lines beyond the cap
- **THEN** the drill-down renders those warnings and does not show them as
  accepted attestations

#### Scenario: Missing attestation is flagged in the drill-down

- **WHEN** a processed role step with guardrail pieces has no compact compliance
  report
- **THEN** the drill-down flags the report as missing once rather than marking
  every kept piece individually missing

#### Scenario: Legacy over-budget omission renders safely

- **WHEN** an older audit record contains legacy per-piece missing flags or a
  legacy `over_budget` omission
- **THEN** it decodes and renders safely without failing and without presenting
  any budget line

#### Scenario: Memory reuse or rebuild state is visible

- **WHEN** a role step's bestpractices audit record reused or rebuilt project memory
- **THEN** the drill-down identifies the library fingerprint, base and role
  memory paths, and whether each was reused or rebuilt

#### Scenario: Verifier QA result is shown

- **WHEN** a verifier step recorded a QA adherence result
- **THEN** the audit section shows whether QA adherence passed, failed, or was missing

#### Scenario: Empty audit state

- **WHEN** a ticket has no bestpractices audit records
- **THEN** the drill-down states that no bestpractices audit records exist

#### Scenario: Open drill-down refreshes audit on live ticket changes

- **WHEN** an open ticket drill-down receives a live update for its ticket carrying new bestpractices audit records
- **THEN** the audit section updates without closing or reloading the drawer

### Requirement: Board updates live

The board SHALL reflect ticket state changes without a manual page reload, and
SHALL visibly mark tickets that are actively being worked, including while a
linked agent session is currently generating and while server-side post-Done
lifecycle finalization runs after the final-status role session has gone idle
(for example a ticket waiting in `privacy_compliance_engineer` for archive,
spec sync, project proofs, CodeGraph refresh, guidance refresh, and commit
before moving to `done`). When state changes arrive in rapid succession — for
example while the orchestrator moves a ticket through several factory stages —
the board SHALL serialize and coalesce its refreshes so every open view
converges on the latest server state and an older response never overwrites a
newer one.

#### Scenario: Ticket moves between columns

- **WHEN** a ticket's status changes on the server
- **THEN** any open board view shows the card in the new column without a manual reload

#### Scenario: Rapid stage transitions converge on the latest state

- **WHEN** the orchestrator moves a ticket through multiple pipeline stages within a short burst of events
- **THEN** the open board converges on the ticket's latest column and state without a manual reload and without regressing to an earlier stage

#### Scenario: Active work indicator

- **WHEN** an agent session linked to a ticket is generating
- **THEN** the ticket's card shows an active-work indicator

#### Scenario: Final-status lifecycle work keeps the active-work indicator lit

- **WHEN** the final `privacy_compliance_engineer` role session is idle or skipped
  and the post-Done lifecycle finalization is still running for the ticket
- **THEN** the ticket's card shows the active-work indicator until finalization
  finishes and the ticket advances to `done`
