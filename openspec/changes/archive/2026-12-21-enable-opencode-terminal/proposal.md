# Proposal: enable-opencode-terminal

## Why

OpenCode's web UI opens an interactive terminal over a WebSocket to its PTY
endpoint, but the dashboard's OpenCode reverse proxy refuses every WebSocket
upgrade with `501 Not Implemented`. Because Compose publishes only the
dashboard port and all browser traffic goes through the proxy, the terminal
cannot open from the supplied web UI.

## What Changes

- Tunnel WebSocket upgrade requests through the dashboard's OpenCode proxy:
  strip the `/opencode` mount prefix, preserve path/query and end-to-end
  headers, negotiate subprotocols, and relay messages bidirectionally.
- Authenticate the upstream WebSocket handshake with the OpenCode basic-auth
  credentials the dashboard holds (the browser's own `Authorization` header
  still wins when present).
- Connect to the upstream WebSocket before completing the browser handshake,
  answering `502` naming the endpoint when the upstream cannot be reached.
- Keep refusing non-WebSocket upgrades explicitly with `501`, without
  forwarding them upstream.
- Update proxy integration tests, README, and the `service-proxy` spec.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `service-proxy`: WebSocket upgrades (OpenCode's interactive terminal) are
  tunneled through the dashboard proxy instead of refused, with the same mount
  prefix stripping and credential injection as HTTP proxy requests.

## Impact

- `crates/server/Cargo.toml`: enable Axum's `ws` feature, add
  `tokio-tungstenite` with rustls roots for `wss` upstreams, and add `base64`
  for upstream basic-auth headers.
- `crates/server/src/proxy.rs`: WebSocket upgrade detection, upstream
  handshake, and bidirectional message relay.
- `crates/server/tests/proxy.rs`: upgrade echo/mount/query/auth coverage,
  unreachable-upstream `502`, and non-WebSocket upgrade refusal.
- `README.md`, `openspec/specs/service-proxy/spec.md`.
