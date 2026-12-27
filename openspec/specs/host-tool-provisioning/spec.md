# host-tool-provisioning Specification

## Purpose
Run Unix packaging and toolchain commands (`tar`, `zip`, `unzip`, `jar`, `java`,
`javac`, `mvn`, and arbitrary tools via `unicron host-exec`) on the host
machine running Unicron through a host bridge, request host package
installation for missing tools, and block for operator approval with a
request-scoped sudo credential input when installation needs human
intervention.

## Requirements

### Requirement: Host commands execute on the host running Unicron

Unicron SHALL expose a host tool bridge that resolves and executes commands in
the host environment rather than inside the Unicron runtime image. Common
packaging and toolchain commands (`tar`, `zip`, `unzip`, `jar`, `java`,
`javac`, `mvn`) SHALL be available on PATH through `unicron host-exec`, and any
other host command SHALL be runnable through `unicron host-exec <tool> [args...]`.
Arguments SHALL be executed as argv without a shell; relative paths SHALL
resolve in the project directory mapped to the host path.

#### Scenario: Host tool runs with host PATH

- **WHEN** an agent invokes `tar` through the PATH shim or `unicron host-exec tar …` while the host has `tar`
- **THEN** the command executes on the host, its stdout/stderr and exit status are returned verbatim, and files are written through the mapped project directory

#### Scenario: Disabled or unreachable bridge fails clearly

- **WHEN** `unicron host-exec` runs without a configured or reachable host bridge
- **THEN** it exits non-zero with a message naming the missing socket/bridge and does not install tools in the container

### Requirement: Missing host tools produce an install plan

When a requested host tool is absent, the bridge SHALL detect the host package
manager, map the tool to package names, and return an install plan containing
the manager, packages, install command, whether sudo is required, and whether
human approval is required. The client SHALL print a clear
`UNICRON_HOST_TOOL_MISSING: <tool>` marker and exit 127.

#### Scenario: Missing zip requests package install

- **WHEN** the host lacks `zip` and `unicron host-exec zip …` runs
- **THEN** it exits 127, prints `UNICRON_HOST_TOOL_MISSING: zip`, and the bridge plan names the detected package manager and `zip` package

#### Scenario: Tool names are validated

- **WHEN** a probe, run, or install request names a tool outside the allowed identifier characters or with a path separator
- **THEN** the bridge refuses the request without executing anything

### Requirement: Host installation is approval-gated when needed

The bridge SHALL install a missing tool automatically only when the host
allows it without human intervention (root or passwordless sudo). When sudo
requires authentication or approval, Unicron SHALL move the ticket to
`blocked` with case `host_tool_installation`, the reason, and the typed install
request. If installation cannot be performed without human intervention,
automatic handling SHALL stop and wait for explicit approval.

#### Scenario: Passwordless host installs automatically

- **WHEN** an agent reports `unicron-verdict: host-tool-missing: zip` and the host permits non-interactive installation
- **THEN** Unicron installs the mapped package on the host and retries the same role step without blocking or counting a failure

#### Scenario: Password-protected sudo blocks for approval

- **WHEN** an agent reports a missing host tool and installation needs sudo credentials or approval
- **THEN** the ticket enters `blocked` with escalation case `host_tool_installation`, a reason naming the tool and install command, and the typed install request attached to the block

### Requirement: UI approves installation and accepts sudo credentials

The blocked-ticket UI SHALL show the pending host tool install request, offer an
Approve installation action, and provide an optional sudo-password input when
credentials are needed. Submitting SHALL invoke the approval endpoint; the
password SHALL be used only to pipe `sudo -S` for that installation and SHALL
NOT be persisted, logged, or returned. On success the ticket SHALL resume to
its prior status and retrigger that status's role; on failure it SHALL remain
blocked and report the failure.

#### Scenario: Operator approves with sudo password

- **WHEN** the operator enters the sudo password and clicks Approve installation for a blocked ticket
- **THEN** the host bridge installs the mapped package using stdin-piped sudo, the ticket leaves `blocked`, returns to its prior status, and the role retries

#### Scenario: Wrong or missing sudo password

- **WHEN** installation fails because sudo authentication is missing or rejected
- **THEN** the ticket remains blocked with the install request and the UI shows the failure message without storing the attempted password

### Requirement: Host tool actions are audited without secrets

Host tool missing reports, automatic installs, blocked install requests,
approvals, and resumes SHALL appear in the ticket's event history with the tool
and install command, and no sudo credential value SHALL appear in ticket state,
events, logs, transcripts, or API responses.

#### Scenario: Audit trail records install resolution

- **WHEN** a blocked host tool installation is approved and succeeds
- **THEN** the ticket records the escalation resolution and resumed status, and the credential is absent from all persisted state
