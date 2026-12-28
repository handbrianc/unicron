# host-tool-provisioning

## ADDED Requirements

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
