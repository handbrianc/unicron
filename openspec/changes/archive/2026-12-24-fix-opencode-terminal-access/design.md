# Design

## Context

See `proposal.md` — Why. The dashboard reverse proxy already tunnels WebSocket
upgrades and preserves end-to-end headers (`crates/server/src/proxy.rs`).
OpenCode's server validates `Origin` against the upstream `Host` (its own
origin) and rejects mismatches with `403` on sensitive HTTP endpoints (such as
minting a PTY connect ticket) and WebSocket handshakes; the proxy forwards the
browser's dashboard `Origin` unchanged, so terminal ticket requests fail with
`403` and terminal handshakes fail with `502` when the dashboard is reached via
a non-loopback hostname or LAN IP. Separately, the ticket drill-down always
renders an "open in OpenCode" anchor even for closed sessions, which Unicron
has already deleted from OpenCode and which therefore resolve to OpenCode's
empty Home screen where the terminal is unavailable.

## Goals / Non-Goals

**Goals**
- Terminal ticket requests and WebSocket upgrades succeed through the dashboard
  proxy from any browser-reachable dashboard host/address, without weakening
  upstream cross-origin rejection.
- Ticket drill-downs never offer a dead OpenCode deep link for a closed session.

**Non-Goals**
- Keeping closed sessions alive or recreating them in OpenCode.
- Changing OpenCode's own origin policy or adding dashboard authentication.
- Changing session finalization or durable transcript behavior.

## Decisions

### D1 — Translate same-origin browser Origin to the upstream origin
When a proxied HTTP request or WebSocket upgrade carries a browser `Origin`
whose authority matches the dashboard request's `Host` header, replace it
before forwarding (or on the upstream WebSocket handshake) with the configured
OpenCode upstream origin (`scheme://authority` derived from
`OPENCODE_BASE_URL`). Leave a cross-origin `Origin` unchanged so upstream
validation still rejects it, and leave a missing `Origin` absent. Compare the
browser `Origin` authority to `Host` after normalizing both through the browser
Origin's scheme, so default ports (`http` 80 / `https` 443) compare equal. HTTP
and WebSocket share the same helper so ticket-minting POSTs and WebSocket
handshakes are both accepted from any dashboard address.

Alternatives considered:
- **Drop `Origin` always**: OpenCode accepts absent `Origin`, but this removes
  the upstream cross-site WebSocket protection and accepts cross-origin
  browser handshakes through the proxy.
- **Rewrite to a hard-coded localhost origin**: works for loopback upstreams
  but is wrong for a remote/HTTPS OpenCode base and fails when upstream Host is
  `0.0.0.0`.
- **Leave Origin untouched**: current failure; OpenCode rejects any
  non-upstream dashboard origin.

### D2 — Render deep links only for non-closed sessions
In the drill-down session row, render the `/opencode/?session=<id>` anchor only
when `!session.closed`; closed rows keep the closed-state chip and the
`Transcript` button, and omit the anchor. This matches the fact that finalizing
a ticket deletes its remote OpenCode sessions.

Alternatives considered:
- **Point closed links at OpenCode Home**: still lands users on a screen where
  the terminal is unavailable and gives no session context.
- **Keep remote sessions alive**: contradicts session finalization and durable
  transcript snapshotting.

## Risks / Trade-offs

- [Origin comparison behind an external reverse proxy that rewrites `Host`] →
  The browser `Origin` matches the externally visible `Host` in the request;
  if a future deployment terminates TLS upstream, `Host` and `Origin` still
  share authority as seen by the dashboard. No change for existing localhost
  behavior.
- [Upstream base URL parsing] → `reqwest::Url` parsing failure leaves the
  handshake unchanged (same as today), and an unreachable base still produces
  the existing `502` naming the endpoint.
- [Closed-session rows lose a visual link] → They retain the closed chip and
  transcript action; spec deltas in `session-linkage` and `kanban-board` record
  the intentional behavior.

## Migration Plan

No schema, API, or data migration. Deploy normally; existing closed sessions
immediately render without dead links, and live sessions continue to show deep
links. Rollback is a code-only revert.
