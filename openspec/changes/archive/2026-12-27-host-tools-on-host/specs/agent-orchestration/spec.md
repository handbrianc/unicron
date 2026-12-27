# agent-orchestration

## ADDED Requirements

### Requirement: Host-tool-missing verdict requests host installation

The verdict protocol SHALL recognize `unicron-verdict: host-tool-missing: <tool>`.
Task prompts SHALL direct agents to run host commands through the host bridge
and to report this verdict instead of falling back or marking a failure when a
required host tool is missing.

#### Scenario: Agent reports missing host tool

- **WHEN** a role agent's final assistant message ends with `unicron-verdict: host-tool-missing: zip`
- **THEN** the runner does not advance the ticket or record a generic failed step; it resolves the host tool install request

### Requirement: Host install retries same status or blocks for approval

On a `host-tool-missing` verdict the runner SHALL ask the host tool provisioner
to ensure the tool is installed. When the host installs it without human
intervention or it is already present, the runner SHALL persist a non-failing
host-tool outcome and republish the same status trigger so the role retries.
When approval or sudo credentials are required, the runner SHALL escalate the
ticket to `blocked` with case `host_tool_installation`, prior status preserved,
reason naming the tool and install command, and typed install request on the
block. A provisioner error or absent host tool backend SHALL follow failed-step
handling.

#### Scenario: Automatic host install retries the role

- **WHEN** the host permits non-interactive installation and the missing tool is installed
- **THEN** the ticket stays at the same status, the failure counter is unchanged, and the role trigger is republished

#### Scenario: Approval-gated install blocks the ticket

- **WHEN** the host requires sudo credentials or human approval
- **THEN** the ticket moves to blocked with case `host_tool_installation` and the pending install request displayed in blocked state

### Requirement: Board UI handles host tool installation blocks

Blocked tickets with case `host_tool_installation` SHALL render the pending
install request in the board drill-down with an approve action and optional
sudo password input, and approving SHALL resume the ticket on success or keep
it blocked with an error on failure.

#### Scenario: Blocked host tool card offers approval

- **WHEN** a ticket is blocked on `host_tool_installation`
- **THEN** its drill-down shows the tool, packages, install command, an Approve installation button, and a sudo password field when credentials may be needed
