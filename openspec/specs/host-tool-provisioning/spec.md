# host-tool-provisioning Specification

## Purpose
Run Unix packaging and toolchain commands (`tar`, `zip`, `unzip`, `jar`, `java`,
`javac`, `mvn`, and arbitrary tools via `unicron host-exec`) on the host
machine running Unicron through a host bridge, request host package
installation for missing tools, and block for operator approval with a
request-scoped sudo credential input when installation needs human
intervention.

## Requirements

### Requirement: Host commands execute on the host running Unicron

Unicron SHALL expose a host tool bridge that resolves and executes commands in
the host environment rather than inside the Unicron runtime image. Common
packaging and toolchain commands (`tar`, `zip`, `unzip`, `jar`, `java`,
`javac`, `mvn`) SHALL be available on PATH through `unicron host-exec`, and any
other host command SHALL be runnable through `unicron host-exec <tool> [args...]`.
Arguments SHALL be executed as argv without a shell; relative paths SHALL
resolve in the project directory mapped to the host path.

#### Scenario: Host tool runs with host PATH

- **WHEN** an agent invokes `tar` through the PATH shim or `unicron host-exec tar …` while the host has `tar`
- **THEN** the command executes on the host, its stdout/stderr and exit status are returned verbatim, and files are written through the mapped project directory

#### Scenario: Disabled or unreachable bridge fails clearly

- **WHEN** `unicron host-exec` runs without a configured or reachable host bridge
- **THEN** it exits non-zero with a message naming the missing socket/bridge and does not install tools in the container

### Requirement: Missing host tools produce an install plan

When a requested host tool is absent, the bridge SHALL detect the host package
manager, map the tool to package names, and return an install plan containing
the manager, packages, install command, whether sudo is required, and whether
human approval is required. The client SHALL print a clear
`UNICRON_HOST_TOOL_MISSING: <tool>` marker and exit 127.

#### Scenario: Missing zip requests package install

- **WHEN** the host lacks `zip` and `unicron host-exec zip …` runs
- **THEN** it exits 127, prints `UNICRON_HOST_TOOL_MISSING: zip`, and the bridge plan names the detected package manager and `zip` package

#### Scenario: Tool names are validated

- **WHEN** a probe, run, or install request names a tool outside the allowed identifier characters or with a path separator
- **THEN** the bridge refuses the request without executing anything

### Requirement: Host installation is approval-gated when needed

The bridge SHALL install a missing tool automatically only when the host
allows it without human intervention (root or passwordless sudo). When sudo
requires authentication or approval, Unicron SHALL move the ticket to
`blocked` with case `host_tool_installation`, the reason, and the typed install
request. If installation cannot be performed without human intervention,
automatic handling SHALL stop and wait for explicit approval.

#### Scenario: Passwordless host installs automatically

- **WHEN** an agent reports `unicron-verdict: host-tool-missing: zip` and the host permits non-interactive installation
- **THEN** Unicron installs the mapped package on the host and retries the same role step without blocking or counting a failure

#### Scenario: Password-protected sudo blocks for approval

- **WHEN** an agent reports a missing host tool and installation needs sudo credentials or approval
- **THEN** the ticket enters `blocked` with escalation case `host_tool_installation`, a reason naming the tool and install command, and the typed install request attached to the block

### Requirement: UI approves installation and accepts sudo credentials

The blocked-ticket UI SHALL show the pending host tool install request, offer an
Approve installation action, and provide an optional sudo-password input when
credentials are needed. Submitting SHALL invoke the approval endpoint; the
password SHALL be used only to pipe `sudo -S` for that installation and SHALL
NOT be persisted, logged, or returned. On success the ticket SHALL resume to
its prior status and retrigger that status's role; on failure it SHALL remain
blocked and report the failure.

#### Scenario: Operator approves with sudo password

- **WHEN** the operator enters the sudo password and clicks Approve installation for a blocked ticket
- **THEN** the host bridge installs the mapped package using stdin-piped sudo, the ticket leaves `blocked`, returns to its prior status, and the role retries

#### Scenario: Wrong or missing sudo password

- **WHEN** installation fails because sudo authentication is missing or rejected
- **THEN** the ticket remains blocked with the install request and the UI shows the failure message without storing the attempted password

### Requirement: Host tool actions are audited without secrets

Host tool missing reports, automatic installs, blocked install requests,
approvals, and resumes SHALL appear in the ticket's event history with the tool
and install command, and no sudo credential value SHALL appear in ticket state,
events, logs, transcripts, or API responses.

#### Scenario: Audit trail records install resolution

- **WHEN** a blocked host tool installation is approved and succeeds
- **THEN** the ticket records the escalation resolution and resumed status, and the credential is absent from all persisted state

### Requirement: Host tool bridge supports Unix and authenticated TCP transports

Unicron SHALL support a Unix-domain-socket transport on Unix hosts and an
authenticated TCP transport on Linux, macOS, and Windows hosts. The bridge
SHALL accept `unicron host-bridge --tcp <address>` and require a non-empty
`UNICRON_HOST_TOOLS_TOKEN` before starting TCP mode. Clients SHALL select TCP
when `UNICRON_HOST_TOOLS_TCP` is set, otherwise the Unix socket configured by
`UNICRON_HOST_TOOLS_SOCKET`, otherwise the in-process direct backend for
`unicron serve`; `unicron host-exec` SHALL fail clearly when no transport is
configured. Requests over TCP or a token-protected Unix socket SHALL be refused
without executing anything when the token is missing or mismatched, and the
token SHALL never be logged or returned in responses.

#### Scenario: Unix socket remains the Linux default

- **WHEN** `unicron host-bridge` runs on Linux with only a socket path and the app has `UNICRON_HOST_TOOLS_SOCKET` set
- **THEN** host commands, probes, and installs work over the Unix socket without a token

#### Scenario: TCP works on macOS and Windows hosts

- **WHEN** the bridge runs with `--tcp` and a matching `UNICRON_HOST_TOOLS_TOKEN` while the app sets `UNICRON_HOST_TOOLS_TCP` to the host address
- **THEN** probe, run, and install requests execute on the host over TCP

#### Scenario: Missing or wrong token is refused

- **WHEN** a TCP request omits the token or presents a different token
- **THEN** the bridge refuses it without running the tool or package manager, and TCP mode refuses to start without a configured token

### Requirement: Platform package managers and install plans

The host bridge SHALL detect platform package managers and produce curated
install plans: Linux package managers keep existing behavior, macOS SHALL
support Homebrew (`brew`) and MacPorts (`port`), and Windows SHALL support
`winget`, `choco`, and `scoop`. Curated mappings SHALL cover common host tools
(`tar`, `zip`, `unzip`, `gzip`, `jar`, `java`, `javac`, `mvn`, with tool name
as fallback). Homebrew and Scoop SHALL plan non-elevated installs; Windows
`winget`/`choco` SHALL be approval-gated with `sudo_required` false and no
password piping, while macOS `port` SHALL use the Unix sudo flow.

#### Scenario: macOS installs missing Java with Homebrew

- **WHEN** the host is macOS with Homebrew installed and `java` is missing
- **THEN** the plan maps `java` to the `openjdk` formula, runs `brew install` without sudo, and retries automatically when no approval is required

#### Scenario: Windows plans approval-gated winget install without sudo

- **WHEN** the host is Windows with `winget` installed and `mvn` is missing
- **THEN** the plan names the `Apache.Maven` winget package, sets `requires_approval` true, sets `sudo_required` false, and approval runs `winget` directly without a password

#### Scenario: Windows Scoop installs per user

- **WHEN** the host is Windows with Scoop installed and a missing tool has a curated Scoop package
- **THEN** the plan can install without elevation and without a sudo password

### Requirement: Platform-aware host executable and path resolution

The host operator SHALL resolve PATH and executables using platform rules:
Unix executable permission checks on Unix; Windows `PATHEXT` extension lookup
(with `.exe`, `.cmd`, `.bat` support and `.cmd`/`.bat` execution through
`cmd.exe`) on Windows. PATH entries SHALL be split/joined with the platform
separator, and common platform tool locations (Homebrew/MacPorts on macOS,
Scoop/Chocolatey/WindowsApps on Windows) SHALL be included when not already on
PATH. `--map` SHALL accept a POSIX container prefix and either a POSIX or
Windows absolute host path (drive letter or UNC), mapping container working
directories onto the host path.

#### Scenario: Windows resolves and runs native executables and shims

- **WHEN** an agent invokes a host tool on Windows whose executable is `java.exe` or a `.cmd` shim such as `mvn.cmd`
- **THEN** the bridge finds it via `PATHEXT` and executes it successfully in the mapped project directory

#### Scenario: Windows host path mapping translates container cwd

- **WHEN** `--map /projects=C:\Users\operator\project` is configured and the container cwd is `/projects/HelloWorld`
- **THEN** the bridge runs the tool with cwd `C:\Users\operator\project\HelloWorld`

### Requirement: Cross-platform build and approval compatibility

The workspace SHALL compile for Linux, macOS, and Windows targets with
Unix-socket-only code gated behind `cfg(unix)`. The blocked-ticket approval
flow SHALL remain usable on all platforms: the sudo password input SHALL appear
only when `sudo_required` is true, Windows approval SHALL submit no password,
success SHALL resume the ticket, and failure SHALL keep it blocked with the
error shown. Documentation and Compose environment SHALL explain how to
configure the Unix socket or TCP transport per platform and warn that TCP is a
plaintext shared-secret transport that must not be exposed publicly.

#### Scenario: Password field stays hidden when sudo is not required

- **WHEN** a ticket is blocked on a Windows or Homebrew install plan with `sudo_required` false
- **THEN** the drill-down offers approval without showing the sudo password field

#### Scenario: Windows approval failure stays blocked

- **WHEN** an elevation-requiring Windows install fails during approval
- **THEN** the ticket remains blocked and the UI reports the failure message

### Requirement: Compose stack start ensures the host bridge is reachable

`unicron up` SHALL act as the host-side start path for the Compose stack:
before starting containers it SHALL verify the configured host tool bridge
answers a bridge protocol probe and reports a host path map compatible with
the resolved Compose mapping, and when the endpoint is confirmed missing or
refused SHALL launch `unicron host-bridge` as a detached host process with the
matching transport, path map, and authentication token, then wait until the
bridge answers before invoking `docker compose up`. A refused Unix endpoint
SHALL be replaced only when it is a Unix socket; a non-socket file at that
path SHALL be reported and left untouched. Startup SHALL be serialized per host
tools directory with a cross-process lock and re-probed after lock acquisition
before spawning. A reachable bridge whose reported path map differs from the
resolved mapping, or that does not report maps, SHALL be refused with a
restart instruction instead of reused. Probe failures classified as
authentication or protocol errors, or timeouts, SHALL be reported without
replacing a live or unresponsive endpoint. During readiness polling after
launch, each successful probe response SHALL also be verified for matching
path maps, and a mismatched or rejected response SHALL clean up the spawned
child before failing. `unicron up` SHALL forward its trailing arguments to
`docker compose up` and preserve the Compose command's exit status, mapping
signal termination on Unix to `128 + signal`.

#### Scenario: Bridge missing is started before Compose starts containers

- **WHEN** `unicron up -d` runs on a host where the configured bridge socket or TCP address is not answering
- **THEN** a detached `unicron host-bridge` process is started for the configured endpoint and path map, the command waits for a real probe response, and only then invokes `docker compose up -d`

#### Scenario: Reachable bridge is reused

- **WHEN** `unicron up -d` runs and the configured bridge already answers a probe and reports the same path map
- **THEN** no second bridge process is started and `docker compose up -d` runs with the forwarded arguments

#### Scenario: Reachable bridge has incompatible path map

- **WHEN** `unicron up` reaches a running bridge whose reported path map differs from the resolved Compose mapping, or that predates map reporting
- **THEN** `unicron up` exits non-zero with an instruction to restart the bridge naming the expected and actual maps, and does not invoke `docker compose up`

#### Scenario: Live bridge rejecting authentication is not replaced

- **WHEN** `unicron up` probes a live bridge whose token does not match the configured token
- **THEN** it exits non-zero reporting the authentication failure, leaves the live bridge and its PID/socket untouched, and does not invoke `docker compose up`

#### Scenario: Readiness probe rejects a bridge with mismatched maps

- **WHEN** a launched child loses a bind race and the readiness probe answers from a bridge reporting different path maps
- **THEN** `unicron up` kills and reaps its spawned child, exits non-zero naming the path-map mismatch, and does not invoke `docker compose up`

#### Scenario: Concurrent startup shares one listener

- **WHEN** two `unicron up` commands run concurrently against an absent endpoint
- **THEN** the cross-process startup lock serializes them, one starts the bridge, the other reuses it, and only one bridge process is started

#### Scenario: Non-socket Unix endpoint file is not deleted

- **WHEN** the Unix endpoint path is an existing regular file and connecting is refused
- **THEN** `unicron up` exits non-zero without spawning a bridge, deleting the file, or invoking `docker compose up`

#### Scenario: Signal termination preserves Docker status

- **WHEN** `docker compose up` terminates due to signal 15 on Unix
- **THEN** `unicron up` exits with status 143

#### Scenario: Bridge cannot become ready

- **WHEN** the launched bridge exits early, fails to bind, or does not answer within the readiness deadline
- **THEN** `unicron up` exits non-zero with an actionable error naming the endpoint and bridge log path, and does not invoke `docker compose up`

### Requirement: Compose bridge startup uses Compose configuration on every platform

`unicron up` SHALL resolve host bridge settings from the host process
environment and working directory `.env` only (not Compose override files),
with Compose precedence (process environment over `.env` over defaults), where
a process variable that is present but empty overrides `.env` and then falls
back to the default as Compose's `:-` interpolation does, and unquoted or
double-quoted `.env` values SHALL expand variable references (`${VAR}`,
`$VAR`, and default forms) like Compose while single-quoted values stay
literal with `\'` escaping an apostrophe; malformed interpolation diagnostics
SHALL name the variable key without echoing values or tokens:
`UNICRON_PROJECTS_ROOT` mapped from
`UNICRON_PROJECTS_HOST_PATH`, Unix socket mode from
`UNICRON_HOST_TOOLS_HOST_DIR`/`UNICRON_HOST_TOOLS_SOCKET` on Unix preserving
subdirectories relative to the mounted `/run/unicron-host-tools` directory and
refusing escaping paths unless `UNICRON_HOST_TOOLS_HOST_SOCKET` is set, and
authenticated TCP mode when `UNICRON_HOST_TOOLS_TCP` is non-empty with a
non-empty `UNICRON_HOST_TOOLS_TOKEN` containing no leading or trailing
whitespace and a host bind address (`UNICRON_HOST_BRIDGE_TCP` or loopback on
the configured port) whose port matches the container-facing TCP port.
Detached launching SHALL work on Unix and Windows, and Windows SHALL refuse a
missing TCP configuration with an actionable error rather than attempting Unix
sockets.

#### Scenario: Linux Unix-socket default

- **WHEN** `unicron up` runs on Linux with no host-tools variables set in `.env` or the environment
- **THEN** the bridge starts on `~/.local/share/unicron-host-tools/bridge.sock` with `/projects` mapped to `~/projects`

#### Scenario: Nested container socket path is preserved

- **WHEN** `UNICRON_HOST_TOOLS_SOCKET=/run/unicron-host-tools/nested/bridge.sock`
- **THEN** the host bridge starts on `<UNICRON_HOST_TOOLS_HOST_DIR>/nested/bridge.sock`

#### Scenario: Socket outside the mount requires an explicit host path

- **WHEN** `UNICRON_HOST_TOOLS_SOCKET` is outside `/run/unicron-host-tools` or escapes it with `..` and `UNICRON_HOST_TOOLS_HOST_SOCKET` is not set
- **THEN** `unicron up` exits non-zero naming `UNICRON_HOST_TOOLS_SOCKET` before starting containers

#### Scenario: Empty process variable overrides .env

- **WHEN** a host-tools variable is present but empty in the process environment while `.env` sets a non-empty value
- **THEN** `unicron up` uses the Compose default instead of the `.env` value, matching the container's environment

#### Scenario: Dotenv variable references match Compose interpolation

- **WHEN** `.env` defines `BRIDGE_SECRET=secret`, `UNICRON_HOST_TOOLS_TOKEN=${BRIDGE_SECRET}`, and single-quoted values containing `${BRIDGE_SECRET}` and an escaped apostrophe
- **THEN** the bridge and readiness probe use `secret` for the token, the single-quoted interpolation stays literal, the escaped apostrophe is preserved, and unresolved required references fail before starting containers

#### Scenario: Malformed dotenv diagnostics do not echo secrets

- **WHEN** a `.env` value with a secret token has malformed interpolation
- **THEN** `unicron up` fails naming the variable key without echoing the value or token

#### Scenario: TCP mode on macOS and Windows

- **WHEN** `UNICRON_HOST_TOOLS_TCP=host.docker.internal:7890` and a non-empty `UNICRON_HOST_TOOLS_TOKEN` are configured
- **THEN** the bridge starts in authenticated TCP mode with the token supplied through the bridge process environment, and readiness probes that TCP endpoint with the same token

#### Scenario: TCP host bind port must match container endpoint

- **WHEN** `UNICRON_HOST_BRIDGE_TCP` names a different port from `UNICRON_HOST_TOOLS_TCP`
- **THEN** `unicron up` exits non-zero naming both ports before starting the bridge or containers

#### Scenario: Token with surrounding whitespace is refused

- **WHEN** `UNICRON_HOST_TOOLS_TOKEN` has leading or trailing whitespace
- **THEN** `unicron up` and `unicron host-bridge` exit non-zero without echoing the token

#### Scenario: Windows without TCP configuration fails clearly

- **WHEN** `unicron up` runs on Windows without `UNICRON_HOST_TOOLS_TCP` or without a token
- **THEN** it exits non-zero naming the missing variables before starting containers

### Requirement: Server startup surfaces an unreachable configured bridge

When a non-direct host tool bridge is configured through environment variables,
`unicron serve` startup SHALL probe the configured bridge with a bounded wait
and log a warning naming the configured bridge endpoint and remediation when
it is unreachable, including when the probe times out or fails authentication,
without aborting server startup.

#### Scenario: Bridge down at server startup

- **WHEN** `unicron serve` starts with `UNICRON_HOST_TOOLS_SOCKET` or `UNICRON_HOST_TOOLS_TCP` configured but the bridge does not answer
- **THEN** startup logs a warning that names the configured endpoint and says host tool commands will fail until the bridge is started, and the server continues serving the board
