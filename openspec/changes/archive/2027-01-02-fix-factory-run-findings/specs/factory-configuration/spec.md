# factory-configuration delta

## ADDED Requirements

### Requirement: Runtime active-ticket window is environment-configurable

The server SHALL accept the environment-only `UNICRON_ACTIVE_TICKETS` knob to
cap the number of unfinished active tickets per project. The default SHALL be
3 and accepted values SHALL be integers from 1 through 8 inclusive. Malformed,
zero, or out-of-range values SHALL refuse server startup with an error naming
`UNICRON_ACTIVE_TICKETS` and the accepted range. `done` and `blocked` tickets
SHALL NOT occupy active-window slots; `blocked` tickets SHALL NOT stall later
unfinished tickets.

#### Scenario: Default active window is three

- **WHEN** `UNICRON_ACTIVE_TICKETS` is unset and the server starts
- **THEN** the project's active window admits the first three unfinished non-blocked tickets in work order

#### Scenario: Override sets active window

- **WHEN** `UNICRON_ACTIVE_TICKETS=1` (or another value from 1 through 8) is set
- **THEN** admission, trigger publication, wake-up, manual session opening, and reconcile use that active-window size

#### Scenario: Invalid active-window value refuses startup

- **WHEN** `UNICRON_ACTIVE_TICKETS` is set to `0`, `9`, or a non-integer
- **THEN** startup fails with an error naming `UNICRON_ACTIVE_TICKETS` and its accepted range
