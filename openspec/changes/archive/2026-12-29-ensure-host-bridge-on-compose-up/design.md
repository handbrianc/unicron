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
with the child's status, mapping signal termination on Unix to `128 + signal`.
The Docker executable defaults to `docker` and can be
overridden with `UNICRON_DOCKER_BIN` for wrappers/tests. No Compose service is
added; plain `docker compose up` keeps working for operators who manage the
bridge separately, and the docs direct Compose users to `unicron up`.

### D2 — Configuration resolution mirrors Compose

Resolve host bridge settings from the host process environment and `./.env`
in the current working directory only; Compose override files are not read for
the bridge plan (documented in README). Apply Compose precedence: a process
environment entry (including an explicitly empty one, which overrides `.env`
and then uses the default like Compose's `:-` interpolation), else a non-empty
value from `.env`, else the default. A minimal `.env` reader handles comments
(using the earliest whitespace-before-`#` marker), `export` prefixes,
single/double quotes, and Compose-style variable interpolation in unquoted and
double-quoted values (`${VAR}`, `$VAR`, defaults/alternates/required forms;
single-quoted values stay literal apart from `\'` escaping an apostrophe),
resolving references against the process environment and earlier `.env`
entries. Malformed interpolation diagnostics name the variable key but never
echo values or expressions (which may carry a token). Values remain otherwise
literal (no shell expansion beyond leading `~` for paths).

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
the wrong directory. Probe failures are classified through
`HostToolBackend::probe_detailed`: only a confirmed missing/refused endpoint
(`EndpointAbsent`) launches a replacement; authentication/protocol rejections,
timeouts, and refused non-socket paths fail with a diagnostic without touching
a live bridge or file (a Unix `ECONNREFUSED` endpoint is replaced only when
`symlink_metadata` confirms it is a socket, since bridge startup unlinks the
path). Startup is serialized per host tools directory with a cross-process
`<host-dir>/bridge.lock` file lock (`std::fs::File::lock`), and the endpoint is
re-probed after acquiring the lock before spawning. Otherwise spawn the current
executable as `host-bridge` with `--socket` or `--tcp` and repeatable `--map`:

- stdin is null; stdout/stderr append to `<host-dir>/bridge.log` (host-dir is
  the socket directory or `UNICRON_HOST_TOOLS_HOST_DIR` for TCP). The child
  PID is written to `<host-dir>/bridge.pid` for observability; freshness is
  never inferred from the PID file, only from a live probe.
- Unix: `pre_exec` calls `setsid()` so the bridge survives the wrapper and
  terminal exit.
- Windows: `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` creation flags.
- Readiness polls the probe with a bounded per-attempt timeout for a total
  deadline (15s), checking the child status each tick; every successful probe
  response is verified for matching path maps, and a mismatch or rejected
  response kills/reaps the spawned child before failing (a child that exited
  after losing a bind race to a compatible endpoint is reported as reused).
  Early exit or timeout kills the spawned child (if still running) and returns
  an error naming the endpoint and log path before Compose is invoked. The
  token is not logged.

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

- Concurrent `unicron up` invocations are serialized by the startup lock and
  re-probe under it, so compatible concurrent calls share one listener;
  readiness still verifies path maps and cleans up the spawned child on a
  mismatch or rejected response. A separately launched manual bridge can still
  race if it does not take the lock.
- `unicron up` reads bridge settings only from the host environment and
  `./.env` (Compose's default project file), not service environment settings
  in Compose override files. Custom env-file/override locations remain usable
  by exporting the variables or running `docker compose` with a separately
  managed bridge.
- Startup probe may add up to 2 seconds to boot when a configured TCP bridge
  is unreachable; the warning is non-fatal.

## Testing

- Unit tests in `src/compose.rs` for `.env` precedence (including
  present-but-empty process overrides, earliest comment-marker stripping,
  Compose-style interpolation with single-quoted literals, escaped
  apostrophes, and redacted diagnostics), tilde/relative path expansion, Unix
  default endpoint/map, custom and nested socket paths (rejecting mount
  escapes), TCP bind derivation/port matching and token
  requirement/whitespace rejection, named-volume map skipping, path-map
  mismatch reuse refusal, signal exit-status mapping, and Windows/missing TCP
  error behavior via platform-neutral resolver helpers with Unix-only tests
  gated on `cfg(unix)`.
- Unix integration tests in `tests/compose_up.rs`: run `unicron up -d` against
  a fake `docker` script via `UNICRON_DOCKER_BIN`, assert the script receives
  `compose up -d`, the detached bridge answers `unicron host-exec`, bridge
  log/PID/lock exist, a second `unicron up` reuses the same bridge PID,
  concurrent `unicron up` calls start exactly one bridge, a changed project
  path fails before Compose with a restart instruction, a live bridge rejecting
  the configured token is not replaced (same PID, no Compose run), and a
  failing fake Docker exit status is preserved; cleans up the bridge process.
- Server probe/warning tests in `crates/server/src/real.rs` and bridge probe
  classification/compatibility tests in `hosttools` (including missing/stale
  socket vs non-socket file).
- Workspace tests (`cargo test --workspace`), fmt, clippy, OpenSpec
  validation.
