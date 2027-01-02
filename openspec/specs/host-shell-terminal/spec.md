# host-shell-terminal Specification

## Purpose
Provide an explicitly opted-in browser terminal that runs an interactive bash
shell in the environment of the Unicron server itself, while keeping the
capability off by default and defended against cross-origin browser access.

## Requirements

### Requirement: Terminal endpoint provides an interactive bash PTY in the Unicron server environment

When enabled, the terminal endpoint SHALL allocate a pseudo-terminal and run
`bash` interactively as the Unicron server process user, inheriting the
server's working directory and environment, with a terminal type suitable for
interactive terminal emulation. Browser input SHALL reach the shell over the
same-origin WebSocket, and raw shell output SHALL reach the browser without
lossy text conversion. The browser SHALL be able to report terminal dimensions
and resize the PTY; valid column/row sizes SHALL update the PTY and invalid
sizes SHALL be ignored. Closing the browser connection SHALL terminate the
shell process and release its PTY and child resources. A shell spawn failure
SHALL report an error to the browser and close the connection without leaving a
running shell.

#### Scenario: Interactive shell runs commands
- **WHEN** a same-origin browser connects to the terminal endpoint and enters a shell command such as `printf 'hello-from-host\\n'`
- **THEN** the command executes as the Unicron server user in the server environment and its output appears in the browser terminal

#### Scenario: Terminal starts in the server working directory and environment
- **WHEN** a user opens a host terminal
- **THEN** the shell's working directory and inherited environment are those of the Unicron server process, and interactive bash startup files apply

#### Scenario: Binary output is preserved
- **WHEN** a shell command emits UTF-8 multi-byte text or raw bytes
- **THEN** the browser receives the bytes unchanged and renders them through its terminal emulator

#### Scenario: Terminal resizes
- **WHEN** the browser reports a new valid column and row size, for example after resizing the panel
- **THEN** the PTY window size updates and full-screen or line-editing programs observe the new dimensions; invalid sizes do not resize the PTY

#### Scenario: Closing the browser terminal terminates the shell
- **WHEN** the WebSocket connection closes, the terminal panel is closed, or the page navigates away
- **THEN** the shell child is terminated and reaped and its PTY resources are released

#### Scenario: Shell spawn failure surfaces an error
- **WHEN** `bash` cannot be spawned or the PTY cannot be allocated
- **THEN** the browser receives an error message rather than a silent dead terminal, and the connection closes cleanly

### Requirement: Host terminal WebSocket enforces same-origin browser access and warns on exposure

The terminal WebSocket upgrade SHALL require a browser `Origin` header that is
same-origin with the request's `Host` authority; a missing, invalid, or
cross-origin `Origin` SHALL be refused before allocating a PTY or spawning a
shell. When the terminal is enabled and the server binds to a non-loopback
address, startup SHALL emit a loud warning stating that anyone who can reach the
address can execute arbitrary commands as the Unicron process user. The
dashboard's terminal assets SHALL be served locally by the dashboard, not
loaded from third-party origins.

#### Scenario: Same-origin browser upgrade succeeds
- **WHEN** a browser opens the terminal WebSocket from the dashboard's own origin, including through a non-loopback host or LAN address
- **THEN** the upgrade succeeds and the PTY session starts

#### Scenario: Cross-origin WebSocket upgrade refused
- **WHEN** a page from another origin attempts a WebSocket connection to the terminal endpoint, even when a valid dashboard URL can be reached
- **THEN** the upgrade is refused and no PTY or bash process is allocated

#### Scenario: Missing or malformed Origin refused
- **WHEN** a terminal WebSocket upgrade request has no `Origin` header or an unparsable origin
- **THEN** the upgrade is refused without spawning a shell

#### Scenario: Non-loopback exposure is warned
- **WHEN** `UNICRON_TERMINAL=1` and `unicron serve` binds a non-loopback address
- **THEN** startup warns that the host terminal is reachable and grants arbitrary command execution

#### Scenario: Terminal assets load locally
- **WHEN** the terminal control is opened in a browser
- **THEN** its terminal emulator scripts and styles are served by the dashboard itself with no external network dependency

### Requirement: Dashboard provides the host terminal through its UI

The dashboard SHALL provide an accessible host terminal control when the
effective terminal setting is enabled and SHALL omit it when disabled. The
dashboard settings SHALL expose the persisted terminal opt-out control with
effective state and source, disable the control when an explicit environment
override applies, and persist changes across reloads.

#### Scenario: Open and use terminal from dashboard

- **WHEN** the terminal is effectively enabled and the operator opens the dashboard control
- **THEN** the terminal panel opens and accepts interactive shell input

#### Scenario: Panel dismissal closes session

- **WHEN** the operator dismisses the terminal panel
- **THEN** the active PTY shell is terminated and the panel is removed

#### Scenario: Disabled dashboard omits terminal UI

- **WHEN** the effective terminal setting is disabled
- **THEN** the dashboard omits the terminal control and panel

#### Scenario: Terminal respects dashboard appearance

- **WHEN** the dashboard theme changes while the terminal panel is open
- **THEN** the terminal panel follows the dashboard's dark or light appearance and remains readable

#### Scenario: Connection or spawn error is visible

- **WHEN** the terminal WebSocket connection fails or the shell cannot spawn
- **THEN** the panel displays a visible error message instead of silently failing

#### Scenario: Narrow viewport remains usable

- **WHEN** the dashboard is viewed on a narrow viewport with the terminal panel open
- **THEN** the terminal and controls remain usable without page overflow

#### Scenario: Terminal opt-out persists from dashboard

- **WHEN** the operator toggles the terminal opt-out setting in the dashboard without an explicit environment override
- **THEN** the setting persists in factory state, updates the effective state immediately, and survives reload

### Requirement: Host terminal access is enabled by default with explicit opt-out

The host terminal SHALL be enabled by default when `UNICRON_TERMINAL` is
unset or blank. Accepted enabling values SHALL be case-insensitive `1`, `true`,
`yes`, or `on`; accepted disabling values SHALL be case-insensitive `0`,
`false`, `no`, or `off`. Any other value SHALL refuse server startup with an
error naming `UNICRON_TERMINAL` and the accepted values. When the environment
variable is unset or blank, the persisted dashboard opt-out setting SHALL apply
and SHALL default to disabled opt-out, leaving the terminal enabled. An explicit
environment value SHALL take precedence over the persisted setting. When the
effective setting is disabled, the dashboard SHALL NOT present a host terminal
control, and the terminal endpoint SHALL refuse requests without opening a shell
or upgrading a WebSocket.

#### Scenario: Unset or blank variable enables terminal by default

- **WHEN** `unicron serve` starts without `UNICRON_TERMINAL` or with a blank value and the persisted opt-out is absent
- **THEN** the dashboard makes the host terminal control available and the terminal endpoint accepts a valid same-origin upgrade

#### Scenario: Explicit opt-out disables the terminal

- **WHEN** `UNICRON_TERMINAL=0` (or another accepted disabling value) is set
- **THEN** the dashboard shows no host terminal control and the terminal endpoint refuses without spawning bash

#### Scenario: Invalid opt-in value refuses startup

- **WHEN** `UNICRON_TERMINAL` is set to an unrecognized value such as `maybe`
- **THEN** startup fails with an error naming `UNICRON_TERMINAL` and its accepted values

#### Scenario: Persisted UI opt-out disables terminal immediately

- **WHEN** the operator enables the persisted terminal opt-out in the dashboard and no explicit environment override forces it on
- **THEN** the dashboard removes the terminal control and terminal endpoint requests are refused without opening a shell

#### Scenario: Environment precedence overrides persisted opt-out

- **WHEN** `UNICRON_TERMINAL` is explicitly set to an enabling or disabling value while the persisted opt-out has the opposite state
- **THEN** the explicit environment value determines the effective terminal setting

#### Scenario: Disabled endpoint refuses browsers and WebSocket upgrades

- **WHEN** the effective terminal setting is disabled and a client requests the terminal endpoint
- **THEN** the server refuses the request with a clear disabled message and runs no shell process
