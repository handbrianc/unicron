# environment-preflight Delta

## Purpose

Record a canonical probe of the project execution environment for each change
and make every role consume that evidence instead of re-deriving capabilities,
guessing package names, or requesting speculative host installations.

## ADDED Requirements

### Requirement: Canonical environment preflight is recorded for each change

A change's linked OpenSpec change directory SHALL carry
`environment-preflight.json`, recording the execution environment summary and
each probed executable with its name, availability, resolved path when
available, version or bounded probe output, exact probe command, and exit code,
plus every required executable found missing. The planner SHALL create or
update the artifact as part of verification planning by running read-only
probes in the environment where project build and test commands execute; the
probe SHALL NOT install packages or modify the project. Every planned
verification suite's command SHALL resolve to an executable with a preflight
entry, and the plan's capability evidence SHALL cite the preflight artifact.

#### Scenario: Planner records probes for planned suite executables

- **WHEN** the planner plans verification commands using host or project
  toolchains
- **THEN** `environment-preflight.json` records each command's executable
  name, path, version or probe output, probe command, and exit code

#### Scenario: Missing executable is recorded honestly

- **WHEN** a required executable is absent or its probe exits non-zero
- **THEN** the preflight record marks it unavailable with its probe command
  and observed output, and the verification plan records the matching blocker

#### Scenario: Preflight performs no installation or project mutation

- **WHEN** the preflight runs in the project execution environment
- **THEN** it only resolves executables and runs read-only version or
  capability probes; it invokes no package manager and writes no project files
  other than the preflight artifact

### Requirement: Roles consume the canonical preflight instead of re-probing

Task prompts for the gatekeeper, implementer, frontend engineer, technical
writer, verifier, and other implementation roles SHALL include the canonical
environment preflight summary and direct the role to consume it. The
gatekeeper SHALL validate or correct the verification plan against that
evidence; the gatekeeper SHALL run only targeted read-only revalidation when
the plan changed, the preflight is missing, or a recorded probe does not match
a planned command, and SHALL NOT repeat broad environment discovery. A tool
recorded available by preflight SHALL NOT trigger a host installation
escalation, and a changed environment fact SHALL update the preflight artifact
or end in a failed verdict naming the discrepancy.

#### Scenario: Gatekeeper prompt carries the preflight summary

- **WHEN** a gatekeeper task prompt is built for a proposed ticket whose
  change has a canonical preflight artifact
- **THEN** the prompt summarizes the probed environment and tools and directs
  the gatekeeper to validate the plan from that evidence instead of
  re-discovering the environment

#### Scenario: Targeted revalidation is allowed for a changed plan

- **WHEN** the verification plan changes to name a new executable or the
  recorded preflight is missing or stale
- **THEN** the gatekeeper may run only the specific read-only probes needed
  for the changed command and records the refreshed evidence

#### Scenario: Preflight-available executable never triggers installation

- **WHEN** preflight records an executable as available and a role reports it
  missing or requests installation
- **THEN** the installation request is refused or resolved as already
  available without escalating a host package installation

### Requirement: Host installation requests are executable-scoped and preflight-confirmed

A `unicron-verdict: host-tool-missing: <tool>` request SHALL name a single
executable basename that is either recorded unavailable by the current
environment preflight or confirmed absent by a targeted host probe. Language
names, package labels, toolchain target triples, version strings, and other
non-executable capability names SHALL NOT be accepted as host tool names and
SHALL fail validation with a named reason instead of producing an install
request. An install request SHALL reference the preflight or probe evidence
that proves the executable is absent.

#### Scenario: Non-executable capability name is refused

- **WHEN** a role reports `host-tool-missing` for a language name or a
  toolchain target such as `wasm32-unknown-unknown`
- **THEN** validation refuses the request naming the executable-name rule and
  does not create a host installation escalation or package plan

#### Scenario: Missing executable cites preflight evidence

- **WHEN** a role requests installation for an executable that the preflight
  recorded unavailable
- **THEN** the request names that executable and carries the recorded probe
  evidence, and the host provisioner may plan an installation for it

