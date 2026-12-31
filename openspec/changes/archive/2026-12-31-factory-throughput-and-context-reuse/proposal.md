# Proposal

## Why

A read-only investigation of a 1,600-ticket PRD run found avoidable factory
slowness and repetition: a project-wide exclusive step lock serialized every
role, busy-lock triggers were acknowledged and dropped, the 2-second reconcile
loop republished triggers continuously (3M+ JetStream messages / ~692 MB in an
hour), and every ticket step repeated the same large context discovery and
prompt overhead. The factory must stay responsive and observable under a large
PRD ticket backlog without changing the underlying project's source.

## What Changes

- Replace the shared project-wide step mutex with a reader/writer-style
  project step lock: planning/design/review roles that only write artifacts in
  their own linked change directory run under a shared read lock, while roles
  that mutate project code/tests/docs/lifecycle take an exclusive write lock.
  Triggers wait in a fair in-process lock queue instead of being dropped.
- Add exponential per-ticket/status backoff plus deterministic jitter to
  reconcile trigger re-derivation, skip tickets that are not due, change the
  default reconcile cadence from 2 s to 5 s, and bound the NATS stream
  retention (bytes/messages/age) so backlog traffic cannot grow without limit.
- Deliver ticket context once per role session: the tool-free needfulness turn
  carries the full deduplicated ticket context; the follow-up task prompt omits
  the duplicated ticket details and step ask and references the earlier turn.
- Carry a bounded exact PRD statement/source excerpt into PRD-created ticket
  intake during promotion so planners do not re-read the 1.8 MB manifest or
  360 KB source per ticket.
- Materialize a shared project-level environment preflight cache from the first
  planner preflight and inject it into subsequent planner prompts; planners
  copy/adapt it into their change preflight with only targeted probes, and
  no longer scan sibling change proposals/designs/tasks for style.
- Add runtime observability: per-step duration, queue wait, and turn-latency
  summaries in step audits and structured logs; a `GET /api/metrics` endpoint
  reports ticket status counts, oldest non-terminal ticket ages, and NATS
  stream/consumer queue metrics.

## Capabilities

### New Capabilities

- `factory-observability`: runtime metrics endpoint and per-step timing audit
  observability.

### Modified Capabilities

- `agent-orchestration`: queued fair project step locking with shared
  artifact-only concurrency and exclusive mutating steps; reconcile backoff;
  session-context de-duplication; shared preflight/PRD excerpt consumption.
- `prd-discovery`: promoted tickets carry a bounded source excerpt alongside
  the exact intent statement.
- `factory-configuration`: runtime tuning documents the 5-second reconcile
  default (`UNICRON_RECONCILE_MS` remains overridable).

## Impact

- `crates/core`: audit timing fields, PRD source-excerpt helper, optional
  intake excerpt field.
- `crates/orchestrator`: project step lock modes, queued trigger waiting,
  prompt context de-duplication, shared project preflight cache, turn-latency
  measurement, NATS stream retention limits.
- `crates/server`: reconcile backoff throttle, `/api/metrics` endpoint,
  queue metrics port, PRD promotion excerpt wiring, tests.
- `docker-compose.yml`: reconcile cadence setting raised to 5 s.
- No project application code (Pong/pacman) is touched; no database migration
  is required (audit fields and intake excerpt are serde-defaulted JSON).
