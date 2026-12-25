# Proposal

## Why

Operators of a running Unicron instance need a browser-accessible shell in the
environment where Unicron itself runs (the local host for `unicron serve`, or
the app container under Compose) to inspect files, services, and logs without
leaving the dashboard or arranging a separate SSH/docker-exec session. The
existing OpenCode terminal targets the OpenCode server/project environment and
is not a shell on the Unicron host itself.

## What Changes

- Add an opt-in host terminal capability to the dashboard, disabled unless
  `UNICRON_TERMINAL=1` is set (fail-closed default).
- Serve a same-origin WebSocket endpoint that attaches a browser terminal to an
  interactive PTY running `bash` as the Unicron server user in the server's
  working environment, with PTY resize and clean child/session teardown.
- Add a terminal control/panel to the dashboard UI (xterm.js terminal, theme
  aware, accessible) that is only shown when the capability is enabled.
- Enforce same-origin browser checks on the WebSocket upgrade, warn loudly at
  startup when terminal access is enabled alongside a non-loopback bind, and
  document the security boundary and deployment knobs in `README.md` and
  `openspec/config.yaml`.
- Add unit, integration, and browser E2E coverage for gating, same-origin
  refusal, PTY I/O and resize, lifecycle/teardown, and the UI flow.

## Capabilities

### New Capabilities

- `host-shell-terminal`: opt-in WebSocket-backed interactive bash terminal on
  the Unicron server environment, surfaced through the dashboard UI under
  same-origin and default-loopback safeguards.

### Modified Capabilities

- None.

## Impact

- Affected crates: `unicron-config` (environment knob parsing), `unicron-server`
  (router, terminal module, board DTO/UI, static terminal assets), and
  `unicron` deployment configuration/docs (`docker-compose.yml`, `Dockerfile`,
  `README.md`, `openspec/config.yaml`).
- New workspace dependencies: `portable-pty` (PTY allocation/spawn/resize) and
  vendored browser assets `@xterm/xterm@6.0.0` and `@xterm/addon-fit@0.11.0`.
- New public route: WebSocket `GET /api/terminal`; new static assets under
  `/assets/terminal/*`.
- Security impact: the opt-in shell grants arbitrary command execution as the
  Unicron process user. It remains disabled unless explicitly enabled and is
  intended for the dashboard's existing unauthenticated, loopback-by-default
  trust model.
