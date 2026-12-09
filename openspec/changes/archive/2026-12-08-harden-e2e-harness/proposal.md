# Proposal

## Why

The Playwright suites are carefully built (state-file port passing,
poll-based waits, SSR-first testing), but the seams where the harness
meets infrastructure leak: ports and database names are hardcoded in
TypeScript and must be kept in sync with `docker-compose.yml` by hand, one
negative assertion is a fixed 4-second sleep, the `waitLine` helper can
resolve on a chunk boundary landing mid-line, and a failed setup step
leaks already-spawned child processes.

## What Changes

- Compose is the single source of truth for the e2e endpoints: the
  harness reads the published ports from the environment
  (`E2E_APP_PORT`, `E2E_STUB_PORT`) with the current values (8081, 4097)
  as fallbacks, and the Compose files and the configs reference the same
  names; the e2e database name comes from one shared constant instead of
  three literals across two files.
- Shared harness module: `api`/`state`/`cardInColumn` helpers and the
  vendored-libs `LD_LIBRARY_PATH` block move to `tests/helpers.ts`
  (the two copies have already drifted in their types).
- `waitLine` only matches newline-terminated lines (a chunk boundary can
  no longer produce a truncated port), detaches listeners after resolve,
  and setup steps run under try/finally that kills spawned children on
  failure.
- The negative assertion in `full-flow.spec.ts` (ticket must stay in
  `verifying`) polls the ticket API instead of sleeping 4 seconds —
  faster, and it actually asserts stability at multiple points in time.
- The two form inputs get stable hooks (`data-testid`); the specs stop
  selecting by placeholder text (which breaks on copy edits).
- Dead data (`stubPort` in `.compose-state.json`) and the stale comment
  in `playwright.config.ts` are removed.

## Capabilities

### New Capabilities

- (none)

### Modified Capabilities

- (none) — test-harness robustness only; `.openspec.yaml` sets
  `skip_specs: true`. The `data-testid` attributes are product DOM hooks
  with no user-visible behavior change.

## Impact

- `e2e/compose-global-setup.ts`, `e2e/compose-global-teardown.ts`,
  `e2e/global-setup.ts`, `e2e/global-teardown.ts` — env-driven ports, DB
  const, `waitLine` fix, try/finally cleanup.
- `e2e/tests/helpers.ts` (new) — shared helpers; `e2e/tests/board.spec.ts`,
  `e2e/tests/full-flow.spec.ts` — imports, poll-based negative assertion,
  testid selectors.
- `e2e/playwright.config.ts`, `e2e/playwright.compose.config.ts` — comment
  cleanup.
- `crates/server/src/app/board.rs` — `data-testid` on the two form inputs
  (the only product-code touch).
- `docker-compose.yml` — comments naming the env vars the harness reads.
- The default e2e invocation (`npx playwright test`) behaves exactly as
  today; only non-default port layouts need the new env vars.
