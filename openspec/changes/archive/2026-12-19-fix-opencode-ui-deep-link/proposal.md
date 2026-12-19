# Proposal

## Why

The board's "open in OpenCode" link points at the old SPA route shape
`/server/{base64url(origin)}/session/{id}`. Current OpenCode web builds serve
HTML whose asset URLs are relative to the page, so at that multi-segment route
the browser requests assets such as `boot.js`, `app.js`, and `app_bg.wasm`
under `/server/.../session/...`; OpenCode's SPA fallback answers those with
HTML instead of JavaScript/WASM, so the UI never boots fully.

## What Changes

- Route the "open in OpenCode" deep link through a dedicated same-origin mount
  `/opencode/?session=<session-id>` whose trailing slash makes OpenCode's
  relative asset URLs resolve under `/opencode/...`.
- Extend the dashboard's OpenCode reverse proxy to strip the `/opencode` mount
  prefix before forwarding to the OpenCode server, preserving method, query,
  headers, body, streaming responses, and credentials.
- Update the stub OpenCode server, board link tests, proxy integration tests,
  E2E deep-link assertions, README, and specs for the new mount route.

## Capabilities

### New Capabilities

### Modified Capabilities

- `service-proxy`: the OpenCode proxy forwards same-origin `/opencode/...`
  requests after stripping the mount prefix, so OpenCode's relative UI assets
  load through the dashboard origin.
- `session-linkage`: the OpenCode deep link targets the proxied OpenCode UI
  mount with the session query parameter instead of the legacy
  `/server/{key}/session/{id}` SPA route.

## Impact

- `crates/server/src/lib.rs`: shared OpenCode mount constant.
- `crates/server/src/proxy.rs`: mount-prefix stripping in the reverse proxy.
- `crates/server/src/app/board.rs`: deep link construction; remove obsolete
  base64url origin-key encoding.
- `crates/server/examples/stub_opencode.rs`, `e2e/tests/board.spec.ts`,
  `crates/server/tests/proxy.rs`: test fixtures/coverage.
- `README.md`, `openspec/specs/service-proxy/spec.md`,
  `openspec/specs/session-linkage/spec.md`.
