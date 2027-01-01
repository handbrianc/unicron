# agent-orchestration Delta

## REMOVED Requirements

### Requirement: Role steps evaluate and apply per-agent project memory guardrails

**Reason**: The two tool-free LLM selection turns, selection model switches, and
unbounded per-role memory bodies are replaced by deterministic sidecar role
bundles, a shared base plus role overlay, hard bundle caps, and local on-demand
lookup; selection latency and duplicated guardrail content dominated the Pong
run without commensurate review value.

**Migration**: Use the replacement requirement "Role steps apply deterministic
project-memory guardrails from sidecar bundles" below together with the
`project-memory` and `factory-configuration` delta specs.

### Requirement: Role prompts require per-piece bestpractices attestation

**Reason**: Per-piece attestation produced 1,146 boilerplate lines (95.5% of
all final role text) and repeated self-reporting was inconsistent across
retries; a compact evidence report replaces it and unknown ids are surfaced in
the audit instead of only logged.

**Migration**: Use the replacement requirement "Role prompts require compact
bestpractices compliance attestation" below; legacy audit records keep
decoding.

### Requirement: Role steps record structured project-memory audit

**Reason**: Selection model/audit fields and per-piece missing flags no longer
describe deterministic bundle builds, shared base/role memory, or compact
compliance reports; the replacement record retains legacy decoding while
recording the actual deterministic inputs and rejected attestations.

**Migration**: Use the replacement requirement "Role steps record structured
deterministic project-memory audit" under ADDED Requirements below.

## MODIFIED Requirements

### Requirement: Role steps determine needfulness before any other work

Before any other agent work begins for a ticket, the status-governing agent
SHALL make a quick LLM determination whether the ticket would benefit from
its role — whether working the role's goal to conclusion adds value that
justifies the time and tokens to support the work in the ticket. The runner
SHALL deliver this determination as a tool-free turn before memory evaluation
or task work, containing the ticket's context and the role step ask and asking
for only a `unicron-needfulness:` line: `unicron-needfulness: needed` or
`unicron-needfulness: not-needed: <reason>`. A missing assistant message,
errored or interrupted run, missing marker, or malformed marker SHALL fail
the step with a `needfulness_*` failure stage and deliver no later prompt.

When the agent answers `not-needed`, it SHALL NOT perform role work or modify
files; the runner SHALL record the skipped decision and reason, count no
failure, send no memory or task prompt, and hand off to the next lifecycle
agent through the existing skipped-step advance when gates allow (unmet
Proposal, Definition of Ready, or Definition of Done gates still refuse
crossing and record the refusal). When the agent answers `needed`, the runner
records the needed decision and continues to project-memory guardrail
application and the role task. The task prompt SHALL NOT ask for needfulness
again and SHALL retain the normal verdict protocol without a `not-needed`
verdict option.

#### Scenario: Needfulness turn runs before memory and task work

- **WHEN** a status agent step begins after its session opens
- **THEN** the first prompt is a tool-free needfulness determination turn
  with the ticket context and role step ask, before any memory read/build or
  task prompt

#### Scenario: Needed determination proceeds

- **WHEN** the needfulness turn answers `unicron-needfulness: needed`
- **THEN** the step records the needed decision, applies the agent's
  deterministic project-memory guardrails, and proceeds to the role task

#### Scenario: Not-needed determination skips work and hands off

- **WHEN** the needfulness turn answers `unicron-needfulness: not-needed: <reason>`
- **THEN** no memory or task work runs, no files are modified, the skipped
  decision and reason are recorded without a failure, and the next lifecycle
  agent is triggered when the advance is allowed

#### Scenario: Needfulness protocol violation fails the step

- **WHEN** the needfulness turn ends in a run error, has no assistant
  message, lacks the marker line, or carries a malformed marker
- **THEN** the step is recorded as failed naming the needfulness failure and
  no later memory or task prompt is delivered

#### Scenario: Skip crossing a gate is refused

- **WHEN** a not-needed step would cross an unmet gate (for example leaving
  `idea` with no proposal or entering `done` without DoD inputs)
- **THEN** the gate refuses the transition, the refusal is recorded on the
  ticket, and the ticket does not advance

### Requirement: Role prompts enforce verification capability and honest evidence

The planner step ask and prompt SHALL direct the planner to write
`openspec/changes/<change-id>/verification-plan.json` naming exact runnable
unit and integration commands, planned repository-relative test paths,
capability evidence citing the canonical environment preflight, the execution
environment summary, and an explicit `browser_facing` declaration. When
`browser_facing` is true the plan SHALL name a runnable browser E2E suite (or a
recorded human-approved manual smoke plan); host and browser E2E SHALL be
described as distinct suites. The gatekeeper prompt SHALL require confirming or
correcting the plan against the recorded environment preflight before
implementation, running only targeted read-only revalidation when needed, and
ending with a failed verdict naming any blocker that cannot be resolved; the
gatekeeper SHALL NOT request host installation for a preflight-available tool
or for a non-executable capability/target name. The implementer prompt SHALL
require repeatable tests in the planned repository paths and repository
evidence paths rather than `/tmp` or other ephemeral locations. The verifier
prompt SHALL require the honest suite-status/evidence shape, reject docs-only
`passed: true` placeholders and host/fake-DOM tests labelled as browser E2E,
direct evidence logs under the change's repository `evidence/` directory,
require browser E2E or recorded human manual-smoke sign-off/waiver for
browser-facing tickets, and require a `failed` verdict when an applicable suite
cannot run. Prompts SHALL NOT direct agents to use ephemeral paths for
verification harnesses or evidence.

#### Scenario: Planner prompt plans verification

- **WHEN** the planner task prompt is built for a ticket linked to change `<change-id>`
- **THEN** it names `openspec/changes/<change-id>/verification-plan.json` and
  the environment preflight artifact, and requires runnable suite commands,
  planned repository test paths, browser-facing declaration, and evidence
  citing the preflight

#### Scenario: Gatekeeper confirms capability

- **WHEN** the gatekeeper task prompt is built for a proposed ticket
- **THEN** it requires validating or correcting the verification plan against
  the canonical preflight instead of broad re-probing, and forbids speculative
  host installs or non-executable host tool names

#### Scenario: Verifier prompt requires honest statuses and repo evidence

- **WHEN** the verifier task prompt is built for a verifying ticket
- **THEN** it describes the suite statuses, separate host/browser E2E evidence,
  repository-relative evidence and output references, residual-risk field,
  rejection of browser E2E inapplicability or host-harness relabelling for
  browser-facing tickets, and `failed` verdict for suites that cannot run

### Requirement: Retried role steps receive previous failure context

When a role step is retried after a recorded failure and the ticket carries a
non-empty latest failure summary, the task prompt for the retried role SHALL
include that failure summary as prior failure context. The verifier retains its
existing verification-specific retry wording; other roles receive a generic
previous-attempt failure section. A retry SHALL reuse the current compact
project-memory bundle and canonical environment preflight rather than
repeating selection turns or broad environment discovery; only targeted
revalidation may run when the plan changed or the recorded preflight does not
cover a new command.

#### Scenario: Gatekeeper retry sees prior blocker

- **WHEN** a gatekeeper step is retried after a failed review recorded in the ticket's failure history
- **THEN** the gatekeeper task prompt includes the latest failure summary, the
  canonical preflight summary, and the compact guardrails so it can correct
  the verification plan or blocker without repeating selection or broad
  environment discovery

#### Scenario: Other role retries reuse compact context

- **WHEN** an implementer or verifier retries after a failure
- **THEN** the prompt carries the previous failure summary and reuses valid
  project memory and preflight without a selection turn or model switch

### Requirement: Task prompts keep a stable static prefix and batch tool use

The task prompt SHALL place role-invariant static blocks (verdict protocol and
operating rules) before dynamic project-memory guardrails, ticket context,
environment preflight summary, and step asks so shared static text forms a
stable prompt prefix. Operating rules SHALL instruct agents to batch related
shell/build/test actions into fewer tool calls, bound long file or shell output,
avoid dumping large multi-file output, avoid re-reading guardrails already in
the prompt, consult the local lookup library only with bounded reads when a
specific extra piece is needed, and avoid leaving verification harnesses or
evidence only in `/tmp` or other ephemeral paths. Tool-free needfulness turns
and role tool-denial rules SHALL remain in force; no memory-selection turn
exists; verification coverage requirements SHALL NOT be reduced.

#### Scenario: Static prefix precedes dynamic context

- **WHEN** a task prompt is built
- **THEN** the verdict protocol and operating rules appear before the dynamic project-memory guardrails, environment preflight summary, and ticket context

#### Scenario: Tool batching rule present

- **WHEN** a task prompt includes operating rules
- **THEN** the rules direct batching related shell/build/test actions, bounding
  output, not re-reading guardrails already in the prompt, using bounded
  lookup-library reads only on demand, and keeping evidence in repository paths

#### Scenario: No memory-selection turn remains

- **WHEN** a role step proceeds to its task prompt
- **THEN** it received no document-selection or piece-selection prompt and no
  model switch for selection

### Requirement: Verification-plan prompts specify the exact JSON shape

The planner and gatekeeper step asks SHALL state the exact
`verification-plan.json` snake_case shape: an explicit boolean
`browser_facing`, `unit` and `integration` suite entries with `command`,
`runnable`, string `evidence`, and repository-relative `test_paths` array,
optional distinct `host_e2e` suite entry for host/fake-DOM harnesses, browser
`e2e` suite entry required when `browser_facing` is true, and plain-string
`environment` summary. The ask SHALL warn against camelCase aliases such as
`testPaths`/`capabilityEvidence` and against an object `environment`, and SHALL
direct capability evidence to cite the canonical environment preflight. The
ask SHALL state that for non-browser tickets `e2e` may be omitted or explicitly
marked `runnable: false` with evidence explaining it is not applicable, while
any listed `test_paths` remain repository-relative; for browser-facing tickets
`e2e` must be runnable or covered by a recorded human manual-verification
waiver.

#### Scenario: Planner ask names exact schema

- **WHEN** the planner step ask is built for a ticket linked to change `<change-id>`
- **THEN** it includes the exact verification-plan JSON shape with
  `browser_facing`, separate `host_e2e` and browser `e2e`, snake_case keys,
  string environment, and preflight-cited evidence

#### Scenario: Gatekeeper ask names exact schema

- **WHEN** the gatekeeper step ask is built for a proposed ticket
- **THEN** it includes the exact verification-plan JSON shape when confirming or correcting the plan

#### Scenario: Prompts explain optional browser E2E

- **WHEN** the planner or gatekeeper step ask is built
- **THEN** it states that browser-facing tickets require runnable browser E2E
  or a recorded human manual-verification waiver, while non-browser browser
  E2E is optional and host harnesses belong in `host_e2e` or integration

### Requirement: Host-tool-missing verdict requests host installation

The verdict protocol SHALL recognize `unicron-verdict: host-tool-missing: <tool>`.
Task prompts SHALL direct agents to run host commands through the host bridge
and to report this verdict with the exact missing executable basename instead
of falling back or marking a failure when a required host tool is missing. The
runner SHALL validate the named tool against the canonical environment
preflight and executable-name rules before invoking host installation; a
language name, target triple, version, or capability label SHALL be rejected
as invalid rather than escalated. After validation the runner SHALL collect
every executable identified unavailable by the canonical environment preflight
together with the reported executable, resolve each through the host tool
provisioner, and aggregate every tool that remains unresolved into one
summarized host-tool installation approval list.

#### Scenario: Agent reports missing host tool

- **WHEN** a role agent's final assistant message ends with `unicron-verdict: host-tool-missing: zip` for a preflight-confirmed missing executable
- **THEN** the runner does not advance the ticket or record a generic failed step; it resolves the host tool install request

#### Scenario: Non-executable host tool claim is rejected

- **WHEN** an agent reports a missing host tool that is a language name,
  target triple, version, or not recorded missing by preflight
- **THEN** the runner records a failed validation naming the executable-name
  and preflight rule and creates no host installation escalation

#### Scenario: Preflight-identified missing tools are aggregated

- **WHEN** the canonical preflight identifies several unavailable executable
  basenames and the role's verdict names one of them
- **THEN** the runner resolves each identified executable through the host tool
  provisioner and passes all host-unresolved approval or manual items to one
  `host_tool_installation` escalation

### Requirement: Host install retries same status or blocks for approval

On a `host-tool-missing` verdict the runner SHALL ask the host tool provisioner
to ensure the tool is installed. When the host installs it without human
intervention or it is already present, the runner SHALL persist a non-failing
host-tool outcome and republish the same status trigger so the role retries.
When approval, sudo credentials, or manual host installation are required, the
runner SHALL escalate the ticket to `blocked` with case
`host_tool_installation`, prior status preserved, a reason summarizing the
identified missing tools and requesting permission to install them on the host,
and the summarized install list (`host_tools`) on the block. A provisioner
error or absent host tool backend SHALL follow failed-step handling.

#### Scenario: Automatic host install retries the role

- **WHEN** the host permits non-interactive installation and the missing tool is installed
- **THEN** the ticket stays at the same status, the failure counter is unchanged, and the role trigger is republished

#### Scenario: Approval-gated install blocks the ticket

- **WHEN** the host requires sudo credentials or human approval
- **THEN** the ticket moves to blocked with case `host_tool_installation` and the summarized pending install list displayed in blocked state

### Requirement: Board UI handles host tool installation blocks

Blocked tickets with case `host_tool_installation` SHALL render the summarized
list of missing host tools in the board drill-down, showing each tool's
install plan or manual guidance, an approve action when at least one planned
install exists, and an optional sudo password input when any planned install
requires credentials. Approving SHALL install every planned tool and resume
the ticket only when no manual-installation items remain; failure or remaining
manual items SHALL keep the ticket blocked and report the error or guidance.

#### Scenario: Blocked host tool card offers approval

- **WHEN** a ticket is blocked on `host_tool_installation` with planned installs
- **THEN** its drill-down shows every missing tool, the packages/install commands or manual guidance, an Approve installation button, and a sudo password field when credentials may be needed

## ADDED Requirements

### Requirement: Role steps record structured deterministic project-memory audit

Every role step SHALL record a structured bestpractices audit record on the
ticket, stored in the ticket's existing audit event trail without requiring a
SQL schema migration. The record SHALL include the role, step outcome, the
needfulness decision and reason, task model and effort, the bestpractices
library fingerprint and bundle manifest identity, the shared base and role
memory paths with their reused/rebuilt flags, the bundle's kept pieces (id,
document id, character length) in resolved order, omitted pieces with the
`duplicate_subsumed` reason, total kept characters, the step's skip reason for
memory application (for example no library configured, empty bundle, or memory
reused), accepted compact attestations (applied or waived with evidence or
reason), and any unknown, duplicate, malformed, or over-limit attestation
warnings. New records SHALL NOT run selection turns and SHALL NOT include a
selection model, budget field, or over-budget omission reason; legacy audit
records with those fields SHALL still decode safely. The verifier's QA adherence
result remains recorded when present. The record SHALL be exposed through the
ticket detail API and dashboard drill-down so a reviewer can see what guidance
each role actually received, which memory files were built or reused, and what
attestations were accepted or rejected.

#### Scenario: Deterministic bundle build is recorded

- **WHEN** a role step builds or reuses base and role memory from the sidecar
  bundle manifest and completes
- **THEN** its audit record names the library fingerprint, bundle manifest,
  base and role memory paths, reused/rebuilt flags, kept piece ids and lengths,
  total kept characters, and no selection model or selection turns

#### Scenario: Memory reuse is recorded

- **WHEN** a role step reuses a valid shared base and role overlay
- **THEN** its audit record records both paths, the memory version, the reuse
  flags, the bundle pieces, and that no rebuild ran

#### Scenario: Bundle validation failure is recorded

- **WHEN** manifest validation or bundle resolution fails and the step fails
- **THEN** the audit record names the `bestpractices_bundle` failure stage, the
  reason, the library fingerprint, and any pieces resolved before failure

#### Scenario: Compact attestations and rejected ids are recorded

- **WHEN** a role's final message includes compact attestation lines
- **THEN** the audit records accepted applied/waived entries and separately
  records unknown, duplicate, malformed, or over-limit attestation warnings

#### Scenario: No library keeps recording a skip reason

- **WHEN** no bestpractices library is configured or it is empty
- **THEN** the audit record still records the task model and a no-library skip
  reason with no guardrail pieces

#### Scenario: Legacy audit records decode unchanged

- **WHEN** a ticket carries audit records persisted before this change
- **THEN** they decode and render without new bundle fields, legacy selection
  fields decode safely, and any legacy `over_budget` omission decodes as an
  unknown omission rather than failing drill-down

### Requirement: Role steps apply deterministic project-memory guardrails from sidecar bundles

After a status agent answers `needed` in its needfulness turn, the runner
SHALL resolve the current bestpractices library and the sidecar bundle manifest
before delivering the task prompt. With no configured or non-empty library it
SHALL skip memory application and record a skip reason. With a library it
SHALL ensure the schema 2 shared base and role overlay memory per
`project-memory`: reuse valid matching files, or build them deterministically
from the manifest without LLM document or piece selection turns, without
document/piece selection markers, and without any selection model switch.
The task prompt SHALL carry the base plus role overlay bodies under an explicit
project-memory guardrail section before the ticket context and step ask, with
the role overlay's kept piece ids, plus the local lookup library path for
optional bounded on-demand reading. Manifest validation, memory read/build/
write, model, or root failures SHALL fail the step with a named failure stage
(`bestpractices_bundle`, `project_memory_write`, `project_memory_root`,
`bestpractices_refresh`) and deliver no task prompt. The runner SHALL NOT inject
the sidecar repository's root `AGENTS.md` or any fixed baseline sidecar text;
guardrail content comes only from the sidecar bundle manifest pieces and the
optional lookup library.

#### Scenario: Needed step reuses valid base and role memory

- **WHEN** a needed role step finds valid schema 2 base and role memory files
  matching the current bestpractices fingerprint and base digest
- **THEN** the task prompt carries the base plus role body guardrails and kept
  piece ids, no selection turn or model switch runs, and the audit marks memory
  reused

#### Scenario: Needed step builds stale or missing memory deterministically

- **WHEN** a needed role step finds no memory or stale, corrupt, mismatched, or
  legacy schema 1 memory
- **THEN** the runner resolves the manifest's universal and role bundles,
  writes the required memory file(s) atomically, and uses them for the task
  prompt guardrails without any selection turn

#### Scenario: Invalid or oversized bundle delivers no task prompt

- **WHEN** the bundle manifest is missing, malformed, names an unknown piece,
  or exceeds a piece or character cap
- **THEN** the step fails with `bestpractices_bundle`, no task prompt is
  delivered, and existing valid memory remains intact

#### Scenario: No library keeps the needfulness-first task path

- **WHEN** no bestpractices library is configured or it is empty
- **THEN** the needfulness turn still runs, memory is skipped with a recorded
  reason, and a needed step proceeds to the task prompt without guardrails

#### Scenario: Memory write failure delivers no task prompt

- **WHEN** rebuilding memory fails to write the project memory file
- **THEN** the step fails naming `project_memory_write`, no task prompt or
  verdict parsing runs, and the previously valid memory remains intact

#### Scenario: Sidecar root guidance is never injected

- **WHEN** the bestpractices sidecar repository has a root `AGENTS.md` or a
  role-foundations document
- **THEN** the root `AGENTS.md` is not read into any agent prompt or memory
  file, no fixed sidecar baseline is prepended, and only manifest-selected
  pieces and the optional lookup library provide bestpractices content

### Requirement: Role prompts require compact bestpractices compliance attestation

When a task prompt includes applied bestpractices guardrails from project
memory, the prompt SHALL request a compact best-practices compliance report in
the final assistant message as machine-readable plain lines: at most eight
`unicron-practice:` lines, each naming a kept piece id with either
`applied — <concrete evidence from this work>` or `waived — <reason>`. The
prompt SHALL NOT require one line per kept piece and SHALL ask for the most
decisive applied guardrails plus any waivers. The runner SHALL parse these
lines, accept only ids present in the step's kept set, record accepted
attestations in the audit, and record unknown ids, duplicate ids, malformed
lines, and lines beyond the cap as audit warnings surfaced in the ticket
drill-down rather than silently ignoring them. Missing or empty compact reports
SHALL be flagged as an absent compliance report without per-piece missing flags
and SHALL NOT by itself fail a step whose verdict is otherwise valid. Unknown
or malformed attestation lines SHALL NOT be stored as accepted attestations.
No kept pieces requires no attestation lines and shows no attestation warning.
The verifier QA adherence line remains separate and mandatory for verifier
steps.

#### Scenario: Prompt requests bounded compliance lines

- **WHEN** a role task prompt includes kept guardrail pieces
- **THEN** it asks for at most eight applied or waived `unicron-practice:`
  lines covering the most decisive guardrails and does not ask for one line
  per kept piece

#### Scenario: Applied and waived attestations are recorded

- **WHEN** the final assistant message includes compact applied and waived
  lines naming kept piece ids with evidence or reasons
- **THEN** the audit records each accepted attestation with its status and
  evidence or reason

#### Scenario: Unknown or malformed attestation ids are surfaced

- **WHEN** the final assistant message attests an id that was not kept for the
  step, duplicates a line, is malformed, or exceeds the cap
- **THEN** the runner does not accept it, records the warning in the audit and
  ticket drill-down, and leaves the verdict outcome unchanged

#### Scenario: Missing compact report is flagged without per-piece ceremony

- **WHEN** a step with kept pieces has no compact compliance report or an empty
  one
- **THEN** the audit flags the report as missing without marking every kept
  piece individually missing and without changing a valid verdict

#### Scenario: No kept pieces needs no attestation

- **WHEN** a step applies no bestpractices pieces
- **THEN** no attestation lines are requested and the audit record displays no
  attestation warnings

### Requirement: Role prompts assign non-overlapping ownership

The planner's atomically broken-down `tasks.md` SHALL assign every
implementation task to exactly one owning role using an explicit owner
annotation, and SHALL NOT assign the same file or surface to multiple roles.
Role step asks and seeded role definitions SHALL state non-overlapping
ownership boundaries: the implementer owns core/backend/domain logic,
integration glue, and repeatable unit/integration/host tests, and SHALL NOT
take over browser UI tasks or user/operator documentation when those belong to
another role (minimal boundary stubs needed by core tests are allowed and
recorded as stubs); the frontend engineer owns browser-delivered UI,
accessibility, component tests, browser E2E tests, and UI evidence, and SHALL
NOT rewrite backend/core code or documentation owned by the technical writer;
the technical writer owns README, API docs, runbooks, `manual-smoke.md`, and
project configuration context as documentation-only changes and SHALL NOT
rewrite application code or tests. A role whose deliverables were already
completed and do not need changes SHALL use the needfulness skip path instead
of rewriting another role's work.

#### Scenario: Planner tags tasks with one owner

- **WHEN** the planner writes or updates `tasks.md`
- **THEN** each implementation task names exactly one owning role and no file
  or surface is assigned to two roles

#### Scenario: Implementer leaves browser UI to the frontend engineer

- **WHEN** a ticket includes browser-delivered UI tasks owned by the frontend
  engineer
- **THEN** the implementer implements core/backend/integration work and
  recorded stubs only and does not create or rewrite the browser UI files

#### Scenario: Frontend engineer stays within the UI surface

- **WHEN** the frontend engineer works a ticket with browser UI changes
- **THEN** it updates UI source, accessibility, UI tests, and UI evidence and
  does not rewrite core/backend code or README/runbook documentation

#### Scenario: Technical writer owns documentation without code rewrites

- **WHEN** the technical writer works a ticket
- **THEN** it writes README, API/runbook, and manual-smoke documentation and
  project config context only, without rewriting application code or tests

#### Scenario: Duplicate role rewrites are avoided

- **WHEN** another role has already completed the surface owned by a later
  role
- **THEN** the later role skips via needfulness or advances without rewriting
  the completed surface
