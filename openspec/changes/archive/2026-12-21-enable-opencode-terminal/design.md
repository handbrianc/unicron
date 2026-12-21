# Design

## Context

The dashboard is the browser's single origin for OpenCode. Its proxy
(`crates/server/src/proxy.rs`) streams HTTP responses (including SSE) and
strips the `/opencode` UI mount prefix, but currently rejects any request with
an `Upgrade` header with `501`. OpenCode's interactive terminal uses a
WebSocket to its PTY endpoint, so it fails through the supplied web UI.

## Decisions

### D1 - WebSocket tunneling with Axum server upgrade + tungstenite client

Enable Axum's `ws` feature and use `WebSocketUpgrade` for the browser leg.
Use `tokio-tungstenite` (with rustls webpki roots, matching the HTTP client's
TLS backend) to open the upstream WebSocket leg, converting the configured
`http`/`https` base URL to `ws`/`wss`. Bridge text, binary, and close messages
between the two sockets; ping/pong are handled by each endpoint's WebSocket
implementation.

### D2 - Upstream handshake semantics

- Strip the `/opencode` mount prefix exactly as HTTP proxying does; preserve
  path and query for both mounted (`/opencode/pty/...`) and root-level
  (`/pty/...`) upgrades.
- Forward end-to-end request headers such as `Cookie` and `Origin`, set
  `x-forwarded-host` from the browser's `Host`, and drop hop-by-hop and
  WebSocket handshake headers before generating the upstream handshake.
- Preserve the browser's requested `Sec-WebSocket-Protocol` list upstream and
  echo the upstream-selected subprotocol back on the browser handshake.
- Inject basic auth from the dashboard's OpenCode credentials unless the
  browser supplied its own `Authorization` header (same rule as HTTP).
- Establish the upstream connection before returning `101 Switching
  Protocols`. A connect timeout or failed upstream handshake returns `502`
  naming the OpenCode endpoint instead of accepting a doomed browser socket.

### D3 - Upgrade classification and errors

Only requests carrying both `Connection: upgrade` and `Upgrade: websocket`
tokens take the WebSocket path. Other `Upgrade` requests are refused with
`501` and an explicit message, never forwarded upstream. Malformed WebSocket
handshakes are rejected by Axum's extractor.

### D4 - Tests

Integration tests spin up the full dashboard router and a stub upstream with
an Axum WebSocket echo route. They assert:
- an upgrade to `/opencode/pty/echo?session=...` reaches upstream at
  `/pty/echo?session=...`, echoes text/binary messages both ways, and receives
  injected basic-auth credentials;
- an unreachable upstream WebSocket returns `502` naming the endpoint;
- non-WebSocket upgrades remain `501` and are not forwarded.
