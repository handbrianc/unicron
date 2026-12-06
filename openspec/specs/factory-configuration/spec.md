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
