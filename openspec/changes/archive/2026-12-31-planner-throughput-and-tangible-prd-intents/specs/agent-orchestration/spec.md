# agent-orchestration delta

## MODIFIED Requirements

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
steps. The server SHALL run a bounded number of planner workers over the
planner durable queue consumer (default 3, configurable via
`UNICRON_PLANNER_WORKERS`, hard maximum 4) sharing the same project step
locks; every other role runs one worker.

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

#### Scenario: Bounded planner workers share the artifact lane

- **WHEN** the server starts with `UNICRON_PLANNER_WORKERS` set within 1..=4
- **THEN** it starts that many planner runners over the planner durable
  consumer sharing one project step lock set, so planner sessions overlap
  under shared read locks while mutating roles still wait for an exclusive
  lock

#### Scenario: Planner worker bound refused

- **WHEN** `UNICRON_PLANNER_WORKERS` is unparsable, zero, or greater than 4
- **THEN** startup refuses with an error naming `UNICRON_PLANNER_WORKERS`

### Requirement: The reconcile does not duplicate an in-flight step

While a role's step for a ticket is in flight, the reconcile loop SHALL NOT
re-derive a work trigger for that ticket and role. A step is in flight when
the role has a session for the ticket opened after the ticket's last save.
Elapsed time alone SHALL NOT make such a session retryable, including after
a runner restart, because its run or outcome persistence may still be active.
An orphaned session without a saved outcome requires operator intervention
after verifying that the run has stopped. Reconcile SHALL also treat a
recently published queued trigger for an unchanged ticket/status as pending
for a bounded queued-trigger TTL, and SHALL skip re-deriving triggers for a
role whose consumer already has a pending backlog at or above a bounded limit.

#### Scenario: A multi-minute step does not accumulate duplicate triggers
- **WHEN** a role's step runs for many reconcile intervals (the completion wait makes minutes normal)
- **THEN** the reconcile publishes no further trigger for that ticket and role until the step's save lands

#### Scenario: An old unsaved session remains unconfirmed
- **WHEN** a role's session opened after the ticket's last save, regardless of its age
- **THEN** the reconcile does not re-derive the work trigger

#### Scenario: Queued trigger is not immediately republished
- **WHEN** reconcile published a trigger for an unchanged ticket and the
  trigger is queued or not yet started
- **THEN** reconcile preserves the pending-queued mark through its TTL and
  suppresses immediate republishing, resetting when the ticket is saved or its
  status changes

#### Scenario: Large role consumer backlog suppresses reconcile publishing
- **WHEN** the role's durable consumer pending count is at or above the
  reconcile pending-backlog limit
- **THEN** reconcile skips re-deriving triggers for tickets in that role

### Requirement: Reconcile trigger re-derivation uses bounded exponential backoff

The reconcile loop SHALL track per-ticket and per-status re-derivation timing
and SHALL republish a ticket's status trigger only when that ticket is due.
After publishing a reconcile trigger, the next attempt SHALL back off
exponentially from a 15-second base to a 6-hour cap, with deterministic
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
