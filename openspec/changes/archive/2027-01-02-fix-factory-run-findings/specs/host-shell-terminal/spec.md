# host-shell-terminal delta

## REMOVED Requirements

### Requirement: Host terminal access is disabled by default and explicitly opted in

**Reason**: The terminal now defaults enabled with an explicit environment or persisted UI opt-out.
**Migration**: Leave `UNICRON_TERMINAL` unset for default-on, set it to `0`/`false`/`no`/`off` to force-disable, or use the persisted dashboard opt-out when no explicit environment override is set.

## ADDED Requirements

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

## MODIFIED Requirements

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
