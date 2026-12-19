# Design

## Context

The factory creates projects in `AppServices::create_project` (and `unicron
init` locally) and works them through ticket creation, session opening,
status-change triggers, the reconcile loop, and orchestrator role steps.
Today none of those paths ensures a project has been bootstrapped with git,
OpenSpec, CodeGraph, and a project `AGENTS.md`.

The live container previously lacked Node/npm, `openspec`, and `codegraph`;
host-side verification confirmed `openspec init --tools opencode
--no-animation --force .` preserves existing `openspec/` and agent
definitions, `codegraph install` merges an `mcp.codegraph` entry into
`opencode.json`/`opencode.jsonc` and appends a `<!-- CODEGRAPH_START -->`
block to an existing `AGENTS.md`, `codegraph init --yes` creates
`.codegraph/`, and OpenCode's `/init` command runs via `POST
/api/session/{id}/command {"name":"init","text":""}` (204 response; session
goes idle; writes `AGENTS.md`).

## Goals / Non-Goals

**Goals:**

- Every factory project has `.git`, initialized OpenSpec
  (`openspec/config.yaml`), `.codegraph`, CodeGraph MCP wiring in OpenCode
  config, and a project-specific `AGENTS.md` created by OpenCode `/init`
  before any ticket work runs.
- Missing pieces on existing projects are backfilled before working a ticket;
  bootstrap is idempotent and preserves existing content.
- New-project bootstrap failures roll back cleanly; existing-project failures
  refuse ticket work visibly.
- Testable through an injected `ProjectBootstrapper` port.

**Non-Goals:**

- No change to the OpenSpec or CodeGraph CLIs themselves; unicron invokes the
  pinned installed versions.
- No copying of unicron's or bestpractices' `AGENTS.md` into projects; the
  project's `AGENTS.md` comes from OpenCode `/init` in that project.
- No change to the ticketing pipeline or gate semantics beyond refusing work
  when bootstrap fails.

## Decisions

### D1 - Five markers and ordering

Markers (`project_is_bootstrapped`): `.git` exists, `openspec/config.yaml`
exists, `AGENTS.md` exists and is non-empty, the project has a CodeGraph MCP
entry under `mcp.codegraph` in `opencode.json`/`opencode.jsonc`, `.codegraph/`
exists as a directory, and `AGENTS.md` carries the CodeGraph block. In
`SystemProjectBootstrapper::ensure` the missing steps run in order: git init →
openspec init → OpenCode `/init` (only when `AGENTS.md` is missing) →
codegraph install (when MCP config or CodeGraph `AGENTS.md` block is missing)
→ codegraph init. OpenCode `/init` runs before CodeGraph install so the
project-specific `AGENTS.md` is created first and CodeGraph only appends its
own block. Each command is verified by re-checking its marker; failure returns
`BootstrapError { step, message }` and stops the run.

### D2 - OpenCode `/init` run lifecycle

Add `OpenCodeClient::run_command` and `RunCommandRequest { name, text }`.
`SystemProjectBootstrapper` creates a temporary session at the project
location with the configured default model (`Config::default_model()`,
`<provider>/<model>` parsed into `ModelRef`), captures the session's baseline
`time.idle`, posts the `init` command, and polls `get_session` until the idle
marker appears (or advances past the baseline). A session outcome of `failed`
or `interrupted`, a timeout, or a finished run without `AGENTS.md` is a
bootstrap failure. The setup session is deleted best-effort afterwards; it is
never recorded as a ticket session (`unicron bootstrap …` title does not match
the mirror's `unicron <role> for ticket <id>` convention).

### D3 - Injection and gating

`ProjectBootstrapper` is an object-safe port (`BoxFuture`) in
`crates/server/src/bootstrap.rs`; `AppServices` holds
`Arc<dyn ProjectBootstrapper>` plus a `bootstrap_lock` mutex and exposes
`ensure_project_bootstrapped` / `ensure_ticket_project_bootstrapped`.
Production wires `SystemProjectBootstrapper` with the authenticated OpenCode
client; tests inject a deterministic recording/failing double.

- `create_project`: after creating the folder and pending marker, install
  agent definitions, run `ensure_project_bootstrapped`, then persist and swap
  the binding; any scaffold/bootstrap failure removes the folder and leaves
  state unchanged. Pending-marker retries re-run idempotently and resume.
- `create_ticket`: after validating an explicit change id and capturing the
  binding, ensure the project before reserving a change id or reading
  proposals; failure returns `project_bootstrap` and creates nothing.
- `open_session`: ensure the ticket's project before opening the gateway
  session; pass the resolved project directory explicitly.
- `save_and_publish`: whenever a status change will publish a work trigger,
  ensure the ticket's project before saving; failure refuses the transition.
- `reconcile_once`: ensure before re-deriving/publishing a work trigger;
  failure logs and skips the trigger.
- `real::start`: backfill the bound project and every existing ticket's
  project at boot before starting runners; failures are logged and per-ticket
  gates continue to refuse work.
- Orchestrator `WorkGate`: `RunnerOptions.work_gate` (wrapped in
  `SharedWorkGate` for `Debug`) is consulted in `process_trigger` after stale
  validation; refusal logs and consumes the trigger without opening a session
  or mutating the ticket. Server implements it via
  `AppServices::ensure_ticket_project_bootstrapped`.
- `unicron init`: bootstraps the target project as part of CLI setup.

### D4 - Toolchain and stub

Dockerfile installs Debian trixie `nodejs`/`npm` and globally installs
`@fission-ai/openspec@1.13.2` and `@colbymchenry/codegraph@1.6.0` (verifying
their versions at build). `stub_opencode` handles `POST
/api/session/{id}/command`: for `init` it writes project-specific `AGENTS.md`
in the session location directory (if writable/exists), advances the session
to idle/succeeded, emits `session.idle`, and answers 204 (or 404/500).
E2E fixtures seed the bootstrap markers in their copied fixture directories so
the host-side e2e harness does not need the host toolchain and the shared
compose directory stays free of root-owned `.git` directories; the compose
app mount is writable. Unit tests exercise `SystemProjectBootstrapper` with
fake tool scripts and a small fake OpenCode HTTP server; API/orchestrator
tests use injected doubles.

### D5 - Documentation and tests

Specs updated: factory-configuration project creation/free-of-unicron-files
requirements modified plus new bootstrap requirement; agent-orchestration
gets the work-gate requirement. README, `openspec/config.yaml`, tests in
`crates/config` (unchanged from prior change), `crates/opencode-client`,
`crates/orchestrator`, `crates/server` updated.
