# Spec Delta

## REMOVED Requirements

### Requirement: WebSocket tunneling is refused, not broken
**Reason**: OpenCode's interactive terminal uses a WebSocket and must work
through the supplied web UI; refusing upgrades makes the terminal unusable.
**Migration**: WebSocket upgrades are now tunneled as specified below;
non-WebSocket upgrades remain explicitly refused.

## ADDED Requirements

### Requirement: The proxy tunnels WebSocket upgrades

The dashboard proxy SHALL tunnel WebSocket upgrade requests it does not claim
itself to the configured OpenCode base URL, using `ws` for an `http` base and
`wss` for an `https` base. It SHALL strip the same-origin `/opencode` mount
prefix, preserve the path, query, end-to-end headers, and WebSocket
subprotocol negotiation, and relay text, binary, and close messages in both
directions until either side closes. When the dashboard holds OpenCode
basic-auth credentials, the upstream handshake SHALL carry them unless the
browser supplied its own `Authorization` header.

#### Scenario: Interactive terminal through the proxy
- **WHEN** a browser opens OpenCode's interactive terminal through the dashboard origin (a WebSocket upgrade, for example to `/pty/<id>`)
- **THEN** the dashboard completes the upgrade and relays WebSocket messages between the browser and the upstream PTY connection

#### Scenario: Mounted upgrade strips its prefix
- **WHEN** a WebSocket upgrade arrives under `/opencode/<path>` with a query
- **THEN** the upstream handshake targets `/<path>` with the query preserved

#### Scenario: Credentials held
- **WHEN** the dashboard holds OpenCode basic-auth credentials and the browser upgrade carries no `Authorization` header
- **THEN** the upstream WebSocket handshake carries the dashboard's credentials

#### Scenario: Browser credentials win
- **WHEN** the browser upgrade carries its own `Authorization` header
- **THEN** the proxy forwards that header instead of injecting the dashboard's credentials

#### Scenario: Upstream WebSocket unreachable
- **WHEN** the upstream WebSocket cannot be reached or its handshake fails
- **THEN** the dashboard answers `502` and names the OpenCode endpoint that failed

### Requirement: Non-WebSocket upgrades are refused

The proxy SHALL answer an upgrade request that is not a valid WebSocket
upgrade with `501` and an explicit message, without forwarding it upstream.

#### Scenario: Non-WebSocket upgrade through the proxy
- **WHEN** a proxied request asks for an upgrade other than `websocket`
- **THEN** the dashboard answers `501` and explains that the upgrade is not supported
