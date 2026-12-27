# Proposal: Run host Unix tools with approval-gated installation

## Why

Unicron's runtime image is deliberately stack-agnostic and does not bundle
project toolchains or Unix packaging utilities such as `tar`, `zip`, `jar`, or
`java`. Under Docker Compose the agents' shell runs inside that image, so
those commands are missing even though the machine hosting Unicron already has
them or can install them through its package manager. Today agents fall back
to weaker approaches or fail, and an operator has no way to approve a host
package installation from the board or supply sudo credentials when host sudo
is not passwordless.

## What Changes

- Add a host tool bridge (a `unicron host-bridge` process on the host plus a
  mounted Unix socket for Compose) that probes, runs, and installs host tools
  with the host's PATH and package manager.
- Route host commands from agent shells through `unicron host-exec` and image
  PATH shims for common host tools (`tar`, `zip`, `unzip`, `jar`, `java`,
  `javac`, `mvn`).
- Report a missing host tool as `unicron-verdict: host-tool-missing: <tool>`.
  The runner asks the host bridge for an installation plan:
  - when no approval is needed (root or passwordless sudo), Unicron installs
    the package on the host and retries the current role step;
  - when human approval or sudo credentials are required, the ticket moves to
    `blocked` with escalation case `host_tool_installation`, a reason, and the
    typed install request.
- Add a blocked-ticket UI panel that shows the tool, package manager, packages,
  and install command, an **Approve installation** action, and an optional
  sudo-password field used only for that install, never persisted or logged.
- On successful installation the ticket resumes to its prior status and the
  role step is retriggered; on failure the ticket stays blocked and the UI
  reports the error.

## Capabilities

### New Capabilities

- `host-tool-provisioning`: host-side command execution, missing-tool
  detection, install planning, approval-gated installation, sudo credential
  handling, and retry/resume behavior.

### Modified Capabilities

- `agent-orchestration`: `host-tool-missing` verdict handling, automatic host
  install with same-status retry, `host_tool_installation` escalation case,
  prompt guidance, and blocked-ticket installation approval UI.

## Impact

- `crates/core`: new escalation case, block-info install request, audit
  outcome, migration widening escalation/blocked case checks.
- `crates/orchestrator`: verdict parsing, prompt protocol/rules, host-tool
  provisioning port, runner/engine handling and tests.
- `crates/server`: host-tools bridge module and CLI, backend wiring, JSON API
  and Leptos server function, blocked DTO/UI and tests.
- `src/main.rs`, `Dockerfile`, `docker-compose.yml`, `README.md`,
  `openspec/config.yaml`: CLI subcommands, PATH shims, host socket mount,
  documentation.
- Existing tickets/projects unchanged; host bridge unavailable falls back to a
  clear failure instead of attempting container tool installation.
