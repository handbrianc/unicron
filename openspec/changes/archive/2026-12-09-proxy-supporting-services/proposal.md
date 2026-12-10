# Proposal

## Why

The URLs the board emits only work when the browser runs on the machine that
published OpenCode's port: deep links point straight at the OpenCode server's
own base URL (`http://localhost:4096`, or the container-internal
`http://0.0.0.0:4096` rewritten to loopback), and even then the browser must
answer a basic-auth prompt with the password unicron printed once at startup.
The factory-rule reference in the missing-proposal drill-down is a `file://`
path, which browsers refuse to navigate to from an HTTP page entirely. In the
deployment the quickstart actually recommends (`docker compose up`, board
opened from the operator's browser) the board's outbound URLs are broken.

## What Changes

- The dashboard reverse-proxies its OpenCode server: every request the
  dashboard does not claim for itself (board pages, its own `/api/*` routes,
  static assets) is forwarded to the configured OpenCode base URL with
  method, path, query, headers, and body preserved; responses stream back, so
  OpenCode's SSE event feed works through the proxy. An unreachable upstream
  answers 502 with the upstream named.
- The proxy injects the OpenCode basic-auth credentials unicron already holds
  (the spawned server's password, or `OPENCODE_PASSWORD` for a reused one) —
  proxied deep links stop asking the browser for a password that exists only
  in the server's startup log.
- Board deep links become same-origin: a session's "open in OpenCode" link is
  `/session/{id}` on the dashboard's own origin, served by the proxy, instead
  of an absolute OpenCode URL. OpenChamber deep links stay absolute
  (OpenChamber is an operator-run service with its own deployment and auth;
  it is not proxied in this change).
- The dashboard serves the factory project's OpenSpec documents over HTTP:
  `GET /api/files/openspec/{path}` (read-only, confined to `openspec/`). The
  missing-proposal drill-down links the factory rule through it — a working
  link, not `file://` text to copy. No `file://` URLs remain in the UI.
- Compose stops publishing OpenCode's port (`127.0.0.1:4096`) — its only
  purpose was the board's deep links, which now flow through the dashboard.

## Capabilities

### New Capabilities

- `service-proxy`: the dashboard acts as the browser's single origin for its
  supporting services — reverse-proxying the OpenCode server it manages and
  serving the factory project's OpenSpec documents over HTTP.

### Modified Capabilities

- `session-linkage`: the OpenCode deep link opens the session through the
  dashboard's own origin (the proxy) instead of the OpenCode server's
  configured address; the OpenChamber deep link is unchanged.
- `kanban-board`: the missing-proposal drill-down links the factory rule as a
  working HTTP URL served by the dashboard, instead of a `file://` path
  rendered as text to copy.

## Impact

- `crates/server/src/proxy.rs` (new) — the fallback proxy handler (forward,
  stream, inject credentials, strip hop-by-hop headers, 502 on unreachable
  upstream, 501 for WebSocket upgrades — deferred with a clear error).
- `crates/server/src/serve.rs` — the router gains the fallback; `crates/server/src/app/board.rs` —
  same-origin deep links, factory-rule link; `crates/server/src/dto.rs` — doc
  updates.
- `crates/opencode-client/src/lib.rs` — a credentials accessor so the proxy
  reuses the client's base URL and auth without new state; `crates/server/Cargo.toml`
  — reqwest `stream` feature (response streaming).
- `crates/server/tests/proxy.rs` (new) — forwarding, streaming, auth
  injection, 502; `crates/server/tests/api.rs` — file-serving and link
  coverage; `e2e/tests/board.spec.ts` — deep-link and factory-rule assertions
  move to same-origin URLs.
- `docker-compose.yml` (drop the 4096 publish), `README.md` (the URL story).
- No new external dependencies beyond enabling reqwest's existing `stream`
  feature; no config schema changes.
