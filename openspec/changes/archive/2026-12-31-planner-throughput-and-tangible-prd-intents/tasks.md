# Tasks

## 1. Bounded planner concurrency

- [x] 1.1 Add `UNICRON_PLANNER_WORKERS` config parsing (default 3, bounded
  1..=4; invalid/zero/over-limit refuses startup naming the variable).
- [x] 1.2 Spawn bounded planner workers in server startup over the planner
  durable consumer using cloned queue/options sharing one `ProjectStepLocks`;
  keep one worker for every other role.
- [x] 1.3 Add config/startup tests for worker bounds and shared lock options.

## 2. Reconcile duplicate suppression and backoff

- [x] 2.1 Raise the reconcile exponential backoff cap from 10 minutes to 6
  hours and update throttle tests.
- [x] 2.2 Add a pending-queued marker on first reconcile publish with a TTL
  so unchanged queued tickets are not immediately republished; reset on save
  or status change.
- [x] 2.3 Add role pending-backlog guard to `reconcile_once` using the trigger
  sink queue metrics and a bounded per-role pending limit; cap publishes per
  pass and skip when backlog is large.
- [x] 2.4 Add tests for queued marker suppression/TTL, backlog skip, and
  per-pass publish cap.

## 3. Planner low reasoning effort configuration

- [x] 3.1 Add `UNICRON_PLANNER_MODEL` environment override for
  `roles.planner.model` with empty-means-unset and validation, plus tests.
- [x] 3.2 Configure baked `Dockerfile` `unicron.toml` with a low-variant
  planner model, pass `UNICRON_PLANNER_MODEL` through `docker-compose.yml`,
  and update local deployment config for the running stack.
- [x] 3.3 Verify planner session model/effort reaches the runner as `#low`
  (config/model resolution test).

## 4. PRD tangible-outcome intent rule

- [x] 4.1 Implement deterministic `is_tangible_outcome` classifier and
  tangible intent filtering helper in `prd_discovery.rs`.
- [x] 4.2 Apply tangible filtering in `prepare_discovery` (with named
  refusal when no tangible intents exist), `draft_atomic_ideas`, and
  `validate_sources_and_intents` so Lean proof covers retained intents.
- [x] 4.3 Add focused core tests for accepted tangible intents (code, tests,
  docs, assets, UI/API/config) and rejected non-tangible statements
  (metadata, narrative, aspirational/experiential), plus prepare/verify
  integration and named refusal tests.
- [x] 4.4 Update existing PRD tests that used generic non-tangible placeholder
  statements so they exercise tangible requirements.

## 5. Documentation, specs, validation, lifecycle

- [x] 5.1 Update README and `openspec/config.yaml` context with planner
  workers, reconcile/backlog behavior, planner low-effort configuration, and
  PRD tangible-outcome rule.
- [x] 5.2 Sync spec deltas into `openspec/specs/`, archive the change, and run
  strict OpenSpec validation.
- [x] 5.3 Run formatting, workspace checks/clippy, targeted tests, and fix
  failures.
- [x] 5.4 Commit change work, push branch, and open a PR; report results.
