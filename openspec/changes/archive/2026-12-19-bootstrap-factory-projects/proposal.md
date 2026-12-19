# Proposal

## Why

Factory projects can be worked before they are fully initialized. A freshly
created project currently receives only an empty `openspec/` directory and the
role agent definitions; it is not a git repository, OpenSpec is not
initialized (`openspec/config.yaml` is absent), CodeGraph has neither an index
nor an OpenCode MCP entry, and there is no project-specific `AGENTS.md` for
agents to follow. Existing projects (such as the live HelloWorld project) can
likewise be missing some or all of these pieces.

Agents therefore start work without repository history, without OpenSpec
commands/specs configuration, without CodeGraph guidance, and without a
project-scoped `AGENTS.md` written for that project. The fix is to bootstrap
every factory project before it is worked and backfill missing pieces on
existing projects first.

## What Changes

- Add a project bootstrap service that detects five markers and runs only the
  missing setup steps, in order:
  1. `git init` (`.git`),
  2. `openspec init --tools opencode --no-animation --force .`
     (`openspec/config.yaml`),
  3. OpenCode `/init` for the project (`AGENTS.md`), run through the session
     command endpoint `POST /api/session/{id}/command` with the configured
     default model, waiting for the run's idle marker, verifying `AGENTS.md`,
     and deleting the setup session,
  4. `codegraph install --yes --target opencode --location local` (CodeGraph
     MCP entry in `opencode.json`/`opencode.jsonc`, appending the CodeGraph
     block to `AGENTS.md` while preserving its project-specific content),
  5. `codegraph init --yes` (`.codegraph` index).
- Bootstrap every newly created project before binding/persisting it; a
  bootstrap failure rolls the folder back and leaves the instance unbound.
- Backfill existing/bound projects and existing ticket projects on server boot
  (logging failures without killing the board), and gate ticket work on
  bootstrap success at ticket creation, session opening, status-change
  triggers, reconcile re-derivation, and the orchestrator role-step work gate.
  A failed bootstrap refuses the work instead of running an agent against an
  unbootstrapped project.
- Add `run_command` support to the OpenCode client; teach the stub OpenCode
  server to emulate `/init` creating `AGENTS.md`; make `unicron init`
  bootstrap its project too.
- Update the Docker image with Node/npm and pinned
  `@fission-ai/openspec@1.13.2` + `@colbymchenry/codegraph@1.6.0`.
- Update tests, README, `openspec/config.yaml`, and specs.

## Capabilities

### New Capabilities

### Modified Capabilities

- `factory-configuration`: created projects are bootstrapped before binding
  (git, initialized OpenSpec, CodeGraph setup/index, OpenCode `/init`
  `AGENTS.md`), failures roll back; new requirement covers bootstrap markers,
  existing-project backfill before ticket work, refusal on failure, and the
  project's own files staying free of unicron/bestpractices repository
  guidance.
- `agent-orchestration`: role steps consult a work gate and skip work when the
  ticket's project bootstrap fails, opening no session and mutating nothing.

## Impact

- `crates/opencode-client`: `run_command` client method and
  `RunCommandRequest` type.
- `crates/server/src/bootstrap.rs` (new): markers, `ProjectBootstrapper`
  trait, `SystemProjectBootstrapper`, tests.
- `crates/server/src/state/mod.rs`, `crates/server/src/real.rs`: bootstrapper
  injection, create-project/create-ticket/open-session/save transition gates,
  boot backfill, reconcile gate, runner work-gate adapter.
- `crates/orchestrator/src/runner.rs`: `WorkGate` pre-step gate.
- `src/main.rs`: `unicron init` bootstrap.
- `Dockerfile`: Node/npm + openspec + codegraph.
- `crates/server/examples/stub_opencode.rs`, API/orchestrator tests, e2e
  fixture setup, README, `openspec/config.yaml`, specs.
