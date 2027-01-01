# agent-orchestration delta

## MODIFIED Requirements

### Requirement: Role task prompts carry full ticket context without duplicates

Every role step session SHALL receive the current ticket context (ticket intro,
deduplicated guided intake including any PRD source excerpt, linked OpenSpec
proposal, supplemental docs, and current-state documentation) and the role step
ask once in the tool-free needfulness prompt. Whenever ticket context is
rendered, each distinct artifact SHALL appear once: current-state documentation
that is also listed among supplemental documents, or duplicate supplemental
documents, SHALL be included only once. The follow-up task prompt SHALL NOT
repeat that ticket context or step ask; it SHALL keep the stable static prefix
(verdict protocol and operating rules), guardrails, preflight summary,
failure/retry context, role-specific instructions, and a compact reference to
the earlier ticket context and step. Verifier retry failure context and
role-specific instructions remain after the shared prefix and before the
closing task instruction.

#### Scenario: Task prompt always includes full ticket context

- **WHEN** a role step's prompts are built after memory reuse or rebuild selection
- **THEN** the session's needfulness prompt includes the ticket intro, guided
  intake, proposal, supplemental documentation, and current-state documentation
  once each

#### Scenario: Ticket context is delivered once in the session

- **WHEN** a role step opens a session with its needfulness turn and then the task turn
- **THEN** the needfulness prompt carries the ticket intro, guided intake,
  proposal, supplemental documentation, and current-state documentation once
  each, and the task prompt does not repeat those sections or the step ask

#### Scenario: Current-state documentation is not duplicated

- **WHEN** the linked change's current-state documentation is also present in
  the ticket's supplemental documentation
- **THEN** the rendered ticket context includes that documentation content
  only once

### Requirement: Project role steps serialize per project

Role runners SHALL coordinate project work with a shared/exclusive project step
lock. Artifact-only roles (planner, UX researcher, product designer, and
gatekeeper) SHALL run under a shared project read lock because they write only
their ticket's linked change artifacts; roles that mutate project code, tests,
shared documentation, or verification/lifecycle state SHALL run under an
exclusive project write lock held through the step, its post-step apply,
lifecycle, and commit work. A role runner whose trigger needs a busy lock SHALL
wait in the fair lock queue without acknowledging-and-dropping the trigger,
rechecking the ticket status after acquiring the lock. Project memory/lookup
materialization writes are serialized per project across concurrent artifact
steps.

#### Scenario: Concurrent ticket waits instead of mutating a project mid-step

- **WHEN** one ticket's mutating role step or lifecycle executes for a project
  and another role runner receives a trigger for a ticket in that same project
- **THEN** the second trigger waits for its lock turn, does not mutate project
  files concurrently, and does not fail the in-flight step

#### Scenario: Waiting trigger is re-derived after the project is free

- **WHEN** the in-flight project step finishes and releases the project lock
- **THEN** the waiting trigger proceeds normally (the queued trigger opens its
  session, and reconcile re-derivation remains the fallback for dropped work)

#### Scenario: Concurrent artifact steps overlap safely

- **WHEN** two artifact-only role steps run for different tickets in the same
  project
- **THEN** both may run concurrently under shared project locks, while a
  mutating role step waits for the writers to drain before acquiring the
  exclusive lock

#### Scenario: Waiting mutating trigger is not dropped

- **WHEN** a mutating role runner receives a trigger while artifact readers or
  another mutating step hold the project lock
- **THEN** the runner waits for its exclusive lock turn and opens its session
  once acquired instead of dropping the trigger and relying on reconcile to
  recreate it

#### Scenario: Stale trigger after a wait is skipped

- **WHEN** a waiting trigger's ticket moved to another status while the runner
  waited for the project lock
- **THEN** the runner rechecks the ticket, skips the stale trigger, and records
  no step events

## ADDED Requirements

### Requirement: Reconcile trigger re-derivation uses bounded exponential backoff

The reconcile loop SHALL track per-ticket and per-status re-derivation timing
and SHALL republish a ticket's status trigger only when that ticket is due.
After publishing a reconcile trigger, the next attempt SHALL back off
exponentially from a 15-second base to a 10-minute cap, with deterministic
jitter derived from ticket identity so a large backlog spreads across time. A
change to the ticket's status or `updated_at` SHALL reset its schedule so a
newly saved ticket or new status is eligible immediately. While a step is in
flight, reconcile SHALL continue to skip re-derivation. The default reconcile
cadence SHALL be 5 seconds unless overridden by `UNICRON_RECONCILE_MS`.

#### Scenario: Repeated reconcile ticks do not republish an unchanged ticket

- **WHEN** reconcile runs repeatedly with an unchanged non-terminal ticket and
  no in-flight session after a trigger was already published
- **THEN** only the due publish happens; subsequent ticks skip until the
  backoff deadline, and a ticket save or status change makes it eligible again

#### Scenario: A large backlog does not flood the broker

- **WHEN** hundreds of queued tickets await work across many reconcile ticks
- **THEN** each ticket's republish interval grows exponentially to the cap, so
  the queue is not repopulated every tick

### Requirement: Planner prompts reuse shared project preflight and PRD excerpt

Planner prompts SHALL include a bounded project-level environment preflight
summary when one has been cached from an earlier planner preflight, and SHALL
instruct the planner to copy or adapt that summary into the ticket's change
preflight using only targeted probes when inputs changed. After a planner
completion attaches a change preflight, the runner SHALL cache it at
`.unicron/environment-preflight.json` for subsequent planner prompts. Planner
prompts for PRD-created tickets SHALL include the bounded source excerpt stored
in intake. Planner operating rules SHALL direct agents to avoid scanning
sibling changes for style and avoid dumping the full PRD manifest or source.

#### Scenario: Second planner reuses the shared preflight

- **WHEN** a planner completed a change preflight for a project and a later
  planner step starts for another idea ticket in that project
- **THEN** the later planner prompt contains the shared preflight summary and
  direct targeted revalidation guidance instead of broad probing

#### Scenario: PRD essence is available without manifest reads

- **WHEN** a ticket promoted from a verified PRD discovery reaches the planner
- **THEN** its prompt contains the exact intent statement and bounded source
  excerpt from intake, and the step ask does not rely on reading the whole
  discovery manifest or source document
