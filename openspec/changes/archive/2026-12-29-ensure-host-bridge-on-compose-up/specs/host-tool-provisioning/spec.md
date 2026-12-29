## ADDED Requirements

### Requirement: Compose stack start ensures the host bridge is reachable

`unicron up` SHALL act as the host-side start path for the Compose stack:
before starting containers it SHALL verify the configured host tool bridge
answers a bridge protocol probe and reports a host path map compatible with
the resolved Compose mapping, and when the endpoint is confirmed missing or
refused SHALL launch `unicron host-bridge` as a detached host process with the
matching transport, path map, and authentication token, then wait until the
bridge answers before invoking `docker compose up`. A refused Unix endpoint
SHALL be replaced only when it is a Unix socket; a non-socket file at that
path SHALL be reported and left untouched. Startup SHALL be serialized per host
tools directory with a cross-process lock and re-probed after lock acquisition
before spawning. A reachable bridge whose reported path map differs from the
resolved mapping, or that does not report maps, SHALL be refused with a
restart instruction instead of reused. Probe failures classified as
authentication or protocol errors, or timeouts, SHALL be reported without
replacing a live or unresponsive endpoint. During readiness polling after
launch, each successful probe response SHALL also be verified for matching
path maps, and a mismatched or rejected response SHALL clean up the spawned
child before failing. `unicron up` SHALL forward its trailing arguments to
`docker compose up` and preserve the Compose command's exit status, mapping
signal termination on Unix to `128 + signal`.

#### Scenario: Bridge missing is started before Compose starts containers

- **WHEN** `unicron up -d` runs on a host where the configured bridge socket or TCP address is not answering
- **THEN** a detached `unicron host-bridge` process is started for the configured endpoint and path map, the command waits for a real probe response, and only then invokes `docker compose up -d`

#### Scenario: Reachable bridge is reused

- **WHEN** `unicron up -d` runs and the configured bridge already answers a probe and reports the same path map
- **THEN** no second bridge process is started and `docker compose up -d` runs with the forwarded arguments

#### Scenario: Reachable bridge has incompatible path map

- **WHEN** `unicron up` reaches a running bridge whose reported path map differs from the resolved Compose mapping, or that predates map reporting
- **THEN** `unicron up` exits non-zero with an instruction to restart the bridge naming the expected and actual maps, and does not invoke `docker compose up`

#### Scenario: Live bridge rejecting authentication is not replaced

- **WHEN** `unicron up` probes a live bridge whose token does not match the configured token
- **THEN** it exits non-zero reporting the authentication failure, leaves the live bridge and its PID/socket untouched, and does not invoke `docker compose up`

#### Scenario: Readiness probe rejects a bridge with mismatched maps

- **WHEN** a launched child loses a bind race and the readiness probe answers from a bridge reporting different path maps
- **THEN** `unicron up` kills and reaps its spawned child, exits non-zero naming the path-map mismatch, and does not invoke `docker compose up`

#### Scenario: Concurrent startup shares one listener

- **WHEN** two `unicron up` commands run concurrently against an absent endpoint
- **THEN** the cross-process startup lock serializes them, one starts the bridge, the other reuses it, and only one bridge process is started

#### Scenario: Non-socket Unix endpoint file is not deleted

- **WHEN** the Unix endpoint path is an existing regular file and connecting is refused
- **THEN** `unicron up` exits non-zero without spawning a bridge, deleting the file, or invoking `docker compose up`

#### Scenario: Signal termination preserves Docker status

- **WHEN** `docker compose up` terminates due to signal 15 on Unix
- **THEN** `unicron up` exits with status 143

#### Scenario: Bridge cannot become ready

- **WHEN** the launched bridge exits early, fails to bind, or does not answer within the readiness deadline
- **THEN** `unicron up` exits non-zero with an actionable error naming the endpoint and bridge log path, and does not invoke `docker compose up`

### Requirement: Compose bridge startup uses Compose configuration on every platform

`unicron up` SHALL resolve host bridge settings from the host process
environment and working directory `.env` only (not Compose override files),
with Compose precedence (process environment over `.env` over defaults), where
a process variable that is present but empty overrides `.env` and then falls
back to the default as Compose's `:-` interpolation does, and unquoted or
double-quoted `.env` values SHALL expand variable references (`${VAR}`,
`$VAR`, and default forms) like Compose while single-quoted values stay
literal with `\'` escaping an apostrophe; malformed interpolation diagnostics
SHALL name the variable key without echoing values or tokens:
`UNICRON_PROJECTS_ROOT` mapped from
`UNICRON_PROJECTS_HOST_PATH`, Unix socket mode from
`UNICRON_HOST_TOOLS_HOST_DIR`/`UNICRON_HOST_TOOLS_SOCKET` on Unix preserving
subdirectories relative to the mounted `/run/unicron-host-tools` directory and
refusing escaping paths unless `UNICRON_HOST_TOOLS_HOST_SOCKET` is set, and
authenticated TCP mode when `UNICRON_HOST_TOOLS_TCP` is non-empty with a
non-empty `UNICRON_HOST_TOOLS_TOKEN` containing no leading or trailing
whitespace and a host bind address (`UNICRON_HOST_BRIDGE_TCP` or loopback on
the configured port) whose port matches the container-facing TCP port.
Detached launching SHALL work on Unix and Windows, and Windows SHALL refuse a
missing TCP configuration with an actionable error rather than attempting Unix
sockets.

#### Scenario: Linux Unix-socket default

- **WHEN** `unicron up` runs on Linux with no host-tools variables set in `.env` or the environment
- **THEN** the bridge starts on `~/.local/share/unicron-host-tools/bridge.sock` with `/projects` mapped to `~/project`

#### Scenario: Nested container socket path is preserved

- **WHEN** `UNICRON_HOST_TOOLS_SOCKET=/run/unicron-host-tools/nested/bridge.sock`
- **THEN** the host bridge starts on `<UNICRON_HOST_TOOLS_HOST_DIR>/nested/bridge.sock`

#### Scenario: Socket outside the mount requires an explicit host path

- **WHEN** `UNICRON_HOST_TOOLS_SOCKET` is outside `/run/unicron-host-tools` or escapes it with `..` and `UNICRON_HOST_TOOLS_HOST_SOCKET` is not set
- **THEN** `unicron up` exits non-zero naming `UNICRON_HOST_TOOLS_SOCKET` before starting containers

#### Scenario: Empty process variable overrides .env

- **WHEN** a host-tools variable is present but empty in the process environment while `.env` sets a non-empty value
- **THEN** `unicron up` uses the Compose default instead of the `.env` value, matching the container's environment

#### Scenario: Dotenv variable references match Compose interpolation

- **WHEN** `.env` defines `BRIDGE_SECRET=secret`, `UNICRON_HOST_TOOLS_TOKEN=${BRIDGE_SECRET}`, and single-quoted values containing `${BRIDGE_SECRET}` and an escaped apostrophe
- **THEN** the bridge and readiness probe use `secret` for the token, the single-quoted interpolation stays literal, the escaped apostrophe is preserved, and unresolved required references fail before starting containers

#### Scenario: Malformed dotenv diagnostics do not echo secrets

- **WHEN** a `.env` value with a secret token has malformed interpolation
- **THEN** `unicron up` fails naming the variable key without echoing the value or token

#### Scenario: TCP mode on macOS and Windows

- **WHEN** `UNICRON_HOST_TOOLS_TCP=host.docker.internal:7890` and a non-empty `UNICRON_HOST_TOOLS_TOKEN` are configured
- **THEN** the bridge starts in authenticated TCP mode with the token supplied through the bridge process environment, and readiness probes that TCP endpoint with the same token

#### Scenario: TCP host bind port must match container endpoint

- **WHEN** `UNICRON_HOST_BRIDGE_TCP` names a different port from `UNICRON_HOST_TOOLS_TCP`
- **THEN** `unicron up` exits non-zero naming both ports before starting the bridge or containers

#### Scenario: Token with surrounding whitespace is refused

- **WHEN** `UNICRON_HOST_TOOLS_TOKEN` has leading or trailing whitespace
- **THEN** `unicron up` and `unicron host-bridge` exit non-zero without echoing the token

#### Scenario: Windows without TCP configuration fails clearly

- **WHEN** `unicron up` runs on Windows without `UNICRON_HOST_TOOLS_TCP` or without a token
- **THEN** it exits non-zero naming the missing variables before starting containers

### Requirement: Server startup surfaces an unreachable configured bridge

When a non-direct host tool bridge is configured through environment variables,
`unicron serve` startup SHALL probe the configured bridge with a bounded wait
and log a warning naming the configured bridge endpoint and remediation when
it is unreachable, including when the probe times out or fails authentication,
without aborting server startup.

#### Scenario: Bridge down at server startup

- **WHEN** `unicron serve` starts with `UNICRON_HOST_TOOLS_SOCKET` or `UNICRON_HOST_TOOLS_TCP` configured but the bridge does not answer
- **THEN** startup logs a warning that names the configured endpoint and says host tool commands will fail until the bridge is started, and the server continues serving the board
