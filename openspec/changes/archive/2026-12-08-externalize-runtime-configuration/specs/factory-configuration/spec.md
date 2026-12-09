# Spec Delta

## ADDED Requirements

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
