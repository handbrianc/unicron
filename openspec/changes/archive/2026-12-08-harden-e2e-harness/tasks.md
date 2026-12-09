# Tasks: harden-e2e-harness

## 1. Infrastructure values

- [x] 1.1 `e2e/compose-global-setup.ts`: read `E2E_APP_PORT` /
  `E2E_STUB_PORT` with 8081/4097 fallbacks; log the resolved values; put
  `e2eDatabase` (single const) in `.compose-state.json`
- [x] 1.2 `e2e/compose-global-teardown.ts`: read the database name from
  the state file; `docker-compose.yml`: comments linking the published
  ports to the env vars and the `DATABASE_URL` database to `e2eDatabase`
- [x] 1.3 `e2e/tests/full-flow.spec.ts`: drop the dead `stubPort` read;
  `e2e/playwright.config.ts`: fix/remove the stale port comment

## 2. Harness robustness

- [x] 2.1 `e2e/global-setup.ts`: `waitLine` matches only
  newline-terminated segments, removes listeners on resolve (design D3)
- [x] 2.2 `e2e/global-setup.ts` + `compose-global-setup.ts`: try/finally
  around spawn-and-wait steps kills stashed children on failure (design D3)
- [x] 2.3 `e2e/tests/helpers.ts` (new): `api`, `state`, `cardInColumn`,
  and the vendored-libs env block; both spec files import from it

## 3. Specs and product hooks

- [x] 3.1 `e2e/tests/full-flow.spec.ts`: the negative assertion polls the
  ticket API (`expect.poll`, design D4) instead of `waitForTimeout(4_000)`
- [x] 3.2 `crates/server/src/app/board.rs`: `data-testid="create-title"`
  and `data-testid="create-change-id"` on the form inputs;
  `e2e/tests/board.spec.ts`: `getByTestId` replaces the placeholder
  selectors (design D5)

## 4. Verification

- [x] 4.1 `npx playwright test` (local profile, infra up) green — no env
  vars set, proving the zero-edit default
- [x] 4.2 `npx playwright test -c playwright.compose.config.ts` green —
  with `E2E_APP_PORT`/`E2E_STUB_PORT` set to the compose-published ports
- [x] 4.3 Failure-path check: abort a setup step deliberately and confirm
  no orphaned stub/server processes remain
- [x] 4.4 `cargo test -p unicron-server` green (the two new DOM
  attributes change no assertions)
