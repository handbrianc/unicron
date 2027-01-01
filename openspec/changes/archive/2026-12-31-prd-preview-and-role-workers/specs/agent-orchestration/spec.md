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
steps. The server SHALL run a bounded, configurable number of workers per role over
each role's durable queue consumer: defaults are planner 3 and every other role
1, overridable with `UNICRON_ROLE_WORKERS` (`role=count` entries; planner hard
maximum 4, other roles hard maximum 8). The legacy `UNICRON_PLANNER_WORKERS`
remains accepted and takes precedence for the planner role. Every worker of a
role shares the same project step locks and per-project memory mutex.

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

#### Scenario: Bounded per-role workers share the artifact lane

- **WHEN** the server starts with `UNICRON_ROLE_WORKERS` naming counts within
  bounds (planner 1..=4, other roles 1..=8), or with the legacy
  `UNICRON_PLANNER_WORKERS` set within 1..=4
- **THEN** it starts the resolved number of runners per role over that role's
  durable consumer sharing one project step lock set, so artifact sessions
  overlap under shared read locks up to the configured pool while mutating
  roles still wait for an exclusive lock

#### Scenario: Role worker bound refused

- **WHEN** `UNICRON_ROLE_WORKERS` is malformed, unknown, duplicated, or names a
  count outside the role's bound, or the legacy `UNICRON_PLANNER_WORKERS` is
  unparsable, zero, or greater than 4
- **THEN** startup refuses with an error naming the violating variable and the
  offending role or value
