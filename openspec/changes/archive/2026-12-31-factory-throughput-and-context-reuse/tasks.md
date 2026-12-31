# Tasks

## 1. Project step lock modes and queued triggers

- [x] 1.1 Replace the project-wide step mutex in `ProjectStepLocks` with a
  shared/exclusive project lock (`tokio::sync::RwLock`) and a per-project
  memory-write mutex.
- [x] 1.2 Classify artifact-only roles (planner, ux_researcher,
  product_designer, gatekeeper) under the shared lock and all mutating roles
  plus lifecycle/commit work under the exclusive lock.
- [x] 1.3 Make `process_trigger` await the appropriate project lock guard
  instead of returning on a busy lock; do not call ack-and-drop; recheck stale
  tickets after acquisition.
- [x] 1.4 Serialize `.unicron` memory/lookup materialization writes across
  concurrent artifact steps.
- [x] 1.5 Update/add orchestrator tests: shared artifact lanes can overlap,
  exclusive mutating step waits for readers, waiting trigger opens its session
  once the lock frees, stale trigger after wait skips.

## 2. Reconcile backoff and NATS stream retention

- [x] 2.1 Add a `ReconcileThrottle` per-ticket/status exponential backoff with
  deterministic jitter and reset on status/updated_at change.
- [x] 2.2 Wire the throttle into `reconcile_once`/`AppServices` so only due
  tickets republish status triggers; keep zero-interval test behavior.
- [x] 2.3 Lower default reconcile cadence to 5 s and update Compose
  `UNICRON_RECONCILE_MS` to 5000.
- [x] 2.4 Bound NATS stream retention (max bytes/messages/age) on create and
  update existing unbounded stream configuration.
- [x] 2.5 Add unit/integration tests for throttle timing/reset/jitter,
  repeated reconcile publishing once, and stream retention config creation.

## 3. Context de-duplication, PRD excerpts, shared preflight

- [x] 3.1 Add optional serde-defaulted `source_excerpt` to `Intake`.
- [x] 3.2 Add a deterministic bounded PRD idea source-excerpt helper and
  populate intake during verified PRD promotion (exact statement + excerpt).
- [x] 3.3 Emit full deduplicated ticket context, PRD excerpt, and step ask in
  the needfulness prompt once; build the task follow-up prompt without
  duplicating ticket context or step ask.
- [x] 3.4 Add shared project-level environment-preflight cache read/write and
  inject its summary into planner prompts; write the cache after a planner
  completion.
- [x] 3.5 Update planner asks/operating rules for shared preflight reuse, no
  sibling change scans, and no full manifest/source reads.
- [x] 3.6 Add core/orchestrator/prd tests for intake excerpt persistence,
  prompt de-duplication, preflight cache reuse, and no sibling-scan guidance.

## 4. Timing and queue observability

- [x] 4.1 Extend `BestPracticesAudit` with defaulted `step_duration_ms`,
  `queue_wait_ms`, and turn-latency summary fields; compute step/queue/turn
  timings in the runner and log them.
- [x] 4.2 Map timing fields through the audit DTO and cover legacy decoding.
- [x] 4.3 Add `TriggerSink::queue_metrics` defaulted port and NATS JetStream
  implementation reporting stream and per-role consumer metrics.
- [x] 4.4 Add `GET /api/metrics` with active project, ticket counts, oldest
  non-terminal age by status, and optional queue metrics; add API test.

## 5. Docs, specs, validation, lifecycle

- [x] 5.1 Update README/openspec config context for step lock modes, reconcile
  backoff/default, context de-duplication, PRD excerpt, preflight cache, and
  metrics endpoint.
- [x] 5.2 Sync spec deltas into `openspec/specs/` and archive the change.
- [x] 5.3 Run targeted formatting/checks/tests and strict OpenSpec validation;
  fix failures.
- [x] 5.4 Commit change work, push, and open a PR (stacked on the current
  proposal branch) and report session-reuse rationale.
