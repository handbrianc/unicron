# Proposal: opencode-autostart-and-cli-commands

## Why

Two pieces of the operational surface are unfinished after the factory
baseline:

1. `unicron serve` requires the operator to start an OpenCode server by hand
   (a README prerequisite) before the factory can run agent sessions. When it
   is forgotten, sessions fail with connection errors that only surface later
   on the board.
2. The CLI subcommands `unicron ticket create` and `unicron ticket list` bail
   with "not yet implemented", and `unicron status` prints only the
   configuration summary. The synced `factory-configuration` spec already
   requires all three (Requirement: CLI controls the factory) — the board
   scenarios exist, the commands do not.

## What changes

- `unicron serve` ensures an OpenCode server is running before the factory
  starts: an endpoint that already answers is used as-is; otherwise unicron
  launches `opencode serve` bound to the configured host and port and waits
  (bounded) for it to answer. A missing `opencode` binary or an endpoint that
  never answers degrades to today's behavior with a loud warning — the
  factory degrades gracefully without OpenCode.
- The CLI drives a running instance over its HTTP API, resolved from the same
  configuration source the server uses (`[server] bind` / `UNICRON_BIND`):
  - `unicron ticket create "Title" [--change <id>]` → `POST /api/tickets`;
    a linked OpenSpec change lands in `proposed` (or `idea` when its proposal
    is not written yet), a raw idea in `idea` — the server-side logic exists.
  - `unicron ticket list` → `GET /api/board`, printed as a table.
  - `unicron status` appends ticket counts per column and the blocked
    tickets with their escalation reasons to the existing config summary.
- Two new environment knobs, documented in the design:
  `UNICRON_OPENCODE_AUTOSTART` (default on) and `UNICRON_OPENCODE_BIN`
  (default: `opencode` on `PATH`).

## Impact

- Affected specs: `factory-configuration` — new requirement "Serve brings up
  the OpenCode server". The CLI scenarios under "CLI controls the factory"
  already cover the commands; no spec change there.
- Affected code: `crates/config` (spawn-and-wait helper beside the existing
  reachability checks), `crates/server` (call it in `serve`), the `unicron`
  bin (CLI commands over HTTP), root `Cargo.toml` (HTTP client + JSON deps
  for the CLI), `Dockerfile` (the runtime image ships the OpenCode v2 CLI so
  `serve` can spawn it in-container), `docker-compose.yml` (`app`
  self-hosts OpenCode inside the container, bound to every interface so the
  published loopback port reaches it, instead of pointing at the host).
- Non-goals: authentication between CLI and server (loopback, v0 has none);
  autostart for non-local endpoints (unicron cannot usefully spawn OpenCode
  on a remote host); supervising or restarting a crashed OpenCode child (v0
  relies on the child sharing unicron's process group, so Ctrl-C stops both).
