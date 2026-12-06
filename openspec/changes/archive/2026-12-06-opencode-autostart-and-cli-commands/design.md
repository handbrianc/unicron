# Design: opencode-autostart-and-cli-commands

## Context

`unicron serve` builds `AppServices` around an `OpenCodeClient` pointed at
`config.opencode_base_url()` (default `http://localhost:4096`,
`OPENCODE_BASE_URL`/`[endpoints] opencode` override) and never checks
reachability: with no OpenCode server up, the relay subscribes into the void
and agent sessions fail later, far from the cause. `unicron init` already
probes OpenCode (non-fatal), and the config crate owns the blocking
reachability helpers (`check_opencode`) plus process spawning
(`git ls-remote`), so the natural home for "make sure it is up" is there.

The CLI commands are stubs in `src/main.rs` referencing baseline tasks 7.1 /
7.2. The server side of everything they need already exists and is
spec-covered: `POST /api/tickets` (`create_ticket` derives
`proposed` vs `idea` from the linked change's proposal on disk),
`GET /api/board` (`TicketSummary` carries status, change id, and blocked
info), and the board data the `status` TODO waits for ("once the server owns
board data" — it does now).

## Goals

- `unicron serve` on a fresh machine "just works": one command brings up the
  dashboard and its OpenCode dependency.
- The CLI commands read the same board a human sees, over the running
  instance's HTTP API — one source of truth, no second write path.

## Decisions

### D1 — `unicron_config::ensure_opencode` owns the spawn-and-wait

New module `crates/config/src/opencode.rs` (the reachability module keeps
probing; spawning is a different concern). Behavior:

- Probe `check_opencode(base_url)` first. Answer of any HTTP status = an
  OpenCode server is already there → `AlreadyRunning`, no spawn. This is
  what makes Compose work unchanged: the app container talks to the host's
  OpenCode, which is reachable, so nothing is spawned inside the container.
- Otherwise spawn — local endpoints only (the loopback names, plus the
  unspecified address `0.0.0.0`/`::`, which is how a container binds every
  interface so a published port reaches the spawned server):
  `opencode serve --hostname <host> --port <port>`, host and port parsed
  from the configured URL (default port 4096; the load path normalizes
  portless URLs first, so the spawn and every HTTP client dial the same
  address). stdio inherited (OpenCode's startup banner and errors land in
  unicron's terminal), same process group (Ctrl-C reaches both; a
  `SIGKILL`ed unicron orphans the child — accepted for v0, noted in the
  proposal). `serve` keeps ownership of the child: when the stack fails to
  start, it stops and reaps it — an orphan would hold the port with a
  password nobody can retrieve.
- Poll every 250 ms until the answer (default 15 s). If the child exits
  first, stop early and report — most likely a port conflict; the reason
  says so.
- Outcomes:

  ```rust
  pub enum OpenCodeProvisioned {
      AlreadyRunning,
      Spawned { pid: u32, base_url: String },
      Disabled,
      Unavailable { reason: String },
  }
  ```

- Env knobs, read once by the public `ensure_opencode(base_url)` and passed
  into a testable `ensure_opencode_with(base_url, autostart, bin, wait)`:
  - `UNICRON_OPENCODE_AUTOSTART` — `0/false/no/off` (case-insensitive)
    disables; unset or anything else enables. `Disabled` → serve proceeds
    silently (the operator opted out).
  - `UNICRON_OPENCODE_BIN` — binary name or path; default `opencode`.
- Blocking throughout (std Command + ureq), matching the module's style;
  `serve()` wraps the call in `tokio::task::spawn_blocking` so the async
  runtime never blocks.

### D2 — `serve()` calls it before the stack starts

In `crates/server/src/serve.rs::serve`, after the bind warning and before
services are constructed — the real stack's runners subscribe to OpenCode
immediately, so OpenCode must be up first. Mapping: `AlreadyRunning` →
`opencode: <url> — already running`; `Spawned` → `opencode: <url> — started
(pid <pid>)`; `Unavailable` → `tracing::warn!` plus a printed warning that
agent sessions will fail until OpenCode is reachable. Startup is never
refused: the factory degrades gracefully without OpenCode (the stance
`init` already takes).

### D7 — Spawned OpenCode servers always run with a known password

OpenCode v2 servers answer behind HTTP basic auth: `opencode serve` uses
`OPENCODE_PASSWORD` (legacy alias `OPENCODE_SERVER_PASSWORD`) when the
environment carries one and otherwise generates a fresh random password per
start — which no client could know. So a spawned server always runs with a
password unicron controls: the environment's when present (passed through),
a generated UUIDv4 set on the child only when not. The outcome carries the
password back plus whether it was generated; `serve()` resolves the client
credentials — spawned password, else the environment's — and both stack
constructors apply the same `apply_opencode_auth` helper (username
`opencode` unless `OPENCODE_USERNAME`, basic auth only when a password
exists, so the passwordless stub keeps working). A generated password is
printed once at startup — the operator needs it to authenticate a browser
to the web UI (the board's deep links); passwords the environment chose are
never echoed. The Compose app passes `OPENCODE_PASSWORD` through from the
operator's `.env` (empty → generated + printed). An already-running server
with an unknown password is an operator setup gap: the README documents
setting `OPENCODE_PASSWORD` for it.

### D3 — CLI is a thin HTTP client over the running instance

`src/cli.rs` (new module under the bin): every command resolves the instance
URL as `http://<bind>` from `Config::load()` — the same file and
`UNICRON_BIND` the server honors; without a `unicron.toml` it falls back to
`UNICRON_BIND` / `DEFAULT_BIND` (mirroring `fallback_config`). If nothing
listens, every command fails with `cannot reach the unicron server at
<url> — run \`unicron serve\` first`. HTTP via `ureq` (sync, one-shot CLI,
already the config crate's client), JSON via `serde_json` — both added to
the workspace deps and the bin's `[dependencies]`.

- `ticket create <TITLE> [--change <ID>]` → `POST /api/tickets`
  `{"title", "change_id"}`; prints the created summary line
  (`ticket <id> — <status> (change <id>)`).
- `ticket list` → `GET /api/board`; aligned columns: id, status, title,
  change, blocked reason (last two empty when absent).
- `status` → the existing config summary unchanged, then a board section:
  ticket counts per column in `Status::ALL` order, then each blocked ticket
  as `id title — case: reason`. Server unreachable → the board section
  prints `(server not reachable — run \`unicron serve\` for board data)`
  and the command still succeeds; the config summary is local data and
  must survive a down server.

### D4 — Testing

- `unicron-config`: `ensure_opencode_with` covers the outcomes without
  process-global env races — already-running (a `std::net::TcpListener` on
  an ephemeral port as the "server"), disabled, spawn-fails-and-reports
  (`UNICRON_OPENCODE_BIN` equivalent pointed at `/bin/true`, short wait).
  The real `opencode serve` path is verified manually, not in CI.
- Bin: pure formatting tests for the list/status renderers, plus an
  in-process round-trip — `build_router(AppServices::in_memory(...))`
  served on an ephemeral port (the `crates/server/tests/api.rs` pattern)
  with the CLI helpers pointed at it, asserting create → appears in list,
  and status counts.

## Risks

- Orphaned OpenCode child after `SIGKILL` — accepted, documented.
- OpenCode v2 requiring basic auth on every serve — the initial assumption
  that loopback binds need none was wrong (caught in live verification and
  review): spawned servers always run with a password unicron controls
  (D7), generated ones printed once for the operator.
- Port already taken by a non-OpenCode process → the child exits fast and
  the reason reports it; the operator sees both banners in the terminal.
