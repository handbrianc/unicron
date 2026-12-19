# service-proxy Specification

## Purpose

The dashboard is the browser's single origin for the factory's supporting services: it reverse-proxies its OpenCode server and serves the factory project's OpenSpec documents over HTTP, so board links work from any browser without extra published ports, credentials, or filesystem access.

## Requirements

### Requirement: The dashboard reverse-proxies its OpenCode server

The dashboard SHALL forward every HTTP request it does not claim for its own
pages, API routes, or static assets to the configured OpenCode base URL,
preserving the request method, path, query, headers, and body, and SHALL
return the upstream response with its status and headers. Proxied responses
SHALL stream, so OpenCode's SSE event feed reaches the browser as the
upstream produces it. Requests under the same-origin `/opencode` UI mount
SHALL have that mount prefix stripped before reaching OpenCode, preserving the
remaining path, query, method, headers, body, and streaming response, so
OpenCode's relative web UI assets resolve under the mount and load fully.

#### Scenario: Unclaimed path reaches OpenCode
- **WHEN** a request arrives for a path the dashboard does not serve itself (for example a session page or a static asset of OpenCode's web UI)
- **THEN** the dashboard forwards it to the OpenCode server and returns the upstream response

#### Scenario: OpenCode UI mount strips its prefix
- **WHEN** a request arrives for `/opencode` or `/opencode/<path>` (including the UI's session page and relative assets)
- **THEN** the dashboard forwards it to OpenCode at `/` or `/<path>` with the query and other request semantics preserved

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

### Requirement: WebSocket tunneling is refused, not broken

The proxy SHALL answer a request that asks for a WebSocket upgrade with an
explicit error naming the limitation, instead of forwarding an upgrade it
cannot carry.

#### Scenario: Interactive terminal through the proxy
- **WHEN** a proxied request asks for a WebSocket upgrade (OpenCode's interactive terminal)
- **THEN** the dashboard answers 501 and explains that WebSocket tunneling is not supported
