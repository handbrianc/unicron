# Spec Delta

## MODIFIED Requirements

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
