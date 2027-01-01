# Proposal — prd-preview-and-role-workers

## Why

The Pac-Man factory run showed the PRD discovery upload auto-promoting a huge
uncurated batch of 1,149 `idea` tickets while only the planner role had more
than one worker. Producers and downstream roles serialized behind single
runners, while glossary rows, table facts, and acceptance-test fragments became
ticket titles and flooded the board faster than it could drain.

## What Changes

- **Preview-only PRD discovery**: `POST /api/prd/discovery` stores and verifies
  the manifest without creating tickets or triggers.
- **Human selection before promotion**: the board lists selectable candidate
  checkboxes with promoted state; `POST /api/prd/discovery/{id}/promote` with
  `{"idea_ids":[...]}` promotes only selected, known candidates in manifest
  order, capped at 32 per request, idempotently skipping already-promoted ids.
- **Tighter intent filtering and caps**: reject non-deliverable Markdown table
  rows (definition/glossary rows, `TC-` test rows, rows without an uppercase
  normative modal) and `Scenario:`/`Given`/`When`/`Then` fragments;
  deduplicate candidates by canonical case/punctuation/whitespace-insensitive
  statement tokens while merging `covers`; refuse uploads above 512 drafted
  candidates with `TooManyIdeas` (checked again during validation/coverage).
- **Generic per-role worker pools**: `UNICRON_ROLE_WORKERS` accepts
  comma-separated `role=count` entries (defaults planner 3, others 1; planner
  1..=4, other roles 1..=8); legacy `UNICRON_PLANNER_WORKERS` still wins for
  planner. The server spawns each role's resolved worker count over its durable
  consumer sharing project step locks.
- **Deployment tuning**: Compose passes the worker knobs and Postgres pool size
  through; the local deployment config lowers reasoning effort for all roles
  and raises bottleneck worker pools.

## Impact

- Code: `crates/core/src/prd_discovery.rs`, `crates/server/src/{state,api,
  serve,dto,real,app/board}.rs`, `crates/server/assets/board.css`,
  `crates/config/src/config.rs`, `src/main.rs`.
- Tests: core PRD unit tests, server PRD discovery integration tests, config
  tests, board SSR tests.
- Ops: prune stale `idea` tickets and orphan change directories, disable
  `auto_approve_proposals`, reset the NATS work queue, rebuild/restart the app.
