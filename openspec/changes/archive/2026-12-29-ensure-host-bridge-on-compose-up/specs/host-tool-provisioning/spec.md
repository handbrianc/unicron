## ADDED Requirements

### Requirement: Compose stack start ensures the host bridge is reachable

`unicron up` SHALL act as the host-side start path for the Compose stack:
before starting containers it SHALL verify the configured host tool bridge
answers a bridge protocol probe, and when it is unreachable SHALL launch
`unicron host-bridge` as a detached host process with the matching transport,
path map, and authentication token, then wait until the bridge answers before
invoking `docker compose up`. `unicron up` SHALL forward its trailing
arguments to `docker compose up` and preserve the Compose command's exit
status.

#### Scenario: Bridge missing is started before Compose starts containers

- **WHEN** `unicron up -d` runs on a host where the configured bridge socket or TCP address is not answering
- **THEN** a detached `unicron host-bridge` process is started for the configured endpoint and path map, the command waits for a real probe response, and only then invokes `docker compose up -d`

#### Scenario: Reachable bridge is reused

- **WHEN** `unicron up -d` runs and the configured bridge already answers a probe
- **THEN** no second bridge process is started and `docker compose up -d` runs with the forwarded arguments

#### Scenario: Bridge cannot become ready

- **WHEN** the launched bridge exits early, fails to bind, or does not answer within the readiness deadline
- **THEN** `unicron up` exits non-zero with an actionable error naming the endpoint and bridge log path, and does not invoke `docker compose up`

### Requirement: Compose bridge startup uses Compose configuration on every platform

`unicron up` SHALL resolve host bridge settings with the same precedence and
variable names Compose uses (process environment over the working directory
`.env` over defaults): `UNICRON_PROJECTS_ROOT` mapped from
`UNICRON_PROJECTS_HOST_PATH`, Unix socket mode from
`UNICRON_HOST_TOOLS_HOST_DIR`/`UNICRON_HOST_TOOLS_SOCKET` on Unix, and
authenticated TCP mode when `UNICRON_HOST_TOOLS_TCP` is non-empty with a
non-empty `UNICRON_HOST_TOOLS_TOKEN` and a host bind address
(`UNICRON_HOST_BRIDGE_TCP` or loopback on the configured port). Detached
launching SHALL work on Unix and Windows, and Windows SHALL refuse a missing
TCP configuration with an actionable error rather than attempting Unix sockets.

#### Scenario: Linux Unix-socket default

- **WHEN** `unicron up` runs on Linux with no host-tools variables set in `.env` or the environment
- **THEN** the bridge starts on `~/.local/share/unicron-host-tools/bridge.sock` with `/projects` mapped to `~/project`

#### Scenario: TCP mode on macOS and Windows

- **WHEN** `UNICRON_HOST_TOOLS_TCP=host.docker.internal:7890` and a non-empty `UNICRON_HOST_TOOLS_TOKEN` are configured
- **THEN** the bridge starts in authenticated TCP mode with the token supplied through the bridge process environment, and readiness probes that TCP endpoint with the same token

#### Scenario: Windows without TCP configuration fails clearly

- **WHEN** `unicron up` runs on Windows without `UNICRON_HOST_TOOLS_TCP` or without a token
- **THEN** it exits non-zero naming the missing variables before starting containers

### Requirement: Server startup surfaces an unreachable configured bridge

When a non-direct host tool bridge is configured through environment variables,
`unicron serve` startup SHALL probe the configured bridge with a bounded wait
and log a warning naming the bridge endpoint and remediation when it is
unreachable, without aborting server startup.

#### Scenario: Bridge down at server startup

- **WHEN** `unicron serve` starts with `UNICRON_HOST_TOOLS_SOCKET` or `UNICRON_HOST_TOOLS_TCP` configured but the bridge does not answer
- **THEN** startup logs a warning that host tool commands will fail until the bridge is started, and the server continues serving the board
