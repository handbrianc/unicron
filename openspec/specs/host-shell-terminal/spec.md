# host-shell-terminal Specification

## Purpose
Provide an explicitly opted-in browser terminal that runs an interactive bash
shell in the environment of the Unicron server itself, while keeping the
capability off by default and defended against cross-origin browser access.

## Requirements

### Requirement: Host terminal access is disabled by default and explicitly opted in

The host terminal SHALL be disabled unless the `UNICRON_TERMINAL` environment
variable explicitly enables it. Accepted enabling values SHALL be
case-insensitive `1`, `true`, `yes`, or `on`; unset, empty, `0`, `false`, `no`,
or `off` SHALL leave it disabled. Any other value SHALL refuse server startup
with an error naming `UNICRON_TERMINAL` and the accepted values. When disabled,
the dashboard SHALL NOT present a host terminal control, and the terminal
endpoint SHALL refuse requests without opening a shell or upgrading a
WebSocket.

#### Scenario: Unset variable keeps terminal disabled
- **WHEN** `unicron serve` starts without `UNICRON_TERMINAL`
- **THEN** the dashboard shows no host terminal control and a terminal endpoint request is refused without spawning bash

#### Scenario: Explicit opt-in enables the terminal
- **WHEN** `UNICRON_TERMINAL=1` (or another accepted enabling value) is set and `unicron serve` starts
- **THEN** the dashboard makes the host terminal control available and the terminal endpoint accepts a valid upgrade

#### Scenario: Invalid opt-in value refuses startup
- **WHEN** `UNICRON_TERMINAL` is set to an unrecognized value such as `maybe`
- **THEN** startup fails with an error naming `UNICRON_TERMINAL` and its accepted values

#### Scenario: Disabled endpoint refuses browsers and WebSocket upgrades
- **WHEN** `UNICRON_TERMINAL` is not enabled and a client requests the terminal endpoint
- **THEN** the server refuses the request with a clear disabled message and runs no shell process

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

When the terminal is enabled, the dashboard SHALL provide an accessible control
to open a terminal panel/dialog showing the interactive host shell. The panel
SHALL connect to the terminal endpoint, render shell output through a terminal
emulator that supports ANSI escape sequences and UTF-8, accept keyboard input,
fit/resize with its container, and show connection, error, and exit states.
The panel SHALL follow the active light/dark dashboard appearance (including
token-based colors rather than hard-coded light-only colors), be dismissible
from the keyboard and pointer, and be usable without a horizontal page
overflow on narrow viewports. When the terminal is disabled, the control and
panel SHALL NOT render.

#### Scenario: Open and use terminal from dashboard
- **WHEN** the terminal is enabled and the operator opens the terminal control, focuses the terminal, and types a command
- **THEN** the panel opens, connects to the host shell, runs the command, and displays the output in the terminal

#### Scenario: Panel dismissal closes session
- **WHEN** the operator closes the terminal panel or presses Escape while the panel is open
- **THEN** the panel hides and its WebSocket and shell session are closed

#### Scenario: Disabled dashboard omits terminal UI
- **WHEN** the dashboard renders with `UNICRON_TERMINAL` unset or disabled
- **THEN** no terminal toggle or terminal panel is present in the page

#### Scenario: Terminal respects dashboard appearance
- **WHEN** the dashboard is in light appearance and then switches to dark appearance, or vice versa
- **THEN** the terminal panel and terminal palette use readable colors appropriate to the active appearance

#### Scenario: Connection or spawn error is visible
- **WHEN** the terminal endpoint refuses the connection or fails to spawn the shell
- **THEN** the panel remains open and displays a clear error state to the operator instead of silently showing an empty terminal

#### Scenario: Narrow viewport remains usable
- **WHEN** the operator opens the terminal panel on a narrow viewport
- **THEN** the terminal panel fits the viewport without causing horizontal page overflow and remains dismissible
