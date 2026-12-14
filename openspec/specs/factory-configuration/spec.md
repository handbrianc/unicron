# factory-configuration Specification

## Purpose

Factory configuration and the CLI bind a unicron instance to exactly one factory project, assign an LLM to every agent role, point at the database, broker, and OpenCode, and reference the bestpractices sidecar as the single source of agent guidance and guardrails.

## Requirements

### Requirement: One factory project per instance

A unicron instance SHALL be bound to exactly one factory project directory — the OpenSpec root it drives — fixed at configuration time.

#### Scenario: Bound instance operates on its project
- **WHEN** `unicron serve` starts with a configured project
- **THEN** all board tickets, sessions, and agents operate on that project only

#### Scenario: Unbound start is refused
- **WHEN** the server starts without a project binding
- **THEN** it exits with a setup message naming the missing configuration

### Requirement: Per-role model configuration

Configuration SHALL assign an LLM model to each agent role, and the orchestrator SHALL invoke each role with its configured model.

#### Scenario: Role override honored
- **WHEN** configuration assigns a distinct model to the reviewer role
- **THEN** reviewer sessions run with that model

#### Scenario: Role falls back to instance default
- **WHEN** a role has no model configured
- **THEN** it runs with the instance default model and the effective model is recorded on its sessions

### Requirement: CLI controls the factory

The CLI SHALL provide commands to initialize configuration, start the server, create tickets from ideas or OpenSpec changes, and report factory status.

#### Scenario: Create ticket from an OpenSpec change
- **WHEN** the user runs the ticket-create command naming an OpenSpec change
- **THEN** a linked ticket appears on the board

#### Scenario: CLI status summary
- **WHEN** the user runs the status command
- **THEN** the CLI prints ticket counts per column and the blocked tickets with their escalation reasons

### Requirement: bestpractices sidecar is the single source of guardrails

Configuration SHALL reference the bestpractices sidecar project, agent skills and tools SHALL load their guidance and guardrails from it, and unicron SHALL NOT maintain a divergent copy of that guidance.

#### Scenario: Guardrails loaded from sidecar
- **WHEN** the sidecar is configured and reachable
- **THEN** agent prompts include the sidecar's guidance and guardrails, and the configuration identifies the sidecar as their source

#### Scenario: Sidecar unreachable
- **WHEN** the configured sidecar cannot be reached at startup
- **THEN** the instance reports its configuration as incomplete and does not start agents until the sidecar is reachable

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

### Requirement: Runtime tuning is environment-configurable

Deployment-tuning values SHALL be configurable through environment
variables with safe built-in defaults, so a deployment can tune them
without a rebuild: the Postgres connection pool size
(`UNICRON_PG_MAX_CONNECTIONS`) and the role-runner poll interval
(`UNICRON_RUNNER_POLL_MS`). An unparsable value SHALL be refused at
startup with the variable named, not silently ignored.

#### Scenario: Pool size override
- **WHEN** `UNICRON_PG_MAX_CONNECTIONS=20` is set and `unicron serve` starts
- **THEN** the server's Postgres pool allows up to 20 connections

#### Scenario: Poll interval override
- **WHEN** `UNICRON_RUNNER_POLL_MS=100` is set and `unicron serve` starts
- **THEN** role runners poll for work every 100 ms

#### Scenario: Unparsable value is refused
- **WHEN** a tuning variable is set to a non-numeric value
- **THEN** startup fails with an error naming the variable and its expected format

### Requirement: Endpoint URLs are validated and unambiguous

`unicron config check` SHALL reject an endpoint URL that has no host, and
SHALL report where each configured value came from (file, environment, or
built-in default), including the project path. The OpenCode endpoint SHALL
be normalized to an explicit port on the single load path, as today. An
OpenChamber URL SHALL be validated the same way but SHALL NOT have a port
synthesized (no canonical OpenChamber port exists; the operator writes the
full URL).

#### Scenario: Authority-less URL is rejected
- **WHEN** `unicron config check` runs with `opencode = "http://"`
- **THEN** the check fails naming the endpoint and the problem

#### Scenario: OpenCode port stays normalized
- **WHEN** the OpenCode endpoint is written as `http://localhost`
- **THEN** every consumer sees `http://localhost:4096`

#### Scenario: Provenance covers the project path
- **WHEN** `unicron config check` prints its summary
- **THEN** the project path's source (file, environment, or default) is reported like the endpoints' sources are

#### Scenario: Empty environment value means unset
- **WHEN** an endpoint environment variable is set to an empty string
- **THEN** every consumer treats it as unset and falls back to the next layer

### Requirement: Instance default model is deployment-configurable

The instance default model SHALL be configurable without a rebuild: the
`UNICRON_DEFAULT_MODEL` environment variable SHALL override `[defaults].model`
in `unicron.toml`, which overrides the built-in default. An empty
`UNICRON_DEFAULT_MODEL` SHALL mean unset. The built-in default SHALL name the
factory's LiteLLM gateway model (`litellm/GLM-5.3-Flash`); an instance that
relies on the built-in default therefore requires OpenCode provider
configuration for the `litellm` provider (endpoint and credentials) for agent
sessions to succeed. The Compose deployment SHALL name a model the bundled
OpenCode server can serve without credentials — in its shipped configuration,
not in the built-in default — so the Compose stack runs agent sessions out of
the box. `unicron config check` SHALL report where the effective default model
came from (environment, file, or built-in default).

#### Scenario: Environment override beats the file
- **WHEN** `UNICRON_DEFAULT_MODEL=opencode/mimo-v2.6-flash-free` is set and `unicron.toml` configures `[defaults] model = "opencode/deepseek-v4.1-flash-free"`
- **THEN** sessions for roles without a role model run with `opencode/mimo-v2.6-flash-free`

#### Scenario: Empty environment value means unset
- **WHEN** `UNICRON_DEFAULT_MODEL` is set to an empty string
- **THEN** the instance default falls back to the file value, then the built-in default

#### Scenario: No configured model
- **WHEN** neither a role model nor an instance default model is configured in the file or environment
- **THEN** `unicron config check` and sessions use the built-in default model

#### Scenario: Built-in default names the LiteLLM gateway model
- **WHEN** an instance runs with no model configured in the file or environment
- **THEN** the effective default is `litellm/GLM-5.3-Flash`, reported by `unicron config check` as coming from the built-in default, and sessions relying on it require the `litellm` provider to be configured in OpenCode

#### Scenario: Compose preserves a configured file model
- **WHEN** `UNICRON_DEFAULT_MODEL` is unset or empty for the Compose app service
- **THEN** the file model remains effective instead of being overridden by Compose

#### Scenario: Compose stack runs the planner out of the box
- **WHEN** the Compose stack starts with no model configuration beyond what it ships
- **THEN** a created ticket's planner session runs with the baked credential-free file model instead of failing as unavailable

#### Scenario: Provenance covers the default model
- **WHEN** `unicron config check` prints its summary
- **THEN** the default model's source (environment, file, or built-in default) is reported like the endpoints' sources are
