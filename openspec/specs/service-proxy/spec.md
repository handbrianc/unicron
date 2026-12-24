# service-proxy Specification

## Purpose

The dashboard is the browser's single origin for the factory's supporting services: it reverse-proxies its OpenCode server and serves the factory project's OpenSpec documents over HTTP, so board links work from any browser without extra published ports, credentials, or filesystem access.

## Requirements

### Requirement: The dashboard reverse-proxies its OpenCode server

The dashboard SHALL forward every HTTP request it does not claim for its own
pages, API routes, or static assets to the configured OpenCode base URL,
preserving the request method, path, query, other headers, and body, and SHALL
return the upstream response with its status and headers. Proxied responses
SHALL stream, so OpenCode's SSE event feed reaches the browser as the
upstream produces it. Requests under the same-origin `/opencode` UI mount
SHALL have that mount prefix stripped before reaching OpenCode, preserving the
remaining path, query, method, headers, body, and streaming response, so
OpenCode's relative web UI assets resolve under the mount and load fully. When
the browser supplied an `Origin` same-origin with the dashboard request (its
authority matches the request's `Host` header), the proxy SHALL replace it
with the configured OpenCode upstream origin derived from the base URL
(`scheme://authority`) before forwarding, so upstream origin validation accepts
sensitive browser-facing requests (such as minting a terminal connect ticket)
from any dashboard host or IP address. A browser `Origin` that is not
same-origin with the dashboard request SHALL NOT be translated, so upstream
origin validation still rejects it; when no browser `Origin` is present, none
is forwarded.

#### Scenario: Unclaimed path reaches OpenCode
- **WHEN** a request arrives for a path the dashboard does not serve itself (for example a session page or a static asset of OpenCode's web UI)
- **THEN** the dashboard forwards it to the OpenCode server and returns the upstream response

#### Scenario: OpenCode UI mount strips its prefix
- **WHEN** a request arrives for `/opencode` or `/opencode/<path>` (including the UI's session page and relative assets)
- **THEN** the dashboard forwards it to OpenCode at `/` or `/<path>` with the query and other request semantics preserved

#### Scenario: Sensitive HTTP request works from a non-loopback dashboard address
- **WHEN** a browser sends a same-origin HTTP request that upstream OpenCode validates by `Origin` (for example minting a PTY connect ticket) through a dashboard reached by a non-loopback hostname or LAN IP
- **THEN** the proxy translates the same-origin browser `Origin` to the configured upstream OpenCode origin and OpenCode accepts the request

#### Scenario: Same-origin HTTP Origin is translated
- **WHEN** a proxied HTTP request carries an `Origin` whose authority matches the dashboard request's `Host` header
- **THEN** the upstream request carries the configured OpenCode upstream origin instead of the browser origin

#### Scenario: Cross-origin HTTP Origin is not translated
- **WHEN** a proxied HTTP request carries an `Origin` that is not same-origin with the dashboard request
- **THEN** the upstream request carries the browser's original `Origin`, leaving upstream origin validation to reject it

#### Scenario: Event feed streams through the proxy
- **WHEN** OpenCode answers a proxied request with a streaming (SSE) response
- **THEN** events reach the browser while the stream is still open, not after it ends

#### Scenario: OpenCode unreachable
- **WHEN** a request is proxied but the OpenCode server cannot be reached
- **THEN** the dashboard answers 502 and names the OpenCode endpoint that failed

### Requirement: The proxy authenticates with the OpenCode server

When the dashboard holds OpenCode basic-auth credentials — a server it
spawned, or credentials configured for a reused one — the proxy SHALL
authenticate proxied requests with them, so browser-facing URLs through the
proxy work without the browser knowing the password. When no credentials are
held, proxied requests SHALL pass through unauthenticated.

#### Scenario: Credentials held
- **WHEN** unicron spawned the OpenCode server, or `OPENCODE_PASSWORD` is configured for a reused one
- **THEN** proxied requests carry the OpenCode basic-auth credentials and a browser following a proxied link is not asked for a password

#### Scenario: No credentials held
- **WHEN** no OpenCode credentials are available to the dashboard
- **THEN** proxied requests pass through as-is and the upstream's own authentication applies

### Requirement: The dashboard serves the factory's OpenSpec documents

The dashboard SHALL serve files under the factory project's `openspec/`
directory over HTTP, read-only, and SHALL refuse requests that resolve
outside that directory.

#### Scenario: Factory rule reachable over HTTP
- **WHEN** a browser requests the factory rule document (`/api/files/openspec/config.yaml`)
- **THEN** the dashboard returns the factory project's `openspec/config.yaml` content

#### Scenario: Path traversal refused
- **WHEN** a request resolves outside the factory project's `openspec/` directory
- **THEN** the dashboard refuses it and serves nothing from elsewhere on the filesystem

### Requirement: The proxy tunnels WebSocket upgrades

The dashboard proxy SHALL tunnel WebSocket upgrade requests it does not claim
itself to the configured OpenCode base URL, using `ws` for an `http` base and
`wss` for an `https` base. It SHALL strip the same-origin `/opencode` mount
prefix, preserve the path, query, other end-to-end headers, and WebSocket
subprotocol negotiation, and relay text, binary, and close messages in both
directions until either side closes. When the dashboard holds OpenCode
basic-auth credentials, the upstream handshake SHALL carry them unless the
browser supplied its own `Authorization` header. The proxy SHALL apply the
same same-origin browser `Origin` translation rule as for proxied HTTP requests
to the upstream WebSocket handshake, so upstream origin validation accepts
terminal WebSockets opened through the dashboard from any host or IP address.
A browser `Origin` that is not same-origin with the dashboard request SHALL NOT
be translated, so upstream origin validation still rejects cross-origin
handshakes; when no browser `Origin` is present, the upstream handshake carries
none.

#### Scenario: Interactive terminal through the proxy
- **WHEN** a browser opens OpenCode's interactive terminal through the dashboard origin (a WebSocket upgrade, for example to `/pty/<id>`)
- **THEN** the dashboard completes the upgrade and relays WebSocket messages between the browser and the upstream PTY connection

#### Scenario: Terminal works from a non-loopback dashboard address
- **WHEN** a browser opens OpenCode's interactive terminal through a dashboard reached by a non-loopback hostname or LAN IP, whose browser `Origin` the upstream OpenCode would otherwise reject
- **THEN** the proxy translates the same-origin browser `Origin` to the upstream OpenCode origin and the upgrade completes and relays PTY traffic

#### Scenario: Same-origin browser Origin is translated
- **WHEN** a WebSocket upgrade carries an `Origin` whose authority matches the dashboard request's `Host` header
- **THEN** the upstream WebSocket handshake carries the configured OpenCode upstream origin instead of the browser origin

#### Scenario: Cross-origin browser Origin is not translated
- **WHEN** a WebSocket upgrade carries an `Origin` that is not same-origin with the dashboard request
- **THEN** the upstream handshake carries the browser's original `Origin`, leaving upstream origin validation to reject it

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
