# Design

## Context

Findings: `compose-global-setup.ts:10-11` hardcodes `APP_PORT = 8081` /
`STUB_PORT = 4097` against compose's `127.0.0.1:8081:8080` and
`127.0.0.1:4097:4096`; the `unicron_e2e` database name appears three times
across `compose-global-setup.ts:39-46` and `docker-compose.yml:97`;
`full-flow.spec.ts:172` sleeps 4 s to assert the ticket stayed in
`verifying`; `global-setup.ts:37-54` `waitLine` matches the trailing
incomplete line and leaks children when a later step rejects;
`board.spec.ts:96-97` selects by placeholder text; helper duplication
between `board.spec.ts:39-68` and `full-flow.spec.ts:42-83`.

## Goals / Non-Goals

**Goals:**

- Zero-edit default run: without any new env vars the suites behave
  exactly as today.
- Compose stays the source of truth; the harness follows it, documented
  in both directions.
- No flakes added: every wait is poll- or event-based.

**Non-Goals:**

- No new e2e coverage for the bugs in `harden-board-data-integrity`
  (those are crate-level testable; the compose suite already exercises
  the full flow end to end).
- No CI matrix changes, no parallel workers (the `workers: 1` rationale
  stands).
- No replacing the state-file port-passing pattern — it is extended, not
  replaced.

## Decisions

### D1 — Ports: env override with compose-mirrored fallbacks

`E2E_APP_PORT` / `E2E_STUB_PORT` (defaulting to 8081 / 4097) are read in
`compose-global-setup.ts` and written to `.compose-state.json` exactly as
today, so specs stay port-agnostic. `docker-compose.yml` comments note
that changing a published port requires (or should set) the matching env
var. `docker compose port`-based discovery was considered and rejected:
it adds a docker CLI dependency to the harness for a value compose
already pins.

### D2 — Database name: one constant, exported by setup

`compose-global-setup.ts` exports `e2eDatabase` in `.compose-state.json`
(a single const in the setup file, next to `APP_PORT`); teardown and the
specs read it from the state file. The compose `DATABASE_URL` keeps its
own literal — the comment points at the const so a rename updates both.

### D3 — waitLine: complete lines only, cleanup always

`waitLine` treats only newline-terminated segments as candidate matches
(the trailing partial segment is kept in the buffer for the next chunk),
and removes its listeners once resolved. The global setups wrap their
spawn-and-wait steps in try/finally that kills every stashed child on
failure, so a rejected step no longer orphans the stub or the server.

### D4 — Stability: poll, don't sleep

The "ticket stays in verifying" assertion becomes
`expect.poll(() => api(...), { intervals: [250], timeout: 5_000 })`
asserting `status === "verifying"` on every sample — mirroring the
existing `waitForStatus` idiom — and removes the 4-second wall-clock
wait.

### D5 — Selectors: `data-testid` on form inputs

`create-title` / `create-change-id` testids on the two form inputs in
`app/board.rs`; the specs use `getByTestId`. Rationale: every other
selector in the suite already rides stable data attributes; the two
placeholder selectors are the remaining brittle ones. The attributes are
invisible to users and change no behavior (hence `skip_specs`).

## Risks / Trade-offs

- [Env-var indirection can hide a misconfigured run] → the state file
  still carries the resolved values, and setup logs the resolved ports;
  defaults keep the zero-edit path.
- [try/finally cleanup changes teardown order on failure] → teardown is
  already e2e-profile-scoped; killing children on failure only removes
  orphans that today survive the run.
- [`expect.poll` on the API bypasses the UI for the negative assertion] →
  the UI column state is asserted before and after; polling the API is
  how the positive path already works.

## Migration Plan

None — test-only plus two invisible DOM attributes. Rollback is revert.

## Open Questions

- None.
