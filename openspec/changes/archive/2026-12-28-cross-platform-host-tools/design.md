# Design: Cross-platform host tool bridge

## Decisions

### D1 — Transport abstraction and authenticated TCP

Keep the existing newline-delimited JSON protocol, wrapped in an envelope
`{"token": "<optional>", "request": {"op": "...", ...}}`. The bridge accepts a
request only when the configured token matches (constant-time comparison) or no
token is configured on a Unix socket. Starting TCP mode without a non-empty
`UNICRON_HOST_TOOLS_TOKEN` is refused. Tokens are never logged or included in
responses.

- Unix socket remains the default on Unix (Linux/POSIX deployments) and on
  Linux Compose bind mounts.
- TCP (`unicron host-bridge --tcp <addr>`) binds a listener on the host and
  serves the same protocol; macOS/Windows Docker Desktop set
  `UNICRON_HOST_TOOLS_TCP=host.docker.internal:<port>` plus
  `UNICRON_HOST_TOOLS_TOKEN`, and the bridge runs with the same token. Bind to
  loopback by default or a firewall-protected host interface when containers
  must reach it; the token is a shared secret over plaintext TCP, so it must
  not be exposed publicly.
- Backend selection priority: `UNICRON_HOST_TOOLS_TCP` → TCP backend;
  otherwise `UNICRON_HOST_TOOLS_SOCKET` → Unix socket backend (Unix builds);
  otherwise the in-process direct backend for `unicron serve` (and a clear
  error from `unicron host-exec`).
- Unix-socket-only code is `#[cfg(unix)]`; TCP and direct backends compile on
  all targets. On Windows, bare `host-bridge` defaults to loopback TCP.

### D2 — Platform package managers and elevation

Package manager detection checks the host PATH (including common platform
locations) for all supported managers: `brew`, `port`, `apt-get`, `dnf`, `yum`,
`apk`, `pacman`, `winget`, `choco`, `scoop`.

- Homebrew (`brew`): no `sudo`; per-user install runs automatically when a
  missing tool has a curated formula (`openjdk`, `maven`, etc.).
- MacPorts (`port`): `port -N install ...`, `sudo` when non-root and not
  passwordless.
- Linux managers keep existing behavior (root or passwordless `sudo -n`,
  otherwise approval with stdin `sudo -S` password).
- Windows `scoop`: per-user install, no elevation, auto-install.
- Windows `winget`/`choco`: approval-gated (`requires_approval = true`,
  `sudo_required = false`, reason explains elevation/UAC may be required).
  Approval runs the manager directly; no password is requested or piped. If
  elevation fails, the result is reported and the ticket remains blocked.
- When no manager is found, the plan remains approval-gated with an
  informative reason listing the supported managers.

### D3 — Platform-aware executable and path resolution

- PATH entries are split and joined with the platform list separator; extra
  PATH defaults include `~/.local/bin` (and macOS Homebrew/MacPorts dirs) on
  Unix, and Scoop/Chocolatey/WindowsApps directories on Windows.
- Executable lookup checks executable bits on Unix; on Windows it checks the
  name plus `PATHEXT` extensions (default `.COM;.EXE;.BAT;.CMD`). `.cmd`/`.bat`
  scripts are invoked through `cmd.exe /C`.
- `--map CONTAINER=HOST` requires a POSIX container prefix and accepts either
  POSIX or Windows absolute host paths (drive letters or UNC), trimming
  trailing separators while preserving roots. Container cwd suffixes are joined
  onto the mapped host prefix; relative path components remain platform-native.

### D4 — Approval UI compatibility

The blocked drill-down already renders the password field only when
`sudo_required`; Windows plans set it false, so approval submits without a
password and runs the selected manager. Unix plans keep the request-scoped
`sudo -S` flow. Failures always keep the ticket blocked with the error.

## Risks

- Plaintext TCP with a bearer token: bind loopback or a firewall-protected
  interface and rotate the token; never expose the port publicly.
- Windows package installs may still raise a UAC prompt or fail when the bridge
  runs non-interactively; this surfaces as an approval failure rather than a
  silent container install.
- macOS Docker Desktop socket bind-mount behavior varies by version; TCP is the
  supported cross-platform path for Compose there.
