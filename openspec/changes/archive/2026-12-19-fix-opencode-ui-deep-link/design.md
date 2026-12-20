# Design

## Context

OpenCode's web UI serves an `index.html` with relative asset URLs (`boot.js`,
`app.js`, `app_bg.wasm`, `snippets/...`, `manifest.webmanifest`). Its boot
script treats the URL directory as the mount path and normalizes legacy SPA
routes (`/server/local/session/ses_...` -> `/?session=ses_...`). At a
multi-segment route on the dashboard origin, relative assets resolve under
`/server/{key}/session/...` and receive OpenCode's HTML SPA fallback rather
than JavaScript, so the page never fully boots. OpenCode's canonical route for
a session is query-based (`?session=<id>`) and its UI works when served with a
trailing-slash directory mount where relative assets stay inside the mount.

## Decisions

### D1 - Same-origin OpenCode UI mount

Define `unicron_server::OPENCODE_MOUNT = "/opencode"` and make the board's deep
link `format!("{OPENCODE_MOUNT}/?session={session_id}")` (hydrate and SSR twin
share the same shape). The trailing slash ensures relative asset URLs resolve
to `/opencode/<asset>`, and the `session` query preserves the direct session
targeting without needing the origin-key base64url route.

### D2 - Proxy mount-prefix stripping

In `OpenCodeProxy::proxy`, normalize the forwarded path:
- `path == "/opencode"` -> upstream path `/`;
- `path` starting with `/opencode/` -> upstream path `/` + the remainder after
  the mount prefix;
- every other path is forwarded unchanged (preserving the existing root-level
  fallback semantics for OpenCode API/SSE paths).

Query string, method, end-to-end headers, body, credentials injection, and
streaming responses stay unchanged. This lets the OpenCode UI's asset and API
requests under `/opencode/...` reach the corresponding upstream root paths
while absolute `/api/...` calls still work through the existing fallback.

### D3 - Tests and fixtures

- `crates/server/tests/proxy.rs`: add coverage that `/opencode/` forwards as
  `/`, `/opencode/boot.js?v=...` forwards as `/boot.js` with query preserved,
  and unclaimed root paths still forward unchanged.
- `crates/server/examples/stub_opencode.rs`: serve a minimal session page at
  `/` reading the `session` query parameter (the request arrives there after
  the proxy strips `/opencode`), with HTML escaping test.
- `crates/server/src/app/board.rs`: remove base64url origin-key encoding and
  cover the SSR twin's link shape.
- `e2e/tests/board.spec.ts`: assert the `/opencode/?session=` link and extract
  the session id from the query parameter.
- Update README and specs (`service-proxy`, `session-linkage`).
