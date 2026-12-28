# Proposal: Cross-platform host tool bridge

## Why

The host tool bridge currently works only on Linux hosts: it requires Unix
domain sockets, detects only Linux package managers (`apt-get`, `dnf`, `yum`,
`apk`, `pacman`), uses POSIX uid/`sudo` assumptions, and assumes colon-separated
POSIX PATH entries and Unix executable bits. Operators running Unicron on macOS
or Windows cannot use the host tool bridge for missing tools or host package
installation, and the server crate does not compile natively for Windows.

## What Changes

- Add an authenticated newline-delimited JSON TCP transport in addition to the
  Unix socket transport. Unix sockets remain the Linux default; `--tcp` and
  `UNICRON_HOST_TOOLS_TCP`/`UNICRON_HOST_TOOLS_TOKEN` cover macOS and Windows
  hosts (including Docker Desktop where host socket forwarding is unreliable).
  TCP refuses to start or execute requests without the configured token.
- Add macOS package managers (`brew`, `port`) and Windows managers (`winget`,
  `choco`, `scoop`) with curated tool-to-package mappings and per-manager
  install argv/elevation rules. Homebrew and Scoop install without elevation;
  Windows winget/choco are approval-gated without password piping because
  Windows elevation/UAC cannot be driven by stdin; macOS port uses `sudo`.
- Make host PATH, executable resolution, and path mapping platform-aware:
  platform PATH splitting/joining, Windows `PATHEXT` lookup with `.exe`/
  `.cmd`/`.bat` execution through `cmd.exe`, default Homebrew/MacPorts and
  Scoop/Chocolatey/WindowsApps PATH locations, and Windows absolute host paths
  in `--map` arguments.
- Gate Unix-socket-only code with `cfg(unix)` so the workspace compiles on
  Windows, adapt the CLI and Compose env for TCP/token, and document setup for
  Linux, macOS, and Windows.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `host-tool-provisioning`: cross-platform transports, platform package
  managers and elevation rules, platform-aware path/executable resolution,
  and cross-platform build/approval behavior.

## Impact

- `crates/server/src/hosttools.rs`: transport abstraction, token auth, TCP
  bridge/client, platform manager tables, Windows/macOS executable/PATH/path
  mapping, tests.
- `crates/server/src/real.rs`: backend selection through hosttools env helper.
- `src/main.rs`: `host-bridge --tcp`, token env, cross-platform `--map`
  parsing, Windows default transport.
- `docker-compose.yml`, `README.md`, `openspec/config.yaml`: TCP/token env
  and per-platform operator setup.
- No database migration or domain-model changes.
