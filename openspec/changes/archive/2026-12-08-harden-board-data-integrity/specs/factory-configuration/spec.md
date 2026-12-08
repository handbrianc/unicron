# Spec Delta

## MODIFIED Requirements

### Requirement: Serve persists board state in Postgres

When `unicron serve` starts, it SHALL run the persisted stack: board state
lives in Postgres and orchestration runs over the broker. `serve` SHALL
require a configured Postgres endpoint and broker endpoint, and SHALL refuse
to start — with an error naming the missing endpoint and where to configure
it — when either is not configured or cannot be reached. Migrations SHALL
run on boot. Concurrent writes to a ticket SHALL NOT silently overwrite one
another: a writer whose view of the ticket is stale SHALL be told so, and
the losing write SHALL NOT erase a concurrent change.

#### Scenario: Endpoints configured and reachable
- **WHEN** `unicron serve` starts with the Postgres and broker endpoints configured and both reachable
- **THEN** the server starts against them, applies the database migrations, and the board and orchestration operate on persisted state

#### Scenario: Endpoint not configured
- **WHEN** `unicron serve` starts without a configured Postgres or broker endpoint
- **THEN** it exits with an error naming the missing endpoint and its configuration surface (configuration file section or environment variable)

#### Scenario: Endpoint unreachable
- **WHEN** `unicron serve` starts and a configured endpoint cannot be reached
- **THEN** it exits with an error naming the endpoint it could not reach, and starts no server

#### Scenario: Board state survives a restart
- **WHEN** `unicron serve` is stopped and started again against the same Postgres endpoint
- **THEN** tickets, session links, and escalations from before the restart are still on the board

#### Scenario: Concurrent modification is not silently lost
- **WHEN** an agent runner finishes a step on a ticket that a human moved (for example blocked) while the step was running
- **THEN** the human's change stands, the step's outcome events are still recorded, and the ticket does not silently revert to its pre-step status
