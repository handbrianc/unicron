# Design

## Context

The board's outbound URLs are assembled in `crates/server/src/app/board.rs`:
a session deep link is `format!("{base}/session/{id}")` where `base` is the
OpenChamber URL, or the OpenCode base URL with a `0.0.0.0`/`[::]` → loopback
rewrite; the missing-proposal factory rule is
`format!("file://{project}/openspec/config.yaml")`, deliberately rendered as
text because browsers refuse `file://` navigation from an HTTP page.

Two facts about OpenCode v2 (verified against v2.4.6, the binary the image
ships) force the proxy design:

- Its web UI is a SPA that emits **absolute, origin-root** URLs — `/_assets/*`,
  `/icons/*`, `/site.webmanifest`, `/api/*`, `/global/*`, `/session/*` — so a
  subpath proxy that strips a prefix breaks the UI's asset and API loading.
- Its `serve` command has **no base-path flag** (upstream base-path support
  is still an unmerged draft), so the UI cannot be told to live under a
  prefix.

The dashboard's own routes claim `/`, Leptos static assets (`/pkg/*`), and
its API: `/api/health`, `/api/board`, `/api/tickets*`, `/api/events` (SSE).
OpenCode v2.4.6's paths (`/api/session*`, `/api/event`, `/api/project*`,
`/api/config*`, `/api/provider*`, `/api/model*`, `/global/*`, `/session/*`,
`/_assets/*`, `/icons/*`, `/site.webmanifest`, `/social-share.png`) do not
collide with any of them — OpenCode does not even serve `/api/health` (it
404s itself), so the dashboard's health route shadows nothing real.

The workspace's async HTTP client is already `reqwest` (`opencode-client`,
with the `stream` feature on); the server crate already depends on reqwest.
The dashboard holds OpenCode's basic-auth credentials for both provisioning
paths (`OpenCodeProvisioned::Spawned` hands back the password; a reused
server gets it from `OPENCODE_PASSWORD`), and `OpenCodeClient` already sends
them on every API call.

## Goals / Non-Goals

**Goals:**

- One origin: a browser that can reach the dashboard can reach OpenCode's
  web UI and the factory's OpenSpec documents, from any machine, with no
  additional published ports and no basic-auth prompt.
- Path-preserving proxying that survives OpenCode version drift (no
  enumerated upstream route table).
- Honest failure modes: 502 naming the upstream, 501 for WebSocket
  upgrades, 404 for file paths outside `openspec/`.

**Non-Goals:**

- Proxying OpenChamber (operator-run, own auth and deployment; its deep
  links stay absolute).
- WebSocket tunneling (OpenCode's interactive pty terminal through the
  proxy) — refused with 501 this change.
- Authenticating the dashboard itself, or rate-limiting/ACL-ing the proxy
  beyond what the bind-address warning already covers.
- Changing the OpenCode client's API behavior or the config schema.

## Decisions

**D1 — Proxy at the root as the router fallback, paths preserved.**
`Router::fallback` forwards every unmatched request to the OpenCode base URL
with the path and query unchanged. The board keeps `/`, `/pkg/*`, and its
`/api/*` routes. Alternatives rejected: subpath proxy with prefix stripping
(breaks the SPA's absolute asset/API URLs — verified); subpath proxy relying
on upstream base-path support (no flag in v2.4.6); enumerating OpenCode's
paths as explicit routes (breaks on every upstream version drift). A
fallback is also self-documenting: "unclaimed = supporting service".

**D2 — Streaming both directions; request bodies buffered with a cap.**
Responses stream via `reqwest`'s `bytes_stream` → `Body::from_stream`
(SSE works; no whole-body buffering). Proxied requests buffer the body up to
a fixed cap (8 MB) — browser-generated proxied requests are small JSON/forms,
and buffering keeps the handler simple; a streamed request body buys nothing
here. Timeouts: connect timeout only; no total timeout (SSE connections live
for the page's lifetime).

**D3 — Credentials injected at the proxy when held.** The proxy reuses the
`OpenCodeClient`'s base URL and basic-auth pair (exposed by a small
accessor; no new state, no divergence between what the client sends and what
the proxy injects). Injecting is not a new exposure: the unauthenticated
dashboard already drives sessions and reads transcripts server-side with
those same credentials, and it removes the dead end where the browser is
prompted for a password that was printed once at container start. When no
credentials are held the request passes through untouched, so an upstream
requiring auth keeps prompting as it does today.

**D4 — Hop-by-hop headers stripped in both directions; end-to-end headers
kept.** `connection`, `keep-alive`, `proxy-*`, `te`, `trailer(s)`,
`transfer-encoding`, `upgrade` are dropped; `content-length` is left to the
bodies actually sent. The proxy adds `x-forwarded-host` so upstreams that
build absolute URLs can; `Host` stays the upstream's (reqwest sets it from
the target URL). `x-forwarded-proto` is omitted — the dashboard terminates
plain HTTP and cannot know what a TLS front-end used.

**D5 — Factory documents served from a dedicated namespace.**
`GET /api/files/openspec/{*path}` serves `{project}/openspec/{path}`:
resolved against the project root, rejected unless the canonicalized path
stays inside `openspec/` (no `..`, no symlink escapes), text content types
by extension, 404 for missing files. Root-level co-location with OpenCode's
own `/api/project*` routes was rejected to keep the two namespaces apart.
The board's factory-rule line links to
`/api/files/openspec/config.yaml`; the `project` DTO field stays (still
informational) but no URL is ever built from it again.

**D6 — Same-origin deep links, built in the UI as today.** With OpenChamber
unset the link base is empty: `format!("{base}/session/{id}")` with
`base = ""` yields `/session/{id}`. The `0.0.0.0`/`[::]` rewrite hack dies
(nobody dials the upstream directly anymore), the `opencode_base` DTO field
stays for informational value, and the e2e assertion moves from "href starts
with the stub URL" to "href is same-origin and the proxied page loads".

**D7 — Compose stops publishing `127.0.0.1:4096`.** Its only purpose (per
its own comment) was the board's deep links. Operators who want OpenCode's
port directly can re-add it; the proxy covers the browser paths.

## Risks / Trade-offs

- [The fallback claims every future unknown path, including typos of the
  dashboard's own routes] → Acceptable: a typo'd `/api/tikets/...` returns
  OpenCode's 404 instead of the dashboard's, an error message that still
  names a real handler. Documented in README.
- [OpenCode adds a path that collides with a future dashboard route] → The
  dashboard wins by construction; a collision would be a deliberate routing
  decision reviewed in the change that adds it.
- [Credentialed proxying lets any dashboard visitor drive OpenCode's API] →
  Pre-existing exposure (the dashboard's own server functions already do
  exactly that with the same credentials); the non-loopback bind warning
  covers it. Noted in README.
- [WebSocket-only UI features (pty terminal) fail through the proxy] →
  Explicit 501 with an explanation; session browsing, transcripts, and chat
  work. Follow-up change if the terminal matters to board viewers.
- [`reqwest` streaming through `axum` doubles the connection count under
  heavy board use] → Bounded by browser tab count; the connect timeout keeps
  dead upstreams from pinning tasks.

## Migration Plan

No state, config, or API migrations: routes are additive, the DTO keeps its
fields, and the compose port removal only affects direct browser access to
OpenCode (available again by re-adding one line). Rollback is `git revert`.

## Open Questions

None — the upstream's path behavior was verified empirically against the
shipped binary (v2.4.6) rather than assumed.
