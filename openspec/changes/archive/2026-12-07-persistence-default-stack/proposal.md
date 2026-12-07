# Proposal

## Why

`unicron serve` defaults to an in-memory stack: every ticket, session link,
and escalation evaporates on restart, and the Postgres-backed stack — the
designed deployment (Compose app + Postgres + broker on a laptop) — sits
behind an opt-in env var a fresh operator will not know about. The wiring
seam for the persisted stack already exists (`real::start`); making it the
default removes the silent state-loss footgun before real factory usage
accumulates.

## What Changes

- **BREAKING**: `unicron serve` runs the persisted stack (Postgres ports +
  NATS orchestration) unconditionally. When the endpoints are missing or
  unreachable it refuses to start with an actionable error naming the
  missing endpoint and its configuration surface — no silent in-memory
  fallback.
- **BREAKING**: the `UNICRON_STACK` environment variable is removed. The
  in-memory services remain test-only (they are how the ~200 workspace
  tests run without infrastructure).
- Startup ordering: endpoint validation (configured? present?) happens
  before OpenCode provisioning, so `serve` never spawns an OpenCode server
  for a start that is about to fail; the existing cleanup stops the spawned
  child on any later startup failure.
- Compose drops the now-redundant `UNICRON_STACK: real` environment from
  both the `app` and `e2e-app` services; README and the project context
  drop the stack-selection knob.

## Capabilities

### New Capabilities

- (none)

### Modified Capabilities

- `factory-configuration`: adds the requirement that `unicron serve`
  persists board state in Postgres — endpoints are required and validated
  at startup with a fail-fast, actionable error, migrations run on boot,
  and board state survives a restart.

## Impact

- `crates/server/src/serve.rs` — unconditional real-stack wiring, endpoint
  validation before OpenCode provisioning.
- `crates/server/src/real.rs` — error messages reworded for the
  now-default stack (`UNICRON_STACK=real requires …` → `serve requires …`),
  `ENV_STACK` const removed, module docs updated.
- `crates/server/src/state.rs` — the wiring-seam comment resolves;
  `AppServices::in_memory` becomes test-only documentation-wise.
- `docker-compose.yml`, `README.md`, `openspec/config.yaml` — knob and
  wording updates.
- No new dependencies; the e2e Compose suite already runs the real stack
  and keeps passing unchanged.
