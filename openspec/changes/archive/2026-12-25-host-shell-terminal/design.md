# Design

## Context

Unicron is an Axum server with a Leptos SSR/WASM-island board. Its router
currently claims `/api/*`, `/fn/*`, `/pkg/*`, and OpenSpec file routes, with an
OpenCode reverse-proxy fallback that already tunnels WebSocket upgrades. The
dashboard is unauthenticated in v0 and binds `127.0.0.1:8080` by default; the
Compose `app` service binds `0.0.0.0:8080` and runs as the host UID/GID.

The OpenCode terminal proxy targets the OpenCode server's environment. This
change adds a separate, explicitly opted-in shell in the Unicron server process
environment (the local host for `unicron serve`, or the app container for
Compose), surfaced from the board UI.

Constraints:
- Fail closed: terminal must never be enabled implicitly.
- Same-origin WebSocket protection against cross-site WebSocket hijacking.
- Static assets must be local (the dashboard may have no internet access).
- Static musl Docker runtime; no runtime package manager or compiler.
- Existing test and hydrate clippy gates must keep passing.

## Goals / Non-Goals

**Goals:**
- One opt-in env knob (`UNICRON_TERMINAL`), parsed once at startup alongside the
  other runtime knobs; invalid values refuse startup.
- A WebSocket endpoint `/api/terminal` backed by a real PTY running interactive
  `bash` as the Unicron process user in its working environment.
- Correct binary I/O, UTF-8 streaming, resize, cleanup/reaping on close, and
  clear spawn/setup failure reporting.
- Same-origin `Origin`/`Host` check before PTY allocation, plus a loud
  non-loopback exposure warning.
- An accessible, theme-aware dashboard terminal panel using vendored xterm.js
  assets served by the dashboard; only rendered when enabled.
- Unit, integration (real router + PTY), and Playwright E2E tests.

**Non-Goals:**
- Authentication/authorization, multi-user shell sessions, audit recording, or
  privilege separation. The feature relies on the existing unauthenticated v0
  dashboard trust model and explicit opt-in.
- Running commands on the Docker host outside the Unicron container, host SSH,
  Docker socket access, or shell access to project containers.
- Persisting terminal history or reconnecting a detached session after the
  browser disconnects.
- Changing the existing OpenCode terminal proxy.

## Decisions

### D1: Environment gate and startup resolution

Add `ENV_TERMINAL = "UNICRON_TERMINAL"` and
`terminal_enabled(env: &dyn EnvSource) -> Result<bool, ConfigError>` to
`unicron-config` (same env-only runtime-knob pattern as
`UNICRON_PG_MAX_CONNECTIONS`/`UNICRON_RUNNER_POLL_MS`). Because `EnvSource`
treats empty values as unset, unset/empty resolve to `false`.

Accepted values (case-insensitive, trimmed): `1`, `true`, `yes`, `on` -> true;
`0`, `false`, `no`, `off` -> false. Any other value returns `ConfigError::Invalid`
naming `UNICRON_TERMINAL` and the accepted values. `real::start` resolves it
before touching Postgres/NATS/OpenCode (consistent with other knobs) and stores
it as `AppServices.terminal_enabled: bool`. `AppServices::in_memory` resolves it
the same way for the test harness; tests can set the field directly after
construction. `build_router(services)` reads the field, so tests can toggle it
without mutating process env.

`docker-compose.yml` passes `UNICRON_TERMINAL: ${UNICRON_TERMINAL:-}` into the
app service (empty default = disabled). `README.md` documents the knob and the
security warning.

### D2: WebSocket endpoint and same-origin gate

Register `GET /api/terminal` in `build_router` alongside the other dashboard
routes (claimed before the static/proxy fallback).

Handler ordering:
1. If `!services.terminal_enabled`, return `404 Not Found` with a plain-text
   body stating the host terminal is disabled and naming `UNICRON_TERMINAL`.
   (Prevents any accidental upgrade/shell spawn; UI is also hidden.)
2. Validate WebSocket upgrade request (via `WebSocketUpgrade` extractor or
   `Upgrade`/Connection/Upgrade/Sec-WebSocket-Key checks) after the disabled
   check.
3. Validate same-origin before `on_upgrade`: require `Host` header and a
   present, valid `Origin` header whose authority matches `Host` using the same
   normalization as the proxy's `origin_matches_host` helper (make that helper
   shared in a small origin-util module or expose it as `pub(crate)`). Missing,
   malformed, or cross-origin `Origin` -> `403 Forbidden` with an explanatory
   body. No PTY is allocated before this check passes.

Use `axum::extract::ws` with `WebSocketUpgrade::on_upgrade`.

### D3: PTY session lifecycle and protocol

Use `portable-pty = "0.9.0"` (pinned in workspace dependencies) with
`native_pty_system().openpty(PtySize { rows: 24, cols: 80, .. })`, spawn
`CommandBuilder::new("bash")` through the slave, inherit the server's current
directory and environment, set `TERM=xterm-256color` (and `COLORTERM=truecolor`),
then drop the slave handle. Shell runs as the server process user; no `su`/
privilege change.

Split master into blocking reader (`try_clone_reader`) and writer
(`take_writer`), and clone a `ChildKiller` before moving the child into a
blocking wait task. Use dedicated `tokio::task::spawn_blocking` tasks:
- Reader task: read chunks (8 KiB) from the PTY master and send
  `PtyEvent::Output(Vec<u8>)` over a bounded channel; on EOF/EIO send
  `PtyEvent::ReaderDone`.
- Writer task: `blocking_recv` input bytes from a bounded channel and
  `write_all` to the PTY master.
- Wait task: `child.wait()` then send `PtyEvent::Exit(code)`.

WebSocket protocol (documented in module docs and mirrored by `terminal.js`):
- Client -> server binary frames: raw terminal input bytes (xterm `onData`
  UTF-8 encoded).
- Client -> server text frames: JSON control messages, initially
  `{"type":"resize","cols":<u16>,"rows":<u16>}`. Accept `cols`/`rows` in
  `1..=1000`; ignore invalid or unknown messages.
- Server -> client binary frames: raw PTY output bytes (no string loss).
- Server -> client text frames: JSON notices, e.g.
  `{"type":"error","message":"..."}` on PTY/spawn failure and
  `{"type":"exit","code":<i32|null>}` before close when the shell exits.

The async relay task `select!`s between PTY events and WebSocket messages,
writes client input into the input channel, calls `master.resize(...)` for
valid resize controls, forwards output frames, and sends an exit notice/close
frame when the shell exits. A short drain window after `Exit` lets final PTY
bytes flush before close. On any exit/close path: drop input sender to stop the
writer task, kill the shell via the cloned killer if still running, drop the
master to hang up foreground jobs, and allow the wait task to reap the child.
Errors before upgrade (PTY/openpty/spawn) after upgrade are sent as JSON error
notice then close. Limit resize dimensions to avoid pathological allocations;
no artificial output buffer cap beyond bounded backpressure (bounded channel
size, relay awaits sends) so output stays lossless.

### D4: Vendored terminal assets and static routes

Vendor `@xterm/xterm@6.0.0` (`lib/xterm.js`, `css/xterm.css`, `LICENSE`) and
`@xterm/addon-fit@0.11.0` (`lib/addon-fit.js`, `LICENSE`/package license notice)
under `crates/server/assets/terminal/`. The UMD builds expose global `Terminal`
and `FitAddon`; no bundler or npm runtime is needed.

Serve them from explicit Axum routes compiled into the binary via
`include_str!`/`include_bytes!`:
- `GET /assets/terminal/xterm.js` -> `application/javascript; charset=utf-8`
- `GET /assets/terminal/addon-fit.js` -> `application/javascript; charset=utf-8`
- `GET /assets/terminal/xterm.css` -> `text/css; charset=utf-8`
- `GET /assets/terminal/terminal.js` -> `application/javascript; charset=utf-8`
- `GET /assets/terminal/terminal.css` -> `text/css; charset=utf-8`

Routes are claimed before the proxy fallback and work in static-musl builds
without copying assets separately from the binary (the existing board CSS is
already `include_str!`d in the shell). Content-Type headers are set explicitly.
Only allowlisted filenames are served (explicit routes or match).

`terminal.js` loads xterm scripts/CSS on demand (dynamic `<script>`/`<link>`
elements pointing at the same-origin `/assets/terminal/*` URLs), so pages do
not pay the xterm download unless the operator opens the terminal. No external
CDN/network requests.

### D5: Board DTO and UI integration

Add `terminal_enabled: bool` (serde default `false`) to `BoardData`; set it from
`AppServices.terminal_enabled` in `AppServices::board()`. Board JSON and SSR
data both carry the gate; old payloads remain compatible.

`App` reads the initial `BoardData` from context and passes
`initial.terminal_enabled` to a terminal UI component rendered in the topbar
(and its panel markup), owned by `@designer`: accessible toggle button with
`aria-expanded`/`aria-controls`, a dismissible panel/dialog with focus
management, status/error area, terminal mount element, and CSS using board
theme tokens for light/dark. Markup is server-rendered; `terminal.js` handles
open/close, xterm mount, fit via `FitAddon` + `ResizeObserver`, WebSocket
connect on `ws(s)://<location.host>/api/terminal`, binary input/output,
resize control messages, xterm theme derived from computed CSS custom
properties of the active theme, status/error/exit rendering, Escape/close
teardown, and xterm disposal. If JavaScript/hydration fails, no broken
terminal is shown. UI only exists when `terminal_enabled` is true.

Accessibility: focus moves into the terminal on open and returns to the toggle
on close; Escape closes the panel; buttons have discernible names; panel uses
`role="dialog"`/`aria-modal` or an equivalent labeled region consistent with
board conventions; terminal area has an accessible label; status changes use
`aria-live="polite"`.

### D6: Testing and verification

- `unicron-config`: unit tests for `terminal_enabled` accepted true/false/
  empty/invalid values (using `StaticEnv`).
- `unicron-server` unit tests: env/config gate, origin matching, protocol
  validation, asset routes/content types, `BoardData.terminal_enabled`.
- Integration test `crates/server/tests/terminal.rs` builds the real router
  with an in-memory `AppServices` and binds an ephemeral listener:
  - disabled endpoint refuses without spawning (assert response status/body),
  - missing/cross-origin `Origin` refused (403) and no shell starts,
  - same-origin WS upgrade with `UNICRON_TERMINAL`-equivalent enabled services
    echoes a command (`printf`/`echo`/`pwd`/env check), receives binary output,
    handles resize control, and exits/closes cleanly with child reaped,
  - spawn failure path using an injected/parametrized shell binary? (or a
    dedicated unit around session setup with a nonexistent binary) surfaces an
    error JSON notice and closes.
  - Use `tokio-tungstenite` (already a dev dependency of the server/workspace)
    to connect with explicit `Origin`/`Host` headers.
- Playwright E2E in `e2e/tests/board.spec.ts` (or a new `terminal.spec.ts`):
  launch with terminal enabled (dev server env `UNICRON_TERMINAL=1`; verify
  global-setup supports forwarding env), open toggle, wait for prompt/output,
  type a unique `echo` command and assert output, close panel, and assert
  disabled page hides the terminal control when terminal is off. Also test
  Escape close and theme token contrast/visibility.
- `cargo fmt --check`, workspace clippy `-D warnings`, hydrate clippy target
  wasm32, `cargo test --workspace`, OpenSpec strict validation, and relevant
  Playwright suite run before archive/PR.

## Risks / Trade-offs

- **Arbitrary command execution**: opt-in shell runs with the Unicron process
  identity and environment (including DB/OpenCode credentials). Default-off and
  loopback bind limit exposure; `README.md` and startup warning make the risk
  explicit. No auth in v0; do not enable on untrusted networks.
- **Unstated origin behind reverse proxies**: `Origin` vs `Host` matching follows
  the same rule as the existing proxy; deployments terminating TLS/proxy in
  front of the dashboard may need proper `Host` forwarding. Direct public
  exposure remains out of scope.
- **PTY child cleanup**: blocking reader/write/waiter tasks and cloned killer
  must be carefully dropped/awaited; tests cover close-before-exit and normal
  exit. Closing the master hangs up foreground process groups; detached
  `nohup`/daemon children are outside the session contract.
- **Docker image size**: vendored xterm JS/CSS adds ~500 KiB to the binary and
  is served only when opened; acceptable for a single-user control plane.
- **xterm v6 UMD globals**: pin exact versions (6.0.0 / 0.11.0) and keep local
  copies in-repo so upstream API/bundle drift cannot break builds or offline
  use.
- **WASM/SSR coupling**: BoardData field addition is serde-defaulted; UI
  component must compile in both SSR and hydrate builds (hydrate functions
  guarded with `cfg(feature = "hydrate")` or plain DOM/JS bridge).
