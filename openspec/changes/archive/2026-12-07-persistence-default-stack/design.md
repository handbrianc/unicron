# Design

## Context

`serve` picks its stack from `UNICRON_STACK`: anything but `real` builds
`AppServices::in_memory` (every port in memory, state lost on restart);
`real` builds the Postgres/NATS stack via `real::start` — which already
applies migrations, starts the orchestrator runners, and refuses to run
without configured endpoints. The seam was left deliberately: `state.rs`
documents that "the real Postgres stack arrives with the persistence
change". `unicron init` bakes working default endpoints
(`localhost:5432`/`localhost:4222`) into every project's `unicron.toml`, so
a project created by the CLI always carries the endpoints `serve` needs.

## Goals / Non-Goals

**Goals:**

- `serve` runs the persisted stack, unconditionally; board state survives
  restarts without any operator knowledge of stack selection.
- Missing or unreachable endpoints fail fast with an error that names the
  endpoint and its configuration surface.
- The ~200 workspace tests keep running infra-free (in-memory services stay
  as the test harness, untouched).

**Non-Goals:**

- No new configuration surface (no builtin endpoint defaults beyond what
  `unicron init` writes; the accessors stay `Option`-returning).
- No supervision/restart of a crashed Postgres, broker, or OpenCode child.
- No change to the OpenCode autostart behavior itself.

## Decisions

### D1 — The persisted stack is the only serve stack

`serve` calls `real::start` unconditionally; `ENV_STACK` and the match are
deleted. `AppServices::in_memory` keeps its exact body — it is the test
harness (the bin's CLI round-trip tests construct it directly) — and its
docs now say test-only. Compose drops `UNICRON_STACK: real` from `app` and
`e2e-app`. The board E2E suite (tasks 7.2–7.5), which deliberately runs
without infrastructure, starts a test-only example instead of `serve`:
`crates/server/examples/test_server.rs` wires `AppServices::in_memory`
behind the same router and prints the same listening line.

### D2 — Fail fast, name the surface

The real stack's existing "must not silently fall back" stance becomes the
serve stance. Error messages are reworded from stack-selection language to
operator language: "no Postgres endpoint configured — set
`DATABASE_URL` or add `[endpoints] postgres` to `unicron.toml` (`unicron
init` writes the defaults)"; same shape for the broker. Unreachable
endpoints already fail with the endpoint named in the context chain
("connecting to Postgres at …"); `serve` propagates them as its exit error.
The config-less path (no `unicron.toml`) honors the same environment
overrides — `Config::fallback` shares the load tail (env overrides, OpenCode
URL normalization, validation) with the file-based load and supplies the
sidecar default `unicron init` writes — so the remediation the error prints
actually works without an init-written file.

### D3 — Validate endpoints before provisioning OpenCode

Ordering in `serve`: parse/validate config → check both endpoints are
configured (instant, config-only) → OpenCode provisioning
(`spawn_blocking`) → `real::start` (connects Postgres + broker, runs
migrations). Rationale: never spawn an OpenCode server for a start that is
about to fail on missing configuration; and if a reachable-looking endpoint
fails later (connection refused), the existing cleanup stops and reaps the
spawned child — no orphan holding the port.

### D4 — Docs and context follow the behavior

README: the dev-loop section states the requirement plainly (infra up
first — the documented loop already does this) and the knobs list drops the
stack selector. `openspec/config.yaml`'s context block replaces the
`UNICRON_STACK=real` sentence with the default-stack description. The e2e
compose comments lose the knob reference.

## Risks / Trade-offs

- A fresh clone's bare `cargo run -- serve` now errors instead of serving
  an ephemeral board. Mitigated by the actionable message, `unicron init`
  baking endpoints, and the README quickstart that already brings up infra
  first.
- In-memory-only tests are untouched, so no test-suite churn; the risk is
  missing a hidden `UNICRON_STACK` consumer — the grep list (serve.rs,
  real.rs, Cargo.toml comment, compose, config.yaml) is the checklist.
- The compose e2e suite must be run after the env removal to prove nothing
  depended on the variable beyond selection.
