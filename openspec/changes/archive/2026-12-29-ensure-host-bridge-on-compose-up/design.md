# Design

## Context

The host tool bridge executes host-installed tools and host package managers
by design, so it cannot be a Docker Compose service: a containerized bridge
would only see container binaries and container permissions. Docker Compose
also cannot start host processes. The only cross-platform place to sequence a
host-side bridge start before `docker compose up` is a host CLI invocation,
and `unicron` already ships as a cross-platform Rust binary.

Today `unicron host-bridge` serves the Unix socket or authenticated TCP
listener and removes a stale socket on startup, but an operator must start it
manually. When it has exited, the socket remains and agents fail mid-ticket
with `Connection refused`.

## Decisions

### D1 — `unicron up [args...]` is the host-side Compose precondition

Add `Command::Up` to the CLI. It resolves a bridge plan from the same
environment Compose interpolates, ensures the bridge is reachable, then
invokes `<docker> compose up <forwarded args>` with inherited stdio and exits
with the child's status. The Docker executable defaults to `docker` and can be
overridden with `UNICRON_DOCKER_BIN` for wrappers/tests. No Compose service is
added; plain `docker compose up` keeps working for operators who manage the
bridge separately, and the docs direct Compose users to `unicron up`.

### D2 — Configuration resolution mirrors Compose

Resolve each variable with Compose precedence: a process environment entry
(including an explicitly empty one, which overrides `.env` and then uses the
default like Compose's `:-` interpolation), else a non-empty value from `.env`
in the current working directory, else the default. A minimal `.env` reader
handles comments (using the earliest whitespace-before-`#` marker), `export`
prefixes, and single/double quotes; values are literal (no shell expansion
beyond leading `~` for paths).

- Projects map: container root `UNICRON_PROJECTS_ROOT` (default `/projects`)
  mapped to host path `UNICRON_PROJECTS_HOST_PATH` (default `~/project`).
  Leading `~` expands to the host home; relative paths resolve against the
  working directory. When `UNICRON_PROJECTS_HOST_PATH=projects` selects the
  named volume, no host map is passed (host tools needing project files cannot
  work against a named volume) and a warning is printed.
- Transport: non-empty `UNICRON_HOST_TOOLS_TCP` selects authenticated TCP.
  Otherwise Unix builds use a Unix socket at
  `UNICRON_HOST_TOOLS_HOST_SOCKET` if set, else
  `<UNICRON_HOST_TOOLS_HOST_DIR>/<UNICRON_HOST_TOOLS_SOCKET path relative to /run/unicron-host-tools>`,
  preserving subdirectories and refusing paths that escape the mount (unless
  the exact host path override is set), with defaults
  `~/.local/share/unicron-host-tools` and
  `/run/unicron-host-tools/bridge.sock`. Non-Unix builds require TCP and fail
  with an actionable message otherwise.
- TCP host bind: `UNICRON_HOST_BRIDGE_TCP` when set, else loopback on the port
  from `UNICRON_HOST_TOOLS_TCP` (`127.0.0.1:<port>`), since the container
  address is normally `host.docker.internal:<port>`. The bind port MUST match
  the container-facing port so containers reach the same listener; a mismatch
  is rejected. A wildcard bind is probed through loopback.
- Token: non-empty `UNICRON_HOST_TOOLS_TOKEN`; required in TCP mode, optional
  in Unix mode (passed to the bridge when present). Leading or trailing
  whitespace is rejected without echoing the value so the daemon, probe, and
  container use identical token bytes. It is supplied to the spawned bridge
  via its process environment and is never printed.

### D3 — Detached spawn and real readiness probe

If the configured endpoint already answers a `HostRequest::Probe` over the
existing `HostToolBackend` clients and reports path maps matching the resolved
Compose map, reuse it. `HostProbe` carries an optional `path_maps` field:
new bridges report their maps, while older bridges omit it (`None`), and
clients ignore the field when talking to older peers. A mismatch, or a bridge
that does not report maps, fails with a restart instruction naming both maps
before Compose starts containers instead of silently routing host commands to
the wrong directory. Otherwise spawn the current executable as `host-bridge`
with `--socket` or `--tcp` and repeatable `--map`:

- stdin is null; stdout/stderr append to `<host-dir>/bridge.log` (host-dir is
  the socket directory or `UNICRON_HOST_TOOLS_HOST_DIR` for TCP). The child
  PID is written to `<host-dir>/bridge.pid` for observability; freshness is
  never inferred from the PID file, only from a live probe.
- Unix: `pre_exec` calls `setsid()` so the bridge survives the wrapper and
  terminal exit.
- Windows: `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` creation flags.
- Readiness polls the probe with a bounded per-attempt timeout for a total
  deadline (15s), checking the child status each tick; early exit or timeout
  kills the spawned child (if still running) and returns an error naming the
  endpoint and log path before Compose is invoked. The token is not logged.

### D4 — Server startup warning

In `real.rs`, when `hosttools::backend_from_env()` selects an external bridge
(the socket or TCP client), probe it once with a 2-second bound before serving.
An unreachable bridge logs a warning that explicitly names the configured
endpoint (derived from the environment even when the probe error itself is a
timeout or authentication failure) plus `unicron up` / `unicron host-bridge`
remediation, but never blocks startup: deployments that do not need host tools
(or start the bridge later) keep working, and the per-command failure contract
is unchanged.

## Risks / Trade-offs

- Two concurrent `unicron up` invocations can race to start a bridge; Unix
  socket creation unlinks the path, TCP bind fails for the loser. Readiness
  still succeeds for at least one live process; no persistent lock is added in
  this change.
- `unicron up` reads only `./.env` (Compose's default project file). Custom
  Compose env-file locations remain usable by exporting the variables or
  running `docker compose` with a separately managed bridge.
- Startup probe may add up to 2 seconds to boot when a configured TCP bridge
  is unreachable; the warning is non-fatal.

## Testing

- Unit tests in `src/compose.rs` for `.env` precedence (including
  present-but-empty process overrides and earliest comment-marker stripping),
  tilde/relative path expansion, Unix default endpoint/map, custom and nested
  socket paths (rejecting mount escapes), TCP bind derivation/port matching
  and token requirement/whitespace rejection, named-volume map skipping,
  path-map mismatch reuse refusal, and Windows/missing TCP error behavior via
  platform-neutral resolver helpers with Unix-only tests gated on `cfg(unix)`.
- Unix integration test in `tests/compose_up.rs`: runs `unicron up -d` against
  a fake `docker` script via `UNICRON_DOCKER_BIN`, asserts the script receives
  `compose up -d`, the detached bridge answers `unicron host-exec`, bridge
  log/PID exist, a second `unicron up` reuses the same bridge PID, a changed
  project path fails before Compose with a restart instruction, and a failing
  fake Docker exit status is preserved; cleans up the bridge process.
- Server probe/warning tests in `crates/server/src/real.rs` and bridge probe
  compatibility tests in `hosttools`.
- Workspace tests (`cargo test --workspace`), fmt, clippy, OpenSpec
  validation.
