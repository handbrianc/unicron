# host-tool-provisioning Delta

## MODIFIED Requirements

### Requirement: Missing host tools produce an install plan

When a requested host tool is absent and has a known platform package mapping,
the bridge SHALL detect the host package manager, map that executable to
curated candidate package names, and verify against the manager's package
catalog that a candidate exists and is installable before returning any plan.
Only a verified candidate SHALL become an install plan containing the manager,
packages, install command, whether sudo is required, and whether human approval
is required. A package name the manager cannot locate SHALL NOT be proposed as
a package request or install command. A package whose install would only place
a snap transitional shim or pull `snapd` on a host where snap cannot function
(for example Ubuntu's `chromium-browser`/`chromium`/`firefox` apt shims) SHALL
NOT be proposed either; the bridge SHALL use a verified alternative or manual
guidance naming the proper installation method instead. When no platform
package candidate is verified, the bridge SHALL resolve the best supported
alternative: a verified
package-manager install first (for example `cargo install` for a crate verified
through the host `cargo` catalog or `npm install -g` for a package verified
through the host `npm` registry), and other means second through honest manual
guidance naming the proper method (for example Google Chrome's official .deb).
The requested name SHALL be a single executable basename; language names,
package labels, target triples, version strings, and unsupported executables
without a known package mapping SHALL be refused with a named validation error
and manual-installation guidance instead of guessing an apt, dnf, brew, or
other package name. The client SHALL print a clear `UNICRON_HOST_TOOL_MISSING:
<tool>` marker and exit 127.

#### Scenario: Missing zip requests package install

- **WHEN** the host lacks `zip`, the detected package manager verifies `zip` exists in its catalog, and `unicron host-exec zip …` runs
- **THEN** it exits 127, prints `UNICRON_HOST_TOOL_MISSING: zip`, and the bridge plan names the detected package manager and `zip` package

#### Scenario: Nonexistent package is never proposed

- **WHEN** the host package manager cannot locate a curated candidate package
- **THEN** the bridge does not return that package in a plan or install command, and instead resolves a verified fallback method or manual-installation guidance

#### Scenario: Missing package falls back to a verified ecosystem manager

- **WHEN** no distro package exists for `wasm-bindgen` but the host has `cargo` and the crates.io catalog verifies `wasm-bindgen-cli`
- **THEN** the bridge plans `cargo install wasm-bindgen-cli` with no sudo requirement, recording why the fallback was chosen

#### Scenario: Browser package outside the repository uses official guidance

- **WHEN** the host package manager cannot locate an official `google-chrome` package
- **THEN** the bridge returns manual guidance naming the official Google Chrome .deb instead of a fabricated apt package command

#### Scenario: Snap transitional shim is never proposed

- **WHEN** an apt package candidate is only a snap transitional shim (such as Ubuntu's `chromium-browser` or `firefox`) or its installation simulation would pull `snapd`
- **THEN** the bridge rejects that candidate for a package plan and returns verified fallback or manual guidance without an apt install command

#### Scenario: Unverified candidate never becomes an install command

- **WHEN** the package catalog query fails or reports no installable candidate and no verified ecosystem fallback applies
- **THEN** probing returns manual-installation guidance with no install plan and no package command

#### Scenario: Tool names are validated

- **WHEN** a probe, run, or install request names a tool outside the allowed executable identifier characters or with a path separator
- **THEN** the bridge refuses the request without executing anything

#### Scenario: Unknown package mapping is refused

- **WHEN** a requested executable has no known package mapping for the detected
  package manager
- **THEN** the bridge returns a named unsupported-tool error with manual
  installation guidance and does not plan an install command or escalation

#### Scenario: Non-executable capability name is not a tool

- **WHEN** a request names a language or target such as `Rust` or
  `wasm32-unknown-unknown` rather than an executable on the host PATH
- **THEN** the bridge refuses the request as a non-executable capability name
  and creates no install plan

### Requirement: Host installation is approval-gated when needed

The bridge SHALL install a missing tool automatically only when the host allows
it without human intervention (root or passwordless sudo). When installation
requires authentication or approval, or when a missing executable has no
curated package mapping, Unicron SHALL move the ticket to `blocked` with case
`host_tool_installation`, a reason summarizing every identified missing tool
and requesting permission to install them on the host, and the summarized list
of missing-tool items (`host_tools`, each carrying either a typed install plan
or manual-install guidance) attached to the block. Tools already available on
the host or installed automatically SHALL be omitted from the blocked list. If
installation cannot be performed without human intervention, automatic handling
SHALL stop and wait for explicit approval.

#### Scenario: Passwordless host installs automatically

- **WHEN** an agent reports a missing host tool and the host permits non-interactive installation
- **THEN** Unicron installs the mapped package on the host and retries the same role step without blocking or counting a failure

#### Scenario: Password-protected sudo blocks for approval

- **WHEN** a missing host tool requires sudo credentials or approval
- **THEN** the ticket enters `blocked` with escalation case `host_tool_installation`, a reason naming the tool and install command and requesting permission to install on the host, and the typed install list attached to the block

#### Scenario: Multiple missing tools summarized in one block

- **WHEN** several identified missing host executables require approval or manual installation
- **THEN** the ticket enters `blocked` once with `host_tool_installation`, and the block reason and `host_tools` list summarize every unresolved executable rather than naming only one

### Requirement: UI approves installation and accepts sudo credentials

The blocked-ticket UI SHALL show the summarized list of missing host tools with
their install plans or manual guidance, offer an Approve installation action
when at least one listed tool has an install plan, and provide an optional
sudo-password input when credentials are needed by any planned installation.
Submitting SHALL invoke the approval endpoint; the password SHALL be used only
to pipe `sudo -S` for those installations and SHALL NOT be persisted, logged, or
returned. The approval endpoint SHALL install every planned tool in the list;
on full success with no remaining manual items the ticket SHALL resume to its
prior status and retrigger that status's role. On failure the ticket SHALL
remain blocked and report the failure. When manual-installation items remain,
the ticket SHALL remain blocked with the remaining manual items listed and
report the manual-installation guidance.

#### Scenario: Operator approves with sudo password

- **WHEN** the operator enters the sudo password and clicks Approve installation for a blocked ticket with planned host tool installs
- **THEN** the host bridge installs every planned package using stdin-piped sudo, the ticket leaves `blocked`, returns to its prior status, and the role retries

#### Scenario: Wrong or missing sudo password

- **WHEN** installation fails because sudo authentication is missing or rejected
- **THEN** the ticket remains blocked with the install list and the UI shows the failure message without storing the attempted password

#### Scenario: Manual-only list requests manual host action

- **WHEN** every item in the blocked host tool list lacks a curated install plan
- **THEN** the UI lists each tool with its manual guidance and does not offer an Approve installation action that would guess a package command

#### Scenario: Mixed planned and manual items keep the ticket blocked

- **WHEN** planned installs succeed but manual-installation items remain
- **THEN** the ticket stays blocked showing only the remaining manual items and their guidance

## ADDED Requirements

### Requirement: Host install requests require preflight-confirmed missing executable

A host installation request initiated from a role verdict SHALL be accepted
only when the named tool is an exact executable basename and the ticket's
canonical environment preflight or a targeted host probe confirms that
executable is absent. When the executable is already available, the provisioner
SHALL resolve the request as already available without blocking or installing.
When the request names a non-executable capability, target triple, version, or
ungrounded tool name, the runner SHALL record a failed validation naming the
executable-name and preflight rule and SHALL NOT create a
`host_tool_installation` block, package plan, or automatic install attempt.

#### Scenario: Preflight-confirmed missing executable blocks or installs normally

- **WHEN** a role reports a missing executable that the canonical preflight
  records unavailable and the host package mapping is known
- **THEN** normal passwordless auto-install or approval-gated blocking proceeds
  using that executable's plan

#### Scenario: Available executable never escalates

- **WHEN** a role reports an executable that the preflight or host probe shows
  is already available
- **THEN** the provisioner returns already-available and no host installation
  escalation or package command occurs

#### Scenario: Target triple install claim is rejected

- **WHEN** a role reports `host-tool-missing` for a Rust target triple such as
  `wasm32-unknown-unknown`
- **THEN** validation fails naming the executable-name rule, no
  `host_tool_installation` escalation is created, and no package install
  command is run

#### Scenario: Groundless install request is rejected

- **WHEN** a role reports a missing tool that the preflight does not record
  unavailable and no targeted host probe confirms missing
- **THEN** the runner records a failed validation naming the missing preflight
  evidence and does not install anything

### Requirement: Identified missing host tools are summarized in one approval block

On a validated `host-tool-missing` verdict the runner SHALL collect every
executable identified unavailable by the change's canonical environment
preflight (unavailable probed executable entries plus missing required
executables) together with the executable named by the verdict. For each
collected executable it SHALL ask the host tool provisioner to provide the
tool; executables already available or installed automatically on the host
SHALL be omitted from the block. All remaining executables that need approval
or manual action SHALL be recorded as one summarized list on the
`host_tool_installation` block (`host_tools`), with each item carrying either
the typed install plan (`tool`, package manager, packages, install command, and
approval/sudo flags) or the manual-installation guidance when no curated
package mapping exists. The block reason SHALL summarize the list and request
permission to install the tools on the host, and the evidence SHALL name each
tool with its install command or manual guidance. Language names, target
triples, version strings, and invalid executable names SHALL NOT become install
items.

#### Scenario: Multiple preflight-missing tools produce one summarized block

- **WHEN** a change preflight identifies several unavailable executable basenames and a role reports `host-tool-missing` for one of them
- **THEN** the runner produces one `host_tool_installation` block whose reason and `host_tools` list summarize every host-unresolved identified missing tool with its plan or manual guidance

#### Scenario: Host-available tools are omitted from the block

- **WHEN** a preflight-identified missing executable is already available on the host bridge or is installed automatically
- **THEN** it does not appear in the blocked list, and when no unresolved tools remain the role step retries at the same status without a failure

#### Scenario: Unmapped tools are listed with manual guidance

- **WHEN** an identified missing executable has no curated package mapping on the host
- **THEN** its block item carries manual-installation guidance and no fabricated package name or install command
