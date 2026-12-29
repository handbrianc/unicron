# Proposal

## Why

Under Docker Compose, project commands (`mvn`, `java`, `tar`, …) execute on
the host through a host-side `unicron host-bridge` process, but nothing starts
or restarts that process with the stack. A exited bridge leaves a stale
socket behind and every host command fails with `Connection refused` only when
an agent reaches verification. The stack needs a cross-platform operator entry
point that guarantees the bridge is running before the containers start.

## What Changes

- Add `unicron up [args...]`: a host-side wrapper around `docker compose up`
  that resolves the same bridge endpoint, path map, and token settings as
  Compose (process environment over `.env` over defaults), reuses a reachable
  bridge, or launches a detached `unicron host-bridge` and waits for it to
  answer a real bridge probe before invoking `docker compose up` with the
  forwarded arguments and exit code.
- Support Unix-socket mode on Unix hosts and authenticated TCP mode across
  platforms (required on Windows, recommended on macOS/Docker Desktop), with
  detached process creation per platform, a bridge log/PID in the host tools
  directory, and actionable failure messages when the bridge cannot start.
- Warn at server startup when a configured external host bridge is
  unreachable instead of letting agents discover it only when a tool runs.
- Document the wrapper as the Compose quickstart path while retaining manual
  `unicron host-bridge` startup for non-Compose deployments.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `host-tool-provisioning`: Compose startup ensures the host bridge is
  reachable before containers start, and server startup reports an
  unreachable configured bridge.

## Impact

- `src/main.rs`, new `src/compose.rs` (`unicron up` CLI and host-side bridge
  lifecycle helpers).
- `crates/server/src/real.rs` (non-fatal startup bridge probe warning).
- `README.md`, `openspec/config.yaml` context.
- No Compose service changes and no new external dependencies: the bridge
  remains a host process because it executes host binaries and package
  managers, which containers cannot provide.
