# factory-configuration Specification

## Purpose

Factory configuration and the CLI bind a unicron instance to exactly one factory project, assign an LLM to every agent role, point at the database, broker, and OpenCode, and reference the bestpractices sidecar as the single source of agent guidance and guardrails.

## Requirements

### Requirement: One factory project per instance

A unicron instance SHALL be bound to at most one active factory project — the
OpenSpec root it drives. The binding SHALL resolve at startup in this
precedence: an explicit `UNICRON_PROJECT_PATH` (environment pin), then the
persisted active project (Postgres `factory_state`), then `[project] path`
in `unicron.toml`, then unbound. A start without any binding SHALL be legal
when a projects root is configured; it SHALL be refused — with a message
naming both configuration surfaces — when neither a project path nor a
projects root is configured. Configuration SHALL also accept a projects root
(`[projects] root` in `unicron.toml`, overridden by `UNICRON_PROJECTS_ROOT`;
empty environment values mean unset; relative values resolve against the
configuration directory; provenance reported like every other value), from
which dashboard-created projects are built. Only the active project SHALL be
visible on the board and allowed to execute ticket work: tickets stamped to a
different project (including legacy unstamped tickets whose boot fallback
project is not active) SHALL be excluded from the board and refused by ticket
reads, mutations, sessions, transcripts, triggers, reconcile, and role steps.
Creating or activating a project rebinds the instance to it immediately.

#### Scenario: Bound instance operates on its project
- **WHEN** `unicron serve` starts with a resolved project binding
- **THEN** all board tickets, sessions, and agents operate on that project only

#### Scenario: Unbound start is refused
- **WHEN** the server starts with neither a project binding nor a projects root configured
- **THEN** it exits with a setup message naming both configuration surfaces

#### Scenario: Unbound start with a projects root serves the board
- **WHEN** the server starts with no project binding but a configured projects root
- **THEN** the server starts and the board offers project creation

#### Scenario: Persisted binding survives a restart
- **WHEN** a project was created (or bound) at run time and the server restarts
- **THEN** the persisted active project is bound again, unless the explicit
  `UNICRON_PROJECT_PATH` pin says otherwise

#### Scenario: Persisted binding whose directory vanished
- **WHEN** the persisted active project's directory no longer exists at startup
- **THEN** the server warns, starts unbound, and offers project creation

#### Scenario: Non-active project ticket work is refused
- **WHEN** a ticket is stamped to a project other than the active binding
- **THEN** board reads exclude it, ticket mutations and session actions refuse it, and runtime work triggers or reconcile passes do not execute it

### Requirement: Per-role model configuration

Configuration SHALL assign an LLM model to each agent role, and the orchestrator SHALL invoke each role with its configured model. The factory has sixteen agent roles: the four existing roles (`planner`, `implementer`, `verifier`, `gatekeeper`) and the twelve specialist status agents (`ux_researcher`, `product_designer`, `frontend_engineer`, `data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`, `technical_writer`, `devops_release_engineer`, `site_reliability_engineer`, `support_engineer`, `privacy_compliance_engineer`). Model references SHALL have the form `<provider>/<model>` with an optional `#variant` suffix selecting an OpenCode V2 model variant. Provider, model id, and variant (when present) SHALL be non-empty and contain no whitespace; a reference SHALL NOT contain more than one `#` separator. The `UNICRON_PLANNER_MODEL` environment variable SHALL override the `roles.planner.model` file setting; empty or unset means no environment override. Configuration SHALL also accept an optional selection model for bestpractices selection turns, resolvable per role and as an instance default: a role selection-model override beats the instance default, and when neither is configured selection turns use the role model. `unicron config check` SHALL report where the effective selection model came from when one is configured.

#### Scenario: Role override honored

- **WHEN** configuration assigns a distinct model to the reviewer role
- **THEN** reviewer sessions run with that model

#### Scenario: Specialist role override honored

- **WHEN** configuration assigns a distinct model to a specialist role such as `security_engineer`
- **THEN** that specialist role's sessions run with its configured model

#### Scenario: Role falls back to instance default

- **WHEN** a role has no model configured
- **THEN** it runs with the instance default model and the effective model is recorded on its sessions

#### Scenario: Model variant is applied to the session

- **WHEN** a configured model or selection model carries a `#variant` suffix
- **THEN** the session's model reference sent to OpenCode carries that variant

#### Scenario: Invalid model reference is rejected

- **WHEN** a model reference has an empty provider, model id, or variant, or
  contains whitespace or multiple `#` separators
- **THEN** configuration validation refuses the value naming the offending key

#### Scenario: Role selection model override honored

- **WHEN** a role has a configured selection model
- **THEN** that role's bestpractices selection turns use the role's selection
  model, taking precedence over any instance selection model

#### Scenario: Instance selection model is the fallback

- **WHEN** a role has no selection-model override and an instance selection
  model is configured
- **THEN** the role's bestpractices selection turns use the instance selection
  model

#### Scenario: No selection model configured keeps role model

- **WHEN** neither the role nor the instance configures a selection model
- **THEN** bestpractices selection turns run with the role's configured task
  model

#### Scenario: Provenance covers the selection model

- **WHEN** an effective selection model is configured and `unicron config
  check` prints its summary
- **THEN** the selection model's source (role override, instance default, or
  role model fallback) is reported

#### Scenario: Planner model environment override is role-scoped

- **WHEN** `UNICRON_PLANNER_MODEL` is set to a model reference (for example `litellm/deepseek-ai/DeepSeek-V4-Flash#low`)
- **THEN** the planner resolves to that model and effort while every other role keeps the instance default or its own role override

#### Scenario: Empty planner model environment value means unset

- **WHEN** `UNICRON_PLANNER_MODEL` is set to an empty string
- **THEN** the planner falls back to `[roles.planner].model`, then the instance default

### Requirement: CLI controls the factory

The CLI SHALL provide commands to initialize configuration, start the server, create tickets from ideas or OpenSpec changes, and report factory status.

#### Scenario: Create ticket from an OpenSpec change
- **WHEN** the user runs the ticket-create command naming an OpenSpec change
- **THEN** a linked ticket appears on the board

#### Scenario: CLI status summary
- **WHEN** the user runs the status command
- **THEN** the CLI prints ticket counts per column and the blocked tickets with their escalation reasons

### Requirement: bestpractices sidecar is the single source of guardrails

Configuration SHALL reference the bestpractices sidecar project, agent skills
and tools SHALL load their guidance and guardrails from it, and unicron SHALL
NOT maintain a divergent copy of that guidance. The sidecar's own repository
guidance (`AGENTS.md` at the sidecar root) SHALL NOT be injected into role
sessions, project memory, or copied into projects; bestpractices guidance
SHALL reach an agent only through the agent's project memory file under the
active project, built from pieces selected from the sidecar library. Nothing
from the sidecar or the Unicron checkout SHALL be stored in the Unicron
checkout; project memory is baked into the active project and excluded from
its version control.

#### Scenario: Guardrails loaded from sidecar

- **WHEN** the sidecar is configured and reachable
- **THEN** its Markdown library is indexed, the role agent builds or reuses
  its per-agent project memory from files under the active project,
  `.unicron/memory/`, and only selected sidecar pieces appear as the agent's
  guardrails

#### Scenario: Sidecar repository guidance is not injected

- **WHEN** the sidecar repository contains a root `AGENTS.md` describing that
  repository's own layout, conventions, or workflow
- **THEN** that file is neither read into the library nor injected into role
  prompts, project memory files, or factory projects

#### Scenario: Sidecar unreachable

- **WHEN** the configured sidecar cannot be reached at startup
- **THEN** the instance reports its configuration as incomplete and does not start agents until the sidecar is reachable

### Requirement: Serve brings up the OpenCode server

When `unicron serve` starts, unicron SHALL ensure an OpenCode server is
reachable at the configured endpoint: an already-running server is used
as-is; otherwise unicron SHALL launch one bound to that endpoint and wait,
bounded, for it to answer. A spawned OpenCode server SHALL run from a
neutral, empty working directory rather than the directory `unicron serve`
was started in, so a repository checkout's `AGENTS.md` is not discovered as
ambient instructions; sessions still address their project through their
explicit location.

#### Scenario: OpenCode already running

- **WHEN** `unicron serve` starts and the configured OpenCode endpoint answers
- **THEN** unicron connects to it and starts no additional instance

#### Scenario: OpenCode not running

- **WHEN** `unicron serve` starts and the configured OpenCode endpoint does not answer
- **THEN** unicron launches an OpenCode server instance bound to the configured endpoint and waits until it answers, from a neutral working directory outside the caller's checkout

#### Scenario: Spawned server does not inherit a repository's AGENTS.md

- **WHEN** `unicron serve` is started from a repository checkout containing an `AGENTS.md`
- **THEN** the spawned OpenCode server's working directory contains no such `AGENTS.md`, and project sessions receive guidance only from their own project directory and selected bestpractices pieces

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
be normalized to an explicit port on the single load path, as today.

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
factory's LiteLLM gateway model (`litellm/deepseek-ai/DeepSeek-V4-Flash`); an
instance that relies on the built-in default therefore requires OpenCode
provider configuration for the `litellm` provider (endpoint and credentials)
for agent sessions to succeed. The Compose deployment SHALL name a model the
bundled OpenCode server can serve without credentials — in its shipped
configuration, not in the built-in default — so the Compose stack runs agent
sessions out of the box. `unicron config check` SHALL report where the
effective default model came from (environment, file, or built-in default).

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
- **THEN** the effective default is `litellm/deepseek-ai/DeepSeek-V4-Flash`, reported by `unicron config check` as coming from the built-in default, and sessions relying on it require the `litellm` provider to be configured in OpenCode

#### Scenario: Compose preserves a configured file model
- **WHEN** `UNICRON_DEFAULT_MODEL` is unset or empty for the Compose app service
- **THEN** the file model remains effective instead of being overridden by Compose

#### Scenario: Compose stack runs the planner out of the box
- **WHEN** the Compose stack starts with no model configuration beyond what it ships
- **THEN** a created ticket's planner session runs with the baked credential-free file model instead of failing as unavailable

#### Scenario: Provenance covers the default model
- **WHEN** `unicron config check` prints its summary
- **THEN** the default model's source (environment, file, or built-in default) is reported like the endpoints' sources are

### Requirement: Projects are created on the projects root by name

When a projects root is configured, the dashboard SHALL create a factory
project from a name supplied by the operator: unicron SHALL create
`<projects root>/<name>` as the project's top-level folder, install the role
agent definitions, bootstrap the project before binding it (git initialized on
the `main` branch, OpenSpec initialized via `openspec init --tools opencode`, CodeGraph indexed
and wired into the project's OpenCode MCP config, the `oh-my-opencode-slim`
plugin registered in the project's OpenCode config, and a project-specific
`AGENTS.md` created by OpenCode `/init`), persist it as the active project,
and bind the running instance to it immediately. The name SHALL be validated
(alphanumerics, `.`, `_`, `-`; no leading separator or dot; bounded length)
and an existing target folder SHALL be refused. The project name SHALL be the
folder name. A bootstrap failure during creation SHALL roll the new folder
back and leave the binding and persisted state unchanged.

#### Scenario: Operator names a project in the dashboard

- **WHEN** the operator submits a valid name in the create-project form
- **THEN** the folder `<projects root>/<name>` exists, contains the role agent
  definitions and the full bootstrap (git initialized with its initial branch
  set to `main`, initialized OpenSpec, CodeGraph index and MCP config,
  `oh-my-opencode-slim` plugin registration, project `AGENTS.md`), and the
  instance is bound to it

#### Scenario: Project bootstrap failure rolls back creation

- **WHEN** any bootstrap step fails while creating a project
- **THEN** the unpersisted folder is removed, the instance stays unbound,
  nothing is persisted, and the creation returns an error naming the failed
  bootstrap step

#### Scenario: Invalid or taken name is refused

- **WHEN** the operator submits a name with invalid characters or one whose
  folder already exists
- **WHEN** no projects root is configured
- **THEN** the creation is refused with an error naming the problem

#### Scenario: Switching projects keeps old tickets working

- **WHEN** a new project is created while tickets from a previous project exist
- **THEN** the board shows only the new active project's tickets; the old
  tickets keep their OpenSpec documents, change reservations, and session
  addressing inside their stamped folder, and are shown again when their
  project is activated. No ticket from the previous project is readable or
  actionable through the new active project's context.

#### Scenario: Creating a project isolates the previous project's tickets

- **WHEN** a new project is created while tickets from a previous project exist
- **THEN** the board response contains none of the previous project's tickets and only tickets stamped to the new active project are returned

### Requirement: Created projects are free of unicron's own files

A dashboard-created project SHALL NOT contain any unicron-specific markdown
files, OpenSpec specifications, or repository files from the unicron checkout
or the bestpractices sidecar: the seeded project-local content is the role
agent definitions, an initialized OpenSpec workspace, git metadata (including
the local memory exclusion in `info/exclude`), the CodeGraph index and MCP
configuration, the `oh-my-opencode-slim` plugin registration in the project's
OpenCode config, and a project-specific `AGENTS.md` created by OpenCode
`/init` inside that project (with CodeGraph's block appended). Project memory
under `.unicron/memory/` is generated locally on demand and excluded from
version control. The Compose deployment SHALL NOT mount the unicron checkout
into the app container.

#### Scenario: A fresh project contains only factory machinery

- **WHEN** a project is created on the projects root
- **THEN** its tree holds the project's own bootstrapped files (`openspec/`,
  `.opencode/agents/` with the sixteen role definitions, `.git/`, `.codegraph/`,
  the CodeGraph MCP config in `opencode.json`/`opencode.jsonc` with the
  `oh-my-opencode-slim` plugin registered, and `AGENTS.md` from OpenCode
  `/init`), and nothing copied from the unicron repository or the bestpractices
  sidecar

#### Scenario: No repository AGENTS.md leakage

- **WHEN** the unicron checkout or the bestpractices sidecar has its own
  `AGENTS.md`
- **THEN** that file is never copied into a created project; the project's
  `AGENTS.md` is generated by OpenCode `/init` for that project

### Requirement: Factory projects are bootstrapped before ticket work

Before any ticket work runs, every factory project SHALL have its bootstrap
markers: a `.git` repository, an initialized OpenSpec workspace
(`openspec/config.yaml`), a CodeGraph index (`.codegraph/`), a CodeGraph MCP
entry in the project's `opencode.json` or `opencode.jsonc` with CodeGraph's
block in `AGENTS.md`, the `oh-my-opencode-slim` plugin registered in the
project's OpenCode config (`plugins` or the deprecated `plugin` array), and a
non-empty project-specific `AGENTS.md` created by OpenCode `/init`. Existing projects missing any piece SHALL be backfilled
before working the ticket under consideration: at server boot for the bound
project and existing ticket projects, and before ticket creation, session
opening, status-change triggers, reconcile re-derivation, and role steps. The
backfill SHALL run only the missing steps, be idempotent, and preserve
existing project content. A failed bootstrap SHALL refuse the affected ticket
work (or roll back a new project) rather than allowing an agent to work on an
unbootstrapped project. `unicron init` SHALL bootstrap its project too.

#### Scenario: Existing project backfilled before ticket creation

- **WHEN** a ticket is created in an existing project missing one or more
  bootstrap pieces
- **THEN** the missing steps (git init, `openspec init --tools opencode`,
  CodeGraph install/init, `oh-my-opencode-slim` plugin registration, OpenCode
  `/init` for `AGENTS.md`) run first, and the ticket is created only after
  bootstrap succeeds

#### Scenario: Existing project backfilled before sessions and steps

- **WHEN** a session is opened, a status transition publishes a work trigger,
  or a role step is about to run for a ticket in an existing project missing
  bootstrap pieces
- **THEN** the missing pieces are created first; if bootstrap fails the
  session/transition/step is refused without opening an agent session or
  mutating the ticket

#### Scenario: Boot backfills bound and existing ticket projects

- **WHEN** `unicron serve` starts with a bound project and/or existing tickets
- **THEN** every such project receives any missing bootstrap pieces before
  runners start; a failure is logged loudly and per-ticket gates continue to
  refuse work until the backfill succeeds

#### Scenario: Idempotent backfill skips present pieces

- **WHEN** bootstrap runs on a project that already has some or all markers
- **THEN** present pieces are skipped, existing `AGENTS.md` content is
  preserved, and only missing steps execute

#### Scenario: OpenCode `/init` writes the project AGENTS.md

- **WHEN** a project has no `AGENTS.md`
- **THEN** unicron creates an OpenCode setup session at the project location
  with the configured default model, runs the `init` command through
  `POST /api/session/{id}/command`, waits for the session's idle marker, and
  requires `AGENTS.md` to exist afterwards; the setup session is deleted and
  does not appear as a ticket session

#### Scenario: CodeGraph setup preserves project AGENTS.md

- **WHEN** CodeGraph setup runs after OpenCode `/init` creates the project's
  `AGENTS.md`
- **THEN** CodeGraph's MCP configuration and its AGENTS.md block are added
  while the project-specific guidance remains intact

#### Scenario: Bootstrap failure refuses work

- **WHEN** backfilling an existing project fails at any step
- **THEN** ticket creation or session opening returns a `project_bootstrap`
  error, no trigger is published and no agent step runs until bootstrap can
  succeed

#### Scenario: `unicron init` bootstraps the project

- **WHEN** the operator runs `unicron init --project <path>`
- **THEN** the project is bootstrapped with the same missing-piece-only steps
  and installed role agent definitions before configuration is reported ready

#### Scenario: oh-my-opencode-slim plugin is added when missing

- **WHEN** a project lacks the `oh-my-opencode-slim` plugin in its OpenCode
  configuration
- **THEN** bootstrap registers `oh-my-opencode-slim` in the project's
  `opencode.json` or `opencode.jsonc` `plugins` array while preserving
  existing configuration settings, and marks the plugin as present

#### Scenario: Existing oh-my-opencode-slim registration is preserved

- **WHEN** the project's OpenCode configuration already registers
  `oh-my-opencode-slim` (bare name, versioned specifier, object entry, local
  path, or legacy `plugin` array)
- **THEN** bootstrap performs no plugin step, leaves the configuration file
  unchanged, and considers the marker present

#### Scenario: Invalid project OpenCode configuration refuses work

- **WHEN** adding `oh-my-opencode-slim` is needed but the project's existing
  OpenCode configuration cannot be parsed
- **THEN** bootstrap fails naming the invalid configuration, no partial
  rewrite is written, and ticket work is refused

### Requirement: Application project toolchains stay outside the Unicron image

The Unicron runtime image SHALL remain stack-agnostic: it SHALL NOT install
language-specific SDKs or build toolchains for factory application projects
(for example JDK, Maven, Python, or Go). It SHALL carry Unicron's own runtime,
the OpenCode CLI, Unicron's own bootstrap and verification tooling (git, the
pinned OpenSpec and CodeGraph CLIs with the bundled Node runtime, and the
pruned Lean runtime), the folded PostgreSQL and NATS services, and
general-purpose non-SDK shell utilities needed by agents to inspect and verify
files (`uname`, `cmp`, `od`, `base64`), so application build and test commands
execute in whichever OpenCode server runs the session while basic POSIX
verification tooling is always available. A project's language toolchain SHALL
be provided by either the host running OpenCode or the project's own Docker
image (or both).

#### Scenario: App image omits application stacks

- **WHEN** the Unicron runtime image is built
- **THEN** it contains Unicron's runtime and bootstrap/verifier tooling but does not install application-project SDKs such as JDK or Maven, and does not include e2e test fixtures or the stub server

#### Scenario: App image carries basic verification utilities

- **WHEN** the Unicron runtime image is built
- **THEN** `uname`, `cmp`, `od`, and `base64` are available on `PATH` without
  installing any application SDK

#### Scenario: Compose pointer can target an external execution environment

- **WHEN** the operator sets `OPENCODE_BASE_URL` for the Compose app service
- **THEN** Unicron uses that OpenCode server for sessions and resolves the host via `host.docker.internal`, allowing the project toolchain to live on the host or in the project's own image rather than in Unicron's image

### Requirement: CodeGraph index is built before MCP exposure

Bootstrap SHALL complete the CodeGraph index (`codegraph init --yes`) before
writing the project's CodeGraph MCP configuration or registering the
`oh-my-opencode-slim` plugin, so OpenCode's config watcher cannot spawn the
CodeGraph MCP server while the initial index is still building.

#### Scenario: Project creation builds the index before OpenCode connects the MCP server
- **WHEN** a new project is created on the projects root
- **THEN** `codegraph init --yes` runs while the project has no CodeGraph MCP entry in its OpenCode config, and only after the index completes are the MCP entry and plugin registered

### Requirement: Compose projects volume is host-mountable at an environment-specified path

The Compose deployment SHALL source the app and Lean verifier projects mounts
from the host directory named by `UNICRON_PROJECTS_HOST_PATH` when set and
non-empty, and SHALL default to `~/projects` (the `projects` directory under the
home directory of the host running Compose) when the variable is unset or
empty, bind-mounting that host directory into both services. The
Docker-managed named volume `projects` SHALL remain available when
`UNICRON_PROJECTS_HOST_PATH` names it. When the projects source is that named
volume, the app container entrypoint SHALL set the volume root's ownership to
the configured runtime UID/GID before dropping to the runtime user and
starting the app, without recursively changing existing contents or changing
bind mounts. There SHALL NOT be a separate `projects-init` Compose service or
alpine init image. The app mount SHALL be writable and the Lean verifier mount
SHALL be read-only. `UNICRON_PROJECTS_ROOT` SHALL set the in-container projects
root for the app and the mount target and allowlisted root
(`UNICRON_LEAN_VERIFIER_ROOTS`) for the Lean verifier, both defaulting to
`/projects`.

#### Scenario: Host host-path is configured

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` names a host directory
- **THEN** Compose bind-mounts that directory into the app (writable) and the Lean verifier (read-only), and the app entrypoint does not chown it

#### Scenario: Host path is unset or empty

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` is unset or empty
- **THEN** the app and Lean verifier bind-mount the host's `~/projects` directory (expanded to its absolute path) instead of using the named volume

#### Scenario: Named volume is selected explicitly

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` is set to `projects`
- **THEN** the app and Lean verifier use the Docker-managed named volume `projects`, and the app entrypoint sets only its root directory ownership to the configured runtime UID/GID before dropping privileges

#### Scenario: Existing named volume data

- **WHEN** the projects named volume already contains files
- **THEN** startup changes only the volume root ownership; existing file ownership is migrated explicitly by the operator

#### Scenario: Host bind mounts are not initialized

- **WHEN** the projects source is a host path
- **THEN** entrypoint initialization does not change ownership of the host path

#### Scenario: Container root path is configured

- **WHEN** `UNICRON_PROJECTS_ROOT` is set
- **THEN** both services mount the projects source at that absolute path, the app's projects root is that path, and the Lean verifier allowlists and read-only mounts that same path

#### Scenario: Host and container paths match for external OpenCode

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` and `UNICRON_PROJECTS_ROOT` are set to the same absolute host path
- **THEN** projects are visible on the host and at the same absolute path in the app, the Lean verifier, and a host OpenCode server, satisfying path-addressed session and proof requests

### Requirement: Compose project mounts run as the host runtime user

The Compose services that write to project mounts (`app` and `e2e-app`) SHALL
run their long-running application and spawned OpenCode processes as the host
UID/GID configured by `UNICRON_UID` and `UNICRON_GID`, defaulting to
`1000:1000` when unset or empty, so files and directories created in the
projects mount are owned by the host user running Unicron instead of root. The
`app` and `e2e-app` container entrypoint MAY start as root only to initialize
the selected named volume root and runtime passwd/group entries, then SHALL
drop privileges with `setpriv` before exec'ing the application. The `unicron`
runtime image SHALL default to UID/GID `1000:1000` and SHALL provide a writable
`/home/unicron` home (with `HOME` set to it), a writable sticky `/tmp`, and
runtime passwd/group entries
matching the actual numeric UID/GID so OpenSSH, OpenCode, git, OpenSpec, and
CodeGraph run without root. The e2e Compose harness SHALL never pass a zero
runtime UID or GID: when the runner identity or an override resolves to 0, the
UID SHALL fall back to `1000` and the GID SHALL fall back to the resolved UID
(or `1000` when that is 0), while non-zero overrides are preserved. When the
e2e setup runs as root, it SHALL recursively chown the seeded shared factory
fixture to the resolved non-root runtime identity before starting the stub and
Compose services. The e2e stub OpenCode server SHALL run as a host process
under the test runner identity (never UID/GID 0), not inside an e2e image, and
SHALL bind only the Docker bridge gateway address (or a validated non-zero IPv4
override from `E2E_STUB_HOST_IP`) so containers reach it through
`host.docker.internal` while LAN hosts cannot reach the stub. `README.md` SHALL
document setting `UNICRON_UID`/`UNICRON_GID` from the host identity (including
`.env`), creating the host projects directory with user ownership, and the
one-time ownership migration for project trees and named volumes created by an
older root-running container.

The OpenCode global provider config mount SHALL use the non-root home path
`/home/unicron/.config/opencode/opencode.json` rather than
`/root/.config/opencode/opencode.json`.

#### Scenario: App runs as the configured host user

- **WHEN** Compose starts the `app` service with `UNICRON_UID` and
  `UNICRON_GID` set to the host user's ids (or unset, defaulting to
  `1000:1000`)
- **THEN** the long-running `unicron` and spawned OpenCode processes run as
  that UID/GID, not root

#### Scenario: Files written to the projects mount are host-owned

- **WHEN** the app or e2e services create or modify files under the mounted
  projects directory
- **THEN** the created files are owned by the host user's UID/GID on the host
  and are editable by that user

#### Scenario: Non-root home supports OpenCode configuration

- **WHEN** the app image runs as the non-root runtime user
- **THEN** `HOME` is `/home/unicron`, the home directories needed by tool
  caches are writable, and a provider config mounted at
  `/home/unicron/.config/opencode/opencode.json` is readable by OpenCode

#### Scenario: Arbitrary numeric runtime identity

- **WHEN** the app or e2e service starts as a configured UID/GID
- **THEN** passwd and group lookup resolve that identity with home `/home/unicron`, including for IDs absent from the baked account files, and OpenSSH can determine its local username without root privileges

#### Scenario: e2e Compose harness uses the runner identity

- **WHEN** the Compose e2e harness starts its services
- **THEN** it passes the test runner's UID/GID as `UNICRON_UID`/`UNICRON_GID`
  when the corresponding override is unset or empty, preserves non-zero
  overrides, and never passes UID 0 or GID 0 (falling back to 1000, or to the
  resolved UID for a zero GID)

#### Scenario: Root-run e2e setup hands the fixture to the runtime identity

- **WHEN** the Compose e2e setup runs as root
- **THEN** it recursively chowns the seeded shared factory fixture to the
  resolved non-root runtime UID/GID before starting the stub and Compose
  services

#### Scenario: Host stub is reachable from containers but not the LAN

- **WHEN** the Compose e2e setup spawns the host stub OpenCode server
- **THEN** the stub binds only the Docker bridge gateway address (or a
  validated non-zero IPv4 override), reachable from containers through
  `host.docker.internal` but not exposed on LAN interfaces

### Requirement: Compose persists OpenCode state in named volumes

The Compose deployment SHALL persist the app service's OpenCode state in
named Docker volumes so sessions, messages, and the OpenCode database survive
app container recreation, and SHALL expose the volumes at the non-root
OpenCode data and cache directories (`/home/unicron/.local/share/opencode` and
`/home/unicron/.cache/opencode`). The OpenCode global configuration file
mount SHALL remain independent of these volumes (the volumes SHALL NOT shadow
`/home/unicron/.config/opencode`). The e2e Compose services SHALL use separate
isolated state (their own named volumes or ephemeral storage) so e2e runs
never share or corrupt production OpenCode state. `README.md` SHALL document
the durable volumes and how to preserve or reset them.

#### Scenario: OpenCode data is stored on a named volume
- **WHEN** the Compose app service starts
- **THEN** a named volume is mounted at `/home/unicron/.local/share/opencode` and a cache volume at `/home/unicron/.cache/opencode`

#### Scenario: OpenCode data survives app container recreation
- **WHEN** the app container is recreated without deleting volumes
- **THEN** the OpenCode data volume contents remain available

#### Scenario: Provider config mount is not shadowed
- **WHEN** a provider config is bind-mounted at `/home/unicron/.config/opencode/opencode.json`
- **THEN** the OpenCode data and cache volumes do not cover or hide that config path

#### Scenario: E2E state is isolated
- **WHEN** the e2e Compose profile runs
- **THEN** its OpenCode services use isolated e2e state rather than the production OpenCode data volume

### Requirement: Runtime images carry OCI provenance metadata

The Dockerfile SHALL accept build arguments for source revision, source
location, version, and creation timestamp and SHALL emit standard OCI image
labels (`org.opencontainers.image.revision`, `org.opencontainers.image.source`,
`org.opencontainers.image.version`, `org.opencontainers.image.created`) on the
single runtime target `unicron`. When an argument is unset the image SHALL
carry a deterministic non-empty default (`unknown` or the crate version)
rather than omitting the label. The image labels SHALL be observable with
`docker image inspect` and SHALL identify the built revision and source when
provided.

#### Scenario: Provenance args become image labels
- **WHEN** the `unicron` image is built with explicit revision, source, version, and created build arguments
- **THEN** `docker image inspect` shows those values in the corresponding `org.opencontainers.image.*` labels

#### Scenario: Unset provenance args yield non-empty defaults
- **WHEN** the image is built without provenance build arguments
- **THEN** the OCI labels are still present with non-empty default values

#### Scenario: Runtime targets carry labels
- **WHEN** the `unicron` target is built
- **THEN** it carries the OCI provenance labels

### Requirement: Deployment documentation matches image contents

`README.md` SHALL accurately describe what the single `unicron` runtime image
contains and does not contain: it SHALL NOT claim that application-project SDKs
or build toolchains (such as OpenJDK or Maven) are installed in the image, and
SHALL document the single image target, the pinned bootstrap CLIs with the
bundled Node runtime, the OpenCode CLI, the pruned Lean runtime, the folded
PostgreSQL 17 and NATS server payloads, the non-root runtime user and
entrypoint privilege drop (including the NATS entrypoint's ownership migration
of the dedicated `natsdata` volume), the persistent OpenCode/Postgres/NATS
volumes, the absence of a separate init service/image, and how to pass build
provenance arguments when building images. It SHALL describe the e2e Compose
profile as using the same image with a host-run stub server, not a separate e2e
image.

#### Scenario: README does not claim shipped application SDKs
- **WHEN** a reader checks the README's description of the runtime image
- **THEN** it states that application-project SDKs and build toolchains are not baked into the image and does not claim OpenJDK or Maven are installed

#### Scenario: README documents volumes and build provenance
- **WHEN** a reader seeks deployment guidance in the README
- **THEN** it documents the OpenCode named volumes, the NATS `natsdata` ownership migration, the UID/GID runtime identity, the folded database/broker services, the single image target, and the build provenance build arguments

#### Scenario: README matches the single-image layout
- **WHEN** a reader checks the README's container image and e2e sections
- **THEN** it describes one `unicron` runtime image used by every Compose service, no separate `projects-init`/`e2e`/`stub` image, and the host-run e2e stub

### Requirement: Existing projects can be listed and activated

When a projects root is configured, unicron SHALL list the existing project
folders under the projects root and SHALL allow the operator to activate one by
name. Activation SHALL validate the name, verify the folder exists as a
directory, bootstrap any missing project pieces before binding, persist the
activated project as active, swap the live binding, and publish a board refresh.
An activation failure SHALL NOT change the active binding.

#### Scenario: Existing projects are listed
- **WHEN** the board data or project listing API is read
- **THEN** it includes the existing project folders on the projects root (valid project-name directories, sorted by name)

#### Scenario: Operator activates an existing project
- **WHEN** the operator activates an existing project by a valid name
- **THEN** its folder is verified and bootstrapped as needed, it becomes the persisted and live active project, and the board shows only that project's tickets

#### Scenario: Activating a missing project is refused
- **WHEN** the operator activates a name that does not exist under the projects root
- **THEN** activation is refused with `project_not_found` and the active binding is unchanged

#### Scenario: Activation bootstrap failure is refused
- **WHEN** bootstrapping the activated project fails
- **THEN** activation fails with `project_bootstrap` and the active binding stays on the previous project

### Requirement: Status-governing agent definitions are installed and backfilled

Every role-lane status that lacks an existing agent SHALL have an installed OpenCode agent definition for its role (`ux_researcher`, `product_designer`, `frontend_engineer`, `data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`, `technical_writer`, `devops_release_engineer`, `site_reliability_engineer`, `support_engineer`, `privacy_compliance_engineer`), so a bootstrapped project carries sixteen role definitions in total (the four existing roles plus the twelve specialist roles). Fresh specialist definitions SHALL deny unused high-cost capabilities (image generation, video generation, browser control, interactive questions, and subagent launch) while retaining read, search, edit, shell, skill, web, Code Mode, and MCP tools. Existing hand-tuned definitions SHALL be preserved unchanged; missing definitions SHALL be installed when a project is created, when an existing project is activated, and during bootstrap backfill before ticket work.

#### Scenario: New project receives sixteen role definitions

- **WHEN** a new factory project is created
- **THEN** `.opencode/agents/` contains the four existing role definitions plus the twelve specialist status agent definitions, each with restricted permissions and a role duty description

#### Scenario: Existing project backfills only missing specialist definitions

- **WHEN** an existing bootstrapped project lacks one or more specialist role definitions
- **THEN** bootstrap installs only the missing definitions, preserves every existing definition unchanged, and requires all sixteen definitions before ticket work proceeds

#### Scenario: Existing hand-tuned definitions remain untouched

- **WHEN** a project already carries a hand-tuned agent definition for a role, including a specialist role
- **THEN** backfill without force leaves that definition untouched

#### Scenario: Fresh specialist definitions carry restricted permissions

- **WHEN** specialist role agent definitions are installed into a new project
- **THEN** each denies image generation, video generation, browser, question, and subagent capabilities while retaining the working tools

### Requirement: Single lean distroless runtime image

The Dockerfile SHALL produce exactly one runtime image target, `unicron`, built
`FROM scratch` with only the runtime payload needed to run Unicron, its
bootstrap/verification tooling, and the folded infrastructure services. The
Compose `app`, `postgres`, `nats`, `lean-verifier`, `e2e-app`, and
`e2e-lean-verifier` services SHALL all run from that same single image tag;
there SHALL NOT be separate `app`, `verifier`, `e2e`, `stub`, or init runtime
image targets.

The runtime image SHALL contain the Unicron and verifier binaries, the
board assets, the baked `unicron.toml`, git, CA certificates/SSH config,
basic POSIX inspection utilities, the OpenCode v2 CLI, the pinned OpenSpec and
CodeGraph CLIs with a single Node runtime, the pruned Lean 4.37.0 runtime, the
minimal PostgreSQL 17 server/init/client payload, the NATS server binary, and
the runtime, PostgreSQL, and NATS entrypoints. It SHALL NOT contain e2e test fixtures, the stub
OpenCode binary, dependency test suites or test files, test-only libraries or
source maps, debug build artifacts, the unpruned full Lean library, `.ilean`
files, compiler `.ir`/`.ir.sig` files outside the minimal closure needed to
compile the embedded libraries, LLVM JIT, or duplicate Node/npm and CodeGraph
WASM trees. The repository e2e directory SHALL be excluded from the Docker
build context so no e2e harness or fixture enters any build stage. The
`e2e-app` and `e2e-lean-verifier` Compose services SHALL be gated behind the
opt-in `e2e` profile so the default Compose configuration contains only the
production services (`app`, `postgres`, `nats`, `lean-verifier`).

#### Scenario: One runtime target serves every Compose service

- **WHEN** the Dockerfile is built and `docker compose --profile e2e config` is read
- **THEN** there is a single runtime target `unicron`, and every Compose service uses the same `unicron` image without per-service app/verifier/e2e/stub targets

#### Scenario: Runtime image omits e2e and debug payload

- **WHEN** the built `unicron` image is inspected
- **THEN** it contains no `stub_opencode` binary, no baked `/app/factory` demo fixture, no e2e test source or result files, no dependency test directories or test files, no source maps or type-declaration files, and no debug symbols in bundled ELF binaries

#### Scenario: Compose e2e services are opt-in

- **WHEN** `docker compose config` is rendered without enabling any profile
- **THEN** it contains only `app`, `postgres`, `nats`, and `lean-verifier`; `e2e-app` and `e2e-lean-verifier` appear only under the `e2e` profile

#### Scenario: Folded infrastructure and verifier binaries are present

- **WHEN** the `unicron` image is run
- **THEN** PostgreSQL server/init/client binaries, the NATS server binary, the
  runtime, PostgreSQL, and NATS entrypoints, and the pruned Lean runtime with
  `setpriv` are available from the same image

#### Scenario: Lean runtime is pruned for the checker

- **WHEN** the runtime image's Lean directory is inspected
- **THEN** it contains the minimal Init module closure required by the embedded Lean libraries and the `#print axioms` checker, with unstripped debug sections, `.ilean` files, full Lean/Std libraries, and compiler `.ir` files outside that closure absent

### Requirement: PostgreSQL and NATS services use the shared image

The Compose deployment SHALL run PostgreSQL and NATS as services from the
shared `unicron` runtime image and SHALL NOT pull external `postgres` or
`nats` images. PostgreSQL SHALL run from the in-image PostgreSQL 17 payload
with a writable persistent data volume, initialize its data directory and
configured database on first start, disable LLVM JIT, and expose a healthcheck.
NATS SHALL run from the in-image `nats-server` binary with JetStream and a
writable persistent data volume, and expose a healthcheck. The Compose services
SHALL start their infrastructure through `postgres-entrypoint` and
`nats-entrypoint` as root only long enough to migrate ownership of the
dedicated named volume (`pgdata` or `natsdata`) to the configured non-root
`UNICRON_UID`/`UNICRON_GID` and then drop privileges with `setpriv`; host bind
mounts SHALL never be chowned. The NATS entrypoint SHALL recursively migrate
the dedicated `natsdata` volume ownership so volumes with root-owned JetStream
files written by former root-running NATS containers reopen under the runtime
user, and `postgres-entrypoint` and `nats-entrypoint` SHALL each reject
`UNICRON_UID=0` with an actionable error before touching data.

#### Scenario: Compose has no external database or broker images

- **WHEN** `docker-compose.yml` is rendered for the default and e2e profiles
- **THEN** the `postgres` and `nats` services reference the shared Unicron image, not `postgres:*` or `nats:*` images

#### Scenario: Fresh PostgreSQL volume initializes

- **WHEN** the `postgres` service starts against an empty `pgdata` volume
- **THEN** it initializes the database for the configured `unicron` user and database and becomes healthy

#### Scenario: NATS JetStream starts from the same image

- **WHEN** the `nats` service starts
- **THEN** the in-image `nats-server` runs with JetStream enabled and its health endpoint answers successfully

#### Scenario: Existing NATS volume ownership is migrated

- **WHEN** the `nats` service starts with its dedicated `natsdata` volume
  containing files owned by root or another UID and a configured non-root
  runtime identity
- **THEN** `nats-entrypoint` changes the volume tree's ownership to
  `UNICRON_UID`/`UNICRON_GID` before dropping privileges, and `nats-server`
  runs as the non-root runtime user and becomes healthy

#### Scenario: Zero runtime UID is refused

- **WHEN** `UNICRON_UID=0` is configured for the `postgres` or `nats` service
- **THEN** its entrypoint exits nonzero with an actionable non-root error
  before creating or changing any data

### Requirement: Sidecar library indexes documents and selectable pieces with fingerprint

The bestpractices sidecar loader SHALL parse every Markdown document under
the sidecar's `src/` tree (including the role-foundations volume) into
documents with stable document ids, titles, and summaries and into selectable
pieces delimited by Markdown headings at all levels outside fenced code
blocks. Each piece SHALL carry a stable id, its document id and path, its
heading, its verbatim hierarchical text, and its character length for audit
metrics, and the loader SHALL expose deterministic catalogs for documents and
for the pieces of a selected document set, scoped id resolution, and a
deterministic SHA-256 library fingerprint for change detection. The document
catalog and selected-document headers of a piece catalog SHALL render a
bounded summary excerpt (word-boundary truncated with an ellipsis when the
summary exceeds the configured character cap) instead of the full summary,
while document ids, titles, paths, piece ids, and headings remain exact. The
piece catalog SHALL list pieces nested by heading level with ids and headings
and SHALL NOT show character lengths or totals or impose any budget hint. The
sidecar root `AGENTS.md` SHALL NOT be loaded as guidance, and no sidecar
document SHALL be injected as a fixed baseline for every role.

#### Scenario: Sidecar library exposes a section catalog

- **WHEN** the configured sidecar is loaded
- **THEN** all of its Markdown source documents under `src/` are indexed into
  documents with stable ids, summaries, and deterministic document catalogs,
  and into pieces with stable ids and a deterministic piece catalog for a
  selected document set, available to the runner for project-memory building

#### Scenario: Document catalog summaries are compact excerpts

- **WHEN** a document catalog or selected-document piece catalog header is
  rendered for a document whose summary exceeds the summary character cap
- **THEN** the catalog shows a word-boundary truncated summary ending with
  an ellipsis within the cap, while document ids, titles, paths, and piece
  details remain exact and deterministic

#### Scenario: Piece catalog has no length or budget hints

- **WHEN** a deterministic piece catalog is rendered for a selected document set
- **THEN** it lists each piece's id and nested heading only, with no
  character lengths or total size shown

#### Scenario: Sidecar library fingerprint is deterministic

- **WHEN** the same sidecar Markdown is parsed into libraries
- **THEN** the libraries expose equal SHA-256 fingerprints, and adding,
  removing, or editing any document or piece changes the fingerprint

#### Scenario: Role foundations document is selectable

- **WHEN** the sidecar's role-foundations document is loaded
- **THEN** it appears in the document catalog and its pieces can be selected
  and pruned like any other source document

#### Scenario: Document selection resolves documents

- **WHEN** document ids or paths are resolved from the loaded library
- **THEN** the resolved documents preserve selection order, ignore unknown
  ids, and deduplicate repeats

#### Scenario: Selecting a section reads its full hierarchical text

- **WHEN** a piece id is resolved from the loaded library
- **THEN** the returned piece text runs from its heading through all nested
  subsections until the next heading at the same or higher level

#### Scenario: Piece selection is scoped to selected documents

- **WHEN** pieces are resolved for a selected document set
- **THEN** only pieces belonging to those selected documents can resolve, and
  unknown or out-of-scope piece ids are ignored

#### Scenario: Ancestor selection subsumes descendants

- **WHEN** both a parent piece and one of its descendant pieces are selected
- **THEN** the resolved selection includes the parent once and omits the
  duplicated descendant text

### Requirement: Reconcile cadence is environment-configurable with a bounded default

The reconcile loop cadence SHALL default to 5 seconds and SHALL remain
overridable through the deployment-only `UNICRON_RECONCILE_MS` environment
variable, matching the existing runtime tuning idiom. The shipped Compose
configuration SHALL set `UNICRON_RECONCILE_MS` to 5000 so the default
deployment does not reconcile every second.

#### Scenario: Default reconcile cadence

- **WHEN** `UNICRON_RECONCILE_MS` is unset and the server starts
- **THEN** the reconcile loop runs at a 5-second cadence

#### Scenario: Reconcile override

- **WHEN** `UNICRON_RECONCILE_MS=500` is set and the server starts
- **THEN** the reconcile loop runs at a 500-millisecond cadence

### Requirement: Role worker concurrency is bounded and configurable

The server SHALL spawn role runners according to the deployment-only
`UNICRON_ROLE_WORKERS` environment variable, a comma-separated list of
`role=count` entries. When `UNICRON_ROLE_WORKERS` is unset or empty the server
SHALL start 3 planner workers and 1 worker for every other role. Named entries
SHALL override the count for the named role; planner counts SHALL be bounded to
1..=4 and every other role to 1..=8. The legacy `UNICRON_PLANNER_WORKERS`
environment variable (planner default 3, accepted range 1..=4) SHALL remain
accepted; when set it SHALL take precedence for the planner role and its
existing errors SHALL still name `UNICRON_PLANNER_WORKERS`. Malformed entries,
unknown roles, duplicate roles, missing, non-integer or zero counts, and
out-of-range counts in `UNICRON_ROLE_WORKERS` SHALL refuse startup with an
error naming `UNICRON_ROLE_WORKERS` and the offending role or value. Every
worker of a role SHALL share the same project step locks and per-project memory
mutex so concurrent artifact steps remain safe alongside exclusive mutating
steps.

#### Scenario: Default role worker counts
- **WHEN** `UNICRON_ROLE_WORKERS` and `UNICRON_PLANNER_WORKERS` are unset and the server starts
- **THEN** the server starts 3 planner workers and 1 worker for each of the other roles

#### Scenario: Role worker overrides accepted within bounds
- **WHEN** `UNICRON_ROLE_WORKERS=planner=4,product_designer=4,gatekeeper=3,implementer=2` is set and the server starts
- **THEN** the server starts 4 planner workers, 4 product-designer workers, 3 gatekeeper workers, 2 implementer workers, and 1 worker for every unnamed role

#### Scenario: Planner worker override accepted within legacy bound
- **WHEN** `UNICRON_PLANNER_WORKERS=2` is set and the server starts
- **THEN** the server starts 2 planner workers

#### Scenario: Over-limit planner workers refused
- **WHEN** `UNICRON_PLANNER_WORKERS=5` is set and the server starts
- **THEN** startup refuses with an error naming `UNICRON_PLANNER_WORKERS`

#### Scenario: Legacy planner knob takes precedence
- **WHEN** both `UNICRON_ROLE_WORKERS=planner=4` and `UNICRON_PLANNER_WORKERS=2` are set and the server starts
- **THEN** the planner role starts 2 workers while the other `UNICRON_ROLE_WORKERS` overrides still apply

#### Scenario: Out-of-range or malformed role workers refused
- **WHEN** `UNICRON_ROLE_WORKERS` contains an unknown role, a duplicate role, a malformed entry, a zero or non-integer count, `planner=5`, or `product_designer=9`
- **THEN** startup refuses with an error naming `UNICRON_ROLE_WORKERS` and the offending role or value

### Requirement: Shipped planner configuration runs the planner at lower reasoning effort

The shipped Compose/baked configuration SHALL configure the planner role model
with the low OpenCode variant so planner steps run at lower reasoning effort
than the instance default, and the Compose app service SHALL pass through
`UNICRON_PLANNER_MODEL` for deployments that override the planner model. The
runner SHALL report the planner's effective model effort (`low`) in session
and audit records.

#### Scenario: Compose default planner runs low effort
- **WHEN** the Compose stack starts with its baked configuration and no
  planner model override
- **THEN** the planner role model carries the `#low` variant while other roles
  keep the baked instance default

#### Scenario: Deployment planner override carries low effort
- **WHEN** `UNICRON_PLANNER_MODEL=litellm/deepseek-ai/DeepSeek-V4-Flash#low`
  is set for the app service
- **THEN** planner sessions are created with that model and `low` variant
  while other roles keep `UNICRON_DEFAULT_MODEL`

### Requirement: Startup initializes a missing host projects directory

When the host-side startup wrapper (`unicron up`) resolves a host bind-mount
source for the projects mount (`UNICRON_PROJECTS_HOST_PATH`, defaulting to
`~/projects`) and that directory does not exist, the wrapper SHALL create it
before starting the host tool bridge and running `docker compose up`. The
newly created directory SHALL be owned by the host runtime identity: the
configured `UNICRON_UID`/`UNICRON_GID` when set and non-empty, otherwise the
invoking host account's effective UID/GID, falling back to a non-root
`1000:1000` identity when the invoking account is root; the reserved maximum
32-bit value SHALL be rejected for either ID. The wrapper SHALL pass the
resolved `UNICRON_UID`/`UNICRON_GID` values to the `docker compose`
subprocess so the app runtime matches the host identity when those variables
were unset or empty, while preserving explicit configuration. `.env` values
interpolated from the runtime identity SHALL resolve under that same effective
identity environment so the wrapper's projects mount and bridge plan matches
Compose, with that initially resolved identity remaining authoritative for the
final plan. Existing host
bind-mount directories SHALL NOT be chowned and their existing contents SHALL
keep their ownership. Selecting the Docker-managed named volume
(`UNICRON_PROJECTS_HOST_PATH=projects`) SHALL NOT trigger host directory
creation. If the target ownership cannot be applied, startup SHALL fail with
actionable guidance and remove the freshly created empty directory so a
corrected retry recreates it with the intended ownership. `README.md` SHALL
document that `unicron up` creates a missing host projects directory with host
runtime ownership, that existing host bind directories and contents are not
migrated, and that plain `docker compose up` requires pre-creating the host
directory.

#### Scenario: Missing default host projects directory is created with host ownership

- **WHEN** `unicron up` starts and the resolved host projects directory (default `~/projects`) does not exist
- **THEN** the wrapper creates the directory before Compose runs, owned by the configured runtime UID/GID or the invoking host account, and passes the resolved UID/GID to Compose so first-start dashboard project creation succeeds without a manual `chown`

#### Scenario: Existing host bind-mount directory is preserved

- **WHEN** the resolved host projects directory already exists
- **THEN** the wrapper leaves its ownership and existing contents unchanged

#### Scenario: Named projects volume skips host directory creation

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` is set to `projects`
- **THEN** the wrapper does not create or modify a host projects directory

#### Scenario: Unusable configured ownership fails actionably

- **WHEN** the configured `UNICRON_UID`/`UNICRON_GID` is invalid or the invoking account cannot assign the newly created directory to the configured runtime identity
- **THEN** startup fails before Compose with actionable guidance and does not leave the fresh empty directory behind

### Requirement: Runtime active-ticket window is environment-configurable

The server SHALL accept the environment-only `UNICRON_ACTIVE_TICKETS` knob to
cap the number of unfinished active tickets per project. The default SHALL be
3 and accepted values SHALL be integers from 1 through 8 inclusive. Malformed,
zero, or out-of-range values SHALL refuse server startup with an error naming
`UNICRON_ACTIVE_TICKETS` and the accepted range. `done` and `blocked` tickets
SHALL NOT occupy active-window slots; `blocked` tickets SHALL NOT stall later
unfinished tickets.

#### Scenario: Default active window is three

- **WHEN** `UNICRON_ACTIVE_TICKETS` is unset and the server starts
- **THEN** the project's active window admits the first three unfinished non-blocked tickets in work order

#### Scenario: Override sets active window

- **WHEN** `UNICRON_ACTIVE_TICKETS=1` (or another value from 1 through 8) is set
- **THEN** admission, trigger publication, wake-up, manual session opening, and reconcile use that active-window size

#### Scenario: Invalid active-window value refuses startup

- **WHEN** `UNICRON_ACTIVE_TICKETS` is set to `0`, `9`, or a non-integer
- **THEN** startup fails with an error naming `UNICRON_ACTIVE_TICKETS` and its accepted range

### Requirement: Session scope configuration

The server SHALL support a session-scope runtime knob `UNICRON_SESSION_SCOPE`
with accepted values `ticket` (the default) and `role`. `ticket` selects one
shared session per ticket reused across statuses with agent/model switching;
`role` selects the legacy `(ticket, role)` reuse fallback. An unparsable or
blank value behavior follows the existing runtime-knob conventions (blank
means default; an unparsable value refuses startup naming the variable).

#### Scenario: Default is ticket scope

- **WHEN** `UNICRON_SESSION_SCOPE` is unset or blank
- **THEN** the server uses one ticket-scoped session per ticket

#### Scenario: Role scope fallback

- **WHEN** `UNICRON_SESSION_SCOPE=role`
- **THEN** the server reuses sessions per `(ticket, role)` as before

#### Scenario: Invalid value refuses startup

- **WHEN** `UNICRON_SESSION_SCOPE` has an unrecognized value
- **THEN** configuration resolution fails with an error naming `UNICRON_SESSION_SCOPE`
