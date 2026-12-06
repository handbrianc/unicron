# factory-configuration Delta

## ADDED Requirements

### Requirement: Serve brings up the OpenCode server

When `unicron serve` starts, unicron SHALL ensure an OpenCode server is
reachable at the configured endpoint: an already-running server is used
as-is; otherwise unicron SHALL launch one bound to that endpoint and wait,
bounded, for it to answer.

#### Scenario: OpenCode already running
- **WHEN** `unicron serve` starts and the configured OpenCode endpoint answers
- **THEN** unicron connects to it and starts no additional instance

#### Scenario: OpenCode not running
- **WHEN** `unicron serve` starts and the configured OpenCode endpoint does not answer
- **THEN** unicron launches an OpenCode server instance bound to the configured endpoint and waits until it answers

#### Scenario: OpenCode cannot be started
- **WHEN** no OpenCode binary is available, or the launched instance does not answer in time
- **THEN** `unicron serve` still starts, with a loud warning that agent sessions will fail until OpenCode is reachable
