# Proposal

## Why

A live diagnosis of the factory after the shared-lock and reconcile-backoff
changes found the remaining throughput bottleneck is the planner lane: a single
planner runner task consumes triggers sequentially while planner steps take
10-14 minutes, and model turn gaps reach ~594 seconds because the planner model
runs at its default reasoning effort. The NATS planner consumer also held
17,950 pending triggers because reconcile kept republishing triggers for idea
tickets whose trigger was queued but not yet started (no session exists until
the runner acquires work). Meanwhile the PRD pipeline promoted 1,597 idea
tickets, many from document material that does not produce a tangible outcome
(metadata, prose descriptions, and aspirational statements). That backlog
starves every downstream role.

The factory must process planner work concurrently (within safe bounds),
stop reconcile from duplicating queued work, run planner turns with lower
reasoning effort, and create idea tickets only for intents that yield tangible
artifacts.

## What Changes

- Add bounded planner worker concurrency (default 3 workers, hard maximum 4,
  configurable via `UNICRON_PLANNER_WORKERS`) over the planner durable NATS
  consumer. All role runners share one `ProjectStepLocks` instance, so planner
  workers overlap under the shared artifact lock while mutating roles keep the
  exclusive project lock and `.unicron` memory writes stay serialized.
- Fix reconcile duplicate publishing for queued/unstarted triggers:
  - raise the exponential backoff cap from 10 minutes to 6 hours;
  - keep a pending-queued marker after a reconcile publish so an unchanged
    ticket is not republished immediately while its trigger sits in the queue;
  - bound reconcile republishing by the role consumer's pending backlog,
    fetched through the trigger sink's queue metrics, skipping tickets while
    the role's consumer already has a large pending backlog.
- Explicitly lower planner reasoning effort through Unicron/OpenCode model
  configuration:
  - add `UNICRON_PLANNER_MODEL` as an environment override for the `planner`
    role model (role-scoped, leaving the instance default unchanged);
  - configure the shipped Compose/baked configuration and deployment env so
    the planner runs with the `#low` model variant while other roles keep
    their configured model;
  - planner session/audit records report the effective `low` effort.
- Enforce a tangible-outcome PRD intent rule: extract and retain only
  document intents that would result in a tangible outcome (application code,
  test code, documentation, application assets, configuration/schema/API/UI
  artifacts, etc.), dropping metadata, narrative/descriptive prose, and purely
  experiential/aspirational statements. Retained intents are still atomically
  covered and Lean-proven; if no uploaded document yields a tangible intent,
  discovery refuses with a named reason before creating any ticket.

## Capabilities

### New Capabilities

_None._

### Modified Capabilities

- `agent-orchestration`: bounded planner worker concurrency over the shared
  project step lock; reconcile queued-trigger/backlog suppression and raised
  backoff cap.
- `factory-configuration`: `UNICRON_PLANNER_MODEL` role-model environment
  override, `UNICRON_PLANNER_WORKERS` bounded concurrency knob, and shipped
  low-effort planner configuration.
- `prd-discovery`: tangible-outcome intent rule filtering document intents
  before drafting, proof, and promotion while preserving Lean coverage proof
  over retained intents.

## Impact

- `crates/core`: tangible-outcome classifier/filter in `prd_discovery.rs`,
  tests, named refusal mapping.
- `crates/config`: `UNICRON_PLANNER_MODEL` and `UNICRON_PLANNER_WORKERS`
  parsing/tests, configuration docs.
- `crates/server`: bounded planner worker spawning over the shared lock,
  reconcile pending-queued marker/backlog guard, `TriggerSink` queue metrics
  use in reconcile, tests.
- `Dockerfile`, `docker-compose.yml`, `README.md`, local deployment config:
  low-effort planner model and worker knob documentation.
- No project application source (Pong/pacman) is touched; no database
  migration is required.
