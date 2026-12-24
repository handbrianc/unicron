# Proposal

## Why

OpenCode's web terminal fails through the dashboard proxy when the board is
reached by a non-loopback hostname or LAN IP: OpenCode validates the browser
`Origin` against its own origin on both sensitive HTTP endpoints (minting a
PTY connect ticket) and WebSocket handshakes, rejects the dashboard origin
with `403`, and the proxy reports the WebSocket failure as `502`. Separately,
closed sessions still render an "open in OpenCode" deep link even though
Unicron deleted the session from OpenCode when the ticket finished, so the
link lands on OpenCode's Home screen where the terminal is unavailable.
Together these make the terminal and live-session view unreliable from the
supplied web UI.

## What Changes

- On proxied HTTP requests and WebSocket upgrades, translate a same-origin
  browser `Origin` header to the configured OpenCode upstream origin before
  forwarding, so OpenCode accepts terminal ticket requests and WebSockets
  opened through the dashboard from any reachable dashboard host/address.
  Cross-origin `Origin` headers are left unchanged so upstream origin
  validation still rejects them.
- Show the "open in OpenCode" deep link only for sessions that are still live
  in OpenCode; closed sessions keep their closed status and durable transcript
  action but no longer offer a dead deep link.
- Update proxy integration tests and dashboard browser E2E coverage, plus
  README and the `service-proxy`, `session-linkage`, and `kanban-board` specs.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `service-proxy`: HTTP proxy forwarding and WebSocket upgrade forwarding
  translate a same-origin browser `Origin` to the upstream OpenCode origin.
- `session-linkage`: OpenCode deep links are offered only for sessions that
  still exist upstream; closed sessions remain visible with transcripts but
  without a dead link.
- `kanban-board`: session rows show the OpenCode deep link only for non-closed
  sessions while retaining model, effort, and closed-state display.

## Impact

- `crates/server/src/proxy.rs`: HTTP and WebSocket `Origin` handling.
- `crates/server/tests/proxy.rs`: same-origin origin translation and
  cross-origin preservation coverage for HTTP and WebSocket.
- `crates/server/src/app/board.rs`: conditional session deep link rendering.
- `e2e/tests/board.spec.ts`: closed-session link assertion.
- `README.md`, `openspec/specs/service-proxy/spec.md`,
  `openspec/specs/session-linkage/spec.md`,
  `openspec/specs/kanban-board/spec.md`.
