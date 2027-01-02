# ticket-management Specification

## Purpose

Tickets are the atomic unit of factory work: each ticket carries an OpenSpec proposal in INVEST format plus supplemental documentation, tracks Definition of Ready and Definition of Done as first-class state, and refuses to let code be written before Ready.

## Requirements

### Requirement: Tickets are atomic

Each ticket SHALL represent exactly one independently deliverable outcome, and a ticket whose proposal covers more than one outcome SHALL NOT pass the Definition of Ready gate.

#### Scenario: Multi-concern proposal rejected
- **WHEN** a reviewer determines a ticket's proposal bundles multiple independently deliverable outcomes
- **THEN** the ticket fails Definition of Ready and stays out of implementation until it is split into atomic tickets

### Requirement: Every ticket links an INVEST-format OpenSpec proposal

Each ticket SHALL link to an OpenSpec change containing its proposal and supplemental documentation, and the ticket SHALL expose that content in its drill-down.

#### Scenario: Ticket created from an OpenSpec change
- **WHEN** a ticket is created for an existing OpenSpec change
- **THEN** the ticket links to that change's proposal and supplemental docs automatically

#### Scenario: Ticket created from a raw idea
- **WHEN** a ticket is created from an idea with no OpenSpec change yet
- **THEN** creation atomically reserves a unique OpenSpec change directory for a derived title-based ID, or uses the creator's explicit ID, links the ticket to the change, and the ticket enters the idea column pending its proposal

#### Scenario: Drafted proposal links back
- **WHEN** the planner completes for the current idea status and a proposal exists on disk for the ticket's reserved change
- **THEN** the proposal gate on leaving `idea` passes, the ticket links the proposal content, and the ticket advances to the next lifecycle status (`ux_researcher`) for the next status agent rather than directly to `proposed`

### Requirement: Definition of Ready gates implementation

A ticket SHALL NOT move from ready to implementing until its Definition of Ready is met: current-state documentation written, implementation broken down atomically, and the proposal approved by a human.

The presence of either `tasks.md` or `checklist.md` in the linked change is task-breakdown evidence. Every path that derives the ready inputs from the change on disk — the server's creation and draft-attach derivation and the runner's drafted-proposal attach — SHALL record the atomicity verdict from that evidence, preferring `checklist.md` and falling back to `tasks.md`, and SHALL name the file it used in the recorded rationale.

The presence of either `design.md` or `design-notes.md` in the linked change is current-state documentation evidence. Every path that derives the ready inputs from the change on disk — the server's creation and draft-attach derivation and the runner's drafted-proposal attach — SHALL seed the ticket's current-state documentation from that evidence, preferring `design.md` and falling back to `design-notes.md`.

#### Scenario: Advance refused while not ready
- **WHEN** a ticket attempts to enter implementing with unmet Definition of Ready criteria
- **THEN** the transition is refused and the unmet criteria are listed on the ticket

#### Scenario: Ready ticket advances
- **WHEN** the proposal is human-approved and all Definition of Ready criteria are met
- **THEN** the ticket advances to implementing and its agent role is invoked

#### Scenario: Runner attach records atomicity from tasks.md
- **WHEN** the runner attaches a drafted proposal whose change directory carries `tasks.md` and no `checklist.md`
- **THEN** the atomicity verdict is recorded with a rationale naming `tasks.md`, and the ticket's Definition of Ready no longer reports the breakdown as unmet

#### Scenario: Current-state documentation from design-notes.md
- **WHEN** a derivation path reads a change directory carrying `design-notes.md` and no `design.md`
- **THEN** the ticket's current-state documentation is seeded from `design-notes.md`, and the Definition of Ready no longer reports current-state documentation as unmet

#### Scenario: design.md preferred when both current-state docs exist
- **WHEN** a change directory carries both `design.md` and `design-notes.md`
- **THEN** the ticket's current-state documentation is seeded from `design.md`

### Requirement: Definition of Done gates completion

The Definition of Done gate SHALL require passing recorded suites, a verified
evidence-binding Lean intent proof, and a completed project lifecycle report.
Before opening a final-status role session, the runner SHALL refresh on-disk
test-results and proof inputs and evaluate the non-lifecycle DoD prerequisites;
when they fail, the refusal and failed-step record SHALL be produced without
opening a privacy_compliance_engineer session. The final `privacy_compliance_engineer`
step SHALL be independently marked needed/skipped by its needfulness decision;
only a refused Definition of Done after the step fails the step.

#### Scenario: Failing tests block completion

- **WHEN** recorded unit or integration tests fail or required suites are missing
- **THEN** the Definition of Done gate refuses the advance to done

#### Scenario: Missing or failing intent proof blocks completion

- **WHEN** the linked change's intent proof is missing or fails verification
- **THEN** the Definition of Done gate refuses the advance to done and names the proof failure

#### Scenario: Final-status prerequisite failure opens no privacy session

- **WHEN** a ticket enters the final status with failing test-results or intent proof
- **THEN** the runner records the refusal and failed step without opening a privacy role session

#### Scenario: Done completes the OpenSpec change

- **WHEN** all Definition of Done criteria and the project lifecycle are satisfied
- **THEN** the ticket advances to done and its linked change is archived and committed

#### Scenario: Truncated transcript does not complete a step

- **WHEN** a role step's transcript snapshot is truncated or cannot be captured
- **THEN** the step does not complete successfully and the ticket does not advance

### Requirement: Human escalation moves tickets to blocked

The system SHALL move a ticket to blocked when any of the defined human-in-the-loop cases occurs, recording the triggering case and the reason on the ticket.

#### Scenario: Proposal awaits human approval
- **WHEN** a ticket's proposal is complete and ready for review
- **THEN** the ticket moves to blocked with case "proposal approval" and the board prompts a human to review it

#### Scenario: Contradictory requirements detected
- **WHEN** a reviewer detects requirements in the current change that contradict accepted past changes
- **THEN** the ticket moves to blocked with case "contradictory requirements" and cites both sides of the contradiction

### Requirement: Creation captures details and context

The dashboard's ticket creation form SHALL capture the idea's details and
context as guided intake — a goal, constraints, and acceptance criteria — and
the ticket SHALL persist that intake and expose it in its drill-down. The
planner invoked for the ticket SHALL receive the captured intake as context.
Tickets promoted from a verified PRD discovery SHALL capture the idea intent as
the goal, the covered document intent references as constraints, and the idea
acceptance criteria as acceptance; candidates from an unproven discovery SHALL
never be created as tickets.

#### Scenario: Guided intake on the creation form
- **WHEN** a user opens the ticket creation form
- **THEN** it asks for a goal, constraints, and acceptance criteria alongside the title

#### Scenario: Intake reaches the planner
- **WHEN** a ticket with captured intake is created
- **THEN** the planner invoked for it receives the goal, constraints, and acceptance criteria as context

#### Scenario: Intake is visible in the drill-down
- **WHEN** a user opens a ticket that has captured intake
- **THEN** the drill-down shows the goal, constraints, and acceptance criteria

#### Scenario: Verified PRD discovery populates idea ticket intake
- **WHEN** a verified PRD discovery candidate is promoted to an idea ticket
- **THEN** the ticket carries the idea intent as goal, covered source intent references as constraints, and acceptance criteria as acceptance

#### Scenario: Unproven candidate is never an idea ticket
- **WHEN** a PRD discovery proof fails or is refused
- **THEN** no ticket exists in `idea` status for that discovery's candidates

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

### Requirement: Proposal auto-approval setting controls unattended approval

The system SHALL persist an instance setting `auto_approve_proposals` with a
default of `false`, exposed as a toggle in the dashboard and through the
settings API. When the setting is `true`, Unicorn SHALL automatically record
approval for tickets whose OpenSpec proposal exists and has no approval yet,
including tickets created with an existing proposal, tickets whose planner
draft is attached later, tickets whose proposal was already pending when the
setting is turned on, and blocked `proposal_approval` tickets, which SHALL be
approved and returned to their prior status. When the setting is `false`, the
system SHALL NOT automatically approve proposals and a human SHALL record the
approval before the Definition of Ready can pass.

#### Scenario: Toggle on auto-approves newly linked proposals
- **WHEN** the auto-approve proposals setting is enabled and a ticket acquires a proposal
- **THEN** the ticket records approval automatically without a human clicking Approve

#### Scenario: Toggle off requires human approval
- **WHEN** the auto-approve proposals setting is disabled and a ticket acquires a proposal
- **THEN** the ticket remains unapproved and the Definition of Ready refuses until a human approves it

#### Scenario: Enabling the setting approves pending proposals and resumes blocked tickets
- **WHEN** the setting is turned on while tickets have unapproved proposals or are blocked on `proposal_approval`
- **THEN** those tickets are approved automatically and blocked proposal-approval tickets return to their prior status

#### Scenario: Automatic approval is attributed honestly
- **WHEN** the system records an automatic proposal approval
- **THEN** the approval audit event identifies the system actor and automatic approval identity rather than claiming a human actor approved it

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
the project lifecycle: the change is archived under implementation and its
specs synced under the project's `openspec/` tree, the ticket's linked change
Lean intent proof verifies, the project's CodeGraph index is updated, the
project's `AGENTS.md` is refreshed through OpenCode `/init` with its
implemented-changes block updated for the change, stray verified ELF core
dumps and temporary debris under the project root are removed without touching
proof/result artifacts, and the resulting repository state is committed with
git. The lifecycle SHALL attempt and record unrelated active/archived proof
verification results as advisory failures without blocking this ticket when its
linked change proof verifies. The lifecycle report SHALL record the baseline
commit sha and committed head sha. The lifecycle outcome SHALL be recorded on
the ticket as a gate input; a failed lifecycle step SHALL refuse the `done`
advance naming the failure and count as a failed verifier step through the
normal escalation path.

#### Scenario: Completed lifecycle lets done proceed
- **WHEN** every other Definition of Done criterion is met and the project lifecycle archived the change, verified the linked Lean proof, updated CodeGraph, refreshed guidance through OpenCode `/init`, cleaned stray artifacts, and committed the repository
- **THEN** the lifecycle report is recorded on the ticket and the ticket advances to done

#### Scenario: Archive or commit failure refuses done
- **WHEN** the project lifecycle cannot archive the OpenSpec change, verify the linked project Lean proof, update CodeGraph, refresh guidance through OpenCode `/init`, clean debris, or commit the repository
- **THEN** the Definition of Done refuses the advance with the lifecycle failure and the verifier step is recorded as failed for escalation

#### Scenario: Lifecycle is idempotent on retry
- **WHEN** a verifier step retries after a partially completed lifecycle
- **THEN** already archived changes, existing guidance entries, unchanged proof verifications, absent debris, and nothing-to-commit states are handled as successful no-ops rather than errors

#### Scenario: Archived project proofs must verify
- **WHEN** the ticket's linked change proof fails verification, or an unrelated project proof fails while the linked proof passes
- **THEN** a linked failure fails the lifecycle and blocks done naming the change; an unrelated failure is recorded on the lifecycle report without blocking this ticket

#### Scenario: Unrelated project proof failures are advisory
- **WHEN** an unrelated archived project proof fails while the ticket's linked change proof verifies
- **THEN** the failure is recorded on the lifecycle report as advisory and the ticket may still complete

#### Scenario: Manual done advance requires the same lifecycle
- **WHEN** a human advances a verifying ticket toward done
- **THEN** the Definition of Done gate still requires a completed lifecycle report covering archive, proofs, CodeGraph, `/init` guidance, cleanup, and commit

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

### Requirement: Tickets belong to one project context

Every ticket SHALL be stamped with the active factory project at creation, and
all ticket addressing (OpenSpec change directory, sessions, transcripts, and
mutations) SHALL follow that stamp. A ticket's OpenSpec change reservation SHALL
de-collide only against change directories and tickets in the target project,
so separate projects reserve change ids independently. Ticket detail, mutations,
session opening/closing, and transcript reads SHALL be scoped to the active
project; a ticket stamped to another project SHALL be refused rather than read
or mutated through the active project's context.

#### Scenario: Change ids are reserved independently per project
- **WHEN** two projects each create a ticket with the same title and no explicit change id
- **THEN** each project reserves the same title-derived change id in its own `openspec/changes/` and neither ticket's link is affected by the other project's tickets

#### Scenario: A ticket's change directory stays in its own project
- **WHEN** a ticket is created under a project and later another project becomes active
- **THEN** the ticket's change directory, proposal reads, and session addressing continue to resolve inside its stamped project, and the ticket is hidden/refused by the active project's board and actions

#### Scenario: Cross-project ticket detail is refused
- **WHEN** a ticket detail request names a ticket stamped to a non-active project
- **THEN** the request is refused with a project mismatch error and does not read the other project's documents

#### Scenario: Cross-project mutation is refused
- **WHEN** advance, approve, escalate, resume, stop, session open, or transcript access targets a ticket stamped to a non-active project
- **THEN** the request is refused with a project mismatch error and the ticket is unchanged

### Requirement: Persisted statuses cover the bestpractices role catalog

The ticket status domain SHALL accept all nineteen role-backed status slugs:
`idea`, `ux_researcher`, `product_designer`, `proposed`, `ready`,
`implementing`, `frontend_engineer`, `data_engineer`, `ai_ml_engineer`,
`platform_engineer`, `security_engineer`, `technical_writer`, `verifying`,
`devops_release_engineer`, `site_reliability_engineer`, `support_engineer`,
`privacy_compliance_engineer`, `done`, and `blocked`. Storage and API status
parsing SHALL round-trip every slug.

#### Scenario: New role status round-trips through storage
- **WHEN** a ticket is persisted with any of the new role statuses
- **THEN** loading it returns the same status and the database CHECK constraint accepts the slug

#### Scenario: Unknown status is rejected
- **WHEN** a ticket is written with a status slug outside the nineteen-role set
- **THEN** storage refuses it and the API continues to return an invalid-status refusal for unknown slugs

### Requirement: Canonical environment preflight accepts agent field aliases

The canonical environment preflight parser SHALL accept the alternate field
names and nested probe shapes agents emit for the same evidence: `schema` or
`schema_version`; environment summary text from `environment_summary`,
`summary`, or `environment` (including a nested `environment.summary`);
probed tool lists from `tools`, `probes`, `probed_executables`, or
`executables` (plus `host_bridge_probes` merged as tool evidence); probe
commands from `probe_command`, `command`, string `probe`, or nested
`version_probe`/`path_probe` objects; and version or bounded output from
`version`, `version_or_output`, `version_or_bounded_output`, `probe_output`,
`output`, or `bounded_output`. Tool lookup SHALL match an executable against
exact entry names, the first whitespace token of qualified entry names (for
example `cargo (host bridge)` for `cargo`), or the executable parsed from the
entry's `probe_command` (for example `npx-playwright` with a
`unicron host-exec npx ...` probe for `npx`), preferring an available exit-0
entry. Available host-bridge probes SHALL override stale missing-required
entries for the same effective executable. It SHALL still fail closed on
malformed JSON, missing schema or environment summary, no probes, a probe
without name/probe command/exit code, or an available tool without a resolved
path and version or output. Parse or validation error detail SHALL be recorded
on the ticket and persisted with it so reloads and DoR refusals retain the
detail.

#### Scenario: Live probes and nested probe shapes parse

- **WHEN** a change's environment-preflight.json uses `probes` with `command`/`output`, `executables` with string `probe`, `version_or_bounded_output`, nested `version_probe`, or an object `environment` carrying `summary`
- **THEN** the parsed canonical preflight records the tools and summary and the Definition of Ready gate can evaluate suite coverage

#### Scenario: Qualified and probed tool names satisfy coverage

- **WHEN** a preflight records available `cargo (host bridge)` or `npx-playwright` entries whose names or probe commands identify the planned suite executable
- **THEN** the Definition of Ready accepts the available entry for `cargo` or `npx` instead of refusing for lack of an exact entry name

#### Scenario: Malformed preflight still fails closed

- **WHEN** environment-preflight.json is malformed JSON or omits required structural fields
- **THEN** no preflight is attached, the ticket records and persists the parse or validation failure detail, and the Definition of Ready refusal names that detail

### Requirement: Definition of Ready covers host-bridge suite executables

The Definition of Ready preflight check SHALL extract the actual executable
from a planned verification command after stripping leading environment
assignments, unwrapping `unicron host-exec`, and unwrapping shell `-c`/`-lc`
script wrappers. When preflight evidence records both a container (unavailable)
and a host-bridge (available) probe for that executable, the host-bridge entry
SHALL satisfy coverage. A command whose recorded environment genuinely lacks
the executable SHALL remain refused with the probe evidence.

#### Scenario: Host-exec cargo suite checks cargo coverage

- **WHEN** a verification plan command starts with `unicron host-exec cargo test` and the preflight records available host-bridge cargo evidence
- **THEN** the Definition of Ready requires coverage for `cargo`, not `unicron`, and accepts the host-bridge probe

#### Scenario: Shell wrapper checks the inner tool

- **WHEN** a verification plan command is `unicron host-exec sh -c 'cargo build && node --test ...'`
- **THEN** the Definition of Ready checks the inner executable (`cargo`) rather than demanding preflight coverage for `sh`

#### Scenario: Recorded unavailable tool still refuses

- **WHEN** a planned suite invokes a bare `cargo test` command and the preflight records cargo unavailable with a nonzero probe
- **THEN** the Definition of Ready refuses naming the unavailable executable and probe evidence until the plan or preflight is repaired

### Requirement: Refused ready tickets trigger bounded gatekeeper remediation

When a ready ticket's latest Definition of Ready result is refused, its human
approval is already recorded, refreshed on-disk inputs still do not satisfy the
gate, and reconcile is due, reconcile SHALL publish a remediation trigger for
the gatekeeper role at the ready status instead of skipping the ticket
forever. The remediation prompt SHALL include the latest refusal criteria and
may correct the change's verification plan or preflight. A completed
remediation that still fails Definition of Ready SHALL be recorded as a failed
remediation step with the unmet criteria as evidence so the existing failure
threshold bounds retries and eventually blocks for human input. Missing human
approval SHALL remain on the proposal-approval escalation path rather than
auto-remediation.

#### Scenario: Refused ready ticket receives gatekeeper remediation

- **WHEN** a ready ticket is approved but refused by the Definition of Ready because its preflight could not cover the planned suite
- **THEN** reconcile publishes a gatekeeper remediation trigger with the refusal criteria and the gatekeeper can repair the change artifacts before implementation

#### Scenario: Still-refused remediation is bounded

- **WHEN** gatekeeper remediation completes but the Definition of Ready gate still refuses, or the remediation step fails
- **THEN** the remediation outcome is recorded as a failure and repeated failed remediations escalate to blocked at the configured failure threshold

#### Scenario: Unapproved proposal is not auto-remediated

- **WHEN** a ready ticket fails Definition of Ready because the human approval criterion is unmet
- **THEN** the proposal-approval escalation path handles the ticket and reconcile does not auto-trigger gatekeeper remediation

### Requirement: Implementation work is checkpointed before verification

Before a completed pre-verification implementation role step can advance
toward verification, the runner SHALL commit the project's current repository
state with the Unicron identity and message `unicron: checkpoint
<change-id>`, excluding `.unicron/**`. A checkpoint commit failure SHALL fail
the step instead of silently advancing uncommitted work. No-change checkpoints
SHALL be successful no-ops. The final lifecycle commit remains
`unicron: complete <change-id>`.

#### Scenario: Implementer work is committed before the next role

- **WHEN** a pre-verification implementation role completes its step in a project git repository with written files
- **THEN** the runner creates a `unicron: checkpoint <change-id>` commit before delegating the next status, leaving no untracked implementation files

#### Scenario: Checkpoint failure blocks advance

- **WHEN** the checkpoint commit cannot be created
- **THEN** the step is recorded as failed and the ticket does not advance toward verification

#### Scenario: Unrelated project memory stays uncommitted

- **WHEN** a checkpoint commit runs with `.unicron` project memory or lookup files present
- **THEN** those internal files are excluded from the checkpoint commit

### Requirement: Tickets persist a project work-order rank

Tickets SHALL persist an optional project-scoped `work_order` sequence (Postgres
column `tickets.work_order`, serialized field defaulting for legacy payloads).
New tickets SHALL receive the next sequential rank above existing tickets of
their project; candidates promoted from a verified PRD discovery SHALL receive
ranks in evaluated work order so the promoted sequence matches the evaluated
order. Ticket listings and summaries SHALL expose the persisted rank. Tickets
without a persisted rank (legacy rows) SHALL fall back to creation order
(created-at then id) and sort before ranked rows. Execution order is
deterministic: persisted `work_order` ascending, then created-at, then id.
Rank assignment SHALL be additive and SHALL NOT rewrite existing ticket ids or
manifest proof inputs.

#### Scenario: New ticket gets next work-order rank
- **WHEN** a ticket is created in a project whose highest persisted work-order rank is N
- **THEN** the new ticket is saved with `work_order = N + 1`

#### Scenario: Promoted PRD tickets receive evaluated ranks
- **WHEN** multiple PRD candidates are promoted in one request or batch
- **THEN** their persisted work orders increase in evaluated work-order sequence

#### Scenario: Legacy ticket without rank still orders deterministically
- **WHEN** a ticket row predates the migration and has no persisted work order
- **THEN** it reads with `work_order = null` and orders before ranked rows by creation time then id

#### Scenario: Ticket summary exposes rank
- **WHEN** the board or API returns ticket summaries
- **THEN** each ranked ticket summary includes its persisted work-order rank

### Requirement: Tickets record changed-file and diff provenance

A ticket's lifecycle/checkpoint evidence SHALL record the repository baseline
commit sha before ticket changes and the committed head sha, and the ticket
detail API SHALL expose changed files and per-file line diffs for that ticket's
linked change. Paths SHALL be confined to the project repository, internal
directories excluded, and output bounded for file count, size, binary files,
and line count. Legacy completed tickets without stored baselines SHALL derive
their baseline from the first commit matching their linked change id.

#### Scenario: Completed ticket exposes baseline-to-head changed files

- **WHEN** a user opens a completed ticket whose change was checkpointed and committed
- **THEN** the ticket changes API lists files changed between the recorded baseline and head with status and addition/deletion counts

#### Scenario: Active ticket exposes uncommitted changes

- **WHEN** a ticket has a linked change with working-tree or untracked files before its first checkpoint
- **THEN** the changes API includes those files relative to the project baseline

#### Scenario: Diff endpoint returns bounded line-numbered hunks

- **WHEN** a user requests a file diff for a changed text file
- **THEN** the response contains line-numbered added/deleted/context lines suitable for side-by-side rendering, and binary or oversized files are marked rather than returning unbounded data

#### Scenario: Unsafe paths and internal directories are refused

- **WHEN** a requested diff path is absolute, traverses outside the project, is not in the ticket diff, or targets `.git`/`.unicron`
- **THEN** the server refuses without reading outside the project root

#### Scenario: Legacy ticket derives baseline from change commits

- **WHEN** a completed legacy ticket lacks a stored baseline sha but has checkpoint/complete commits naming its linked change id
- **THEN** the changes API derives the baseline from the first matching commit's parent
