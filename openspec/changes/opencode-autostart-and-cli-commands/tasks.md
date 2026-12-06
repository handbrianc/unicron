# Tasks: opencode-autostart-and-cli-commands

## 1. Serve brings up OpenCode

- [x] 1.1 `unicron_config` module `opencode.rs`: `ensure_opencode(base_url)` +
  `ensure_opencode_with(base_url, autostart, bin, wait, env_password)` returning
  `OpenCodeProvisioned` — probe, loopback-only `opencode serve` spawn (host
  and port from the URL, default port 4096), 250 ms poll, bounded wait
  (15 s default), early exit when the child dies; env knobs
  `UNICRON_OPENCODE_AUTOSTART` and `UNICRON_OPENCODE_BIN`; spawned servers
  always run with a password unicron controls (design D7); unit tests for
  already-running, disabled, spawn-fails, and password outcomes
- [x] 1.2 `crates/server/src/serve.rs`: call it via `spawn_blocking` before
  the stack starts; print the already-running / started lines; loud warning
  on `Unavailable`, startup never refused; both stacks get the resolved
  OpenCode credentials; verify `cargo test -p unicron-config -p unicron-server`

## 2. CLI drives the running instance

- [x] 2.1 `src/cli.rs` + `src/main.rs`: instance URL from `Config::load()`
  (`[server] bind` / `UNICRON_BIND`, fallback default) with a
  "run `unicron serve` first" error when unreachable; HTTP client (ureq +
  serde_json, workspace deps)
- [x] 2.2 `unicron ticket create <TITLE> [--change <ID>]` →
  `POST /api/tickets`; prints the created ticket summary
- [x] 2.3 `unicron ticket list` → `GET /api/board` as aligned columns
  (id, status, title, change, blocked reason)
- [x] 2.4 `unicron status` appends ticket counts per column (`Status::ALL`
  order) and blocked tickets with case + reason to the config summary;
  unreachable server → note printed, command still succeeds
- [x] 2.5 Tests: formatting (pure) and an in-process round-trip against
  `build_router` on an ephemeral port (create → visible in list; status
  counts); verify `cargo test` for the bin

## 3. Verification and docs

- [x] 3.1 `cargo fmt && cargo clippy --workspace && cargo test --workspace`
  green; live check: `unicron serve` spawned a real OpenCode v2 server on a
  clean port and the relay connected with zero 401s — with the
  environment's password and, on a clean environment, with a generated one
- [x] 3.2 README quickstart updated: `serve` brings up OpenCode itself; CLI
  `ticket`/`status` examples
- [x] 3.3 Dockerfile: the runtime image ships the OpenCode v2 CLI (latest
  release tarball, x86_64) so `serve`'s autostart can spawn it in-container
- [x] 3.4 Compose: `app` self-hosts OpenCode on its loopback
  (`OPENCODE_BASE_URL: http://localhost:4096`, port published for the
  board's deep links); a host-installed server stays available via override
