# Proposal

## Why

A live verifier run spent turns searching for Lean and the Unicron Lean
modules before concluding that Unicron runs Lean downstream. It found
`/opt/lean/bin/lean` on `PATH` but not `Unicron.Intent` or
`UnicronGenerated`, because those modules are embedded in Unicron and
materialized only inside its verifier workspace. The verifier prompt requires
proof artifacts but never tells the agent that Lean verification is supplied
by Unicron for every project or that searching the project is futile.

Separately, Compose and `lean-verifier` hardcode `/projects` for the projects
volume, app projects root, and verifier allowlist. Operators using a host-run
or project-image OpenCode server must hand-edit `docker-compose.yml` to mount
the project at the same absolute path in every container, which couples Lean
verification to one fixed path instead of any project root.

## What Changes

- State in the verifier task prompt that Lean verification is supplied by
  Unicron's dedicated verifier service for any project, regardless of the
  project's language or toolchain.
- Tell the verifier not to search the project or host toolchain for `lean`,
  `lake`, `Unicron.Intent`, or `UnicronGenerated`, and not to try to run Lean
  itself; it should write the three artifacts and end with its verdict while
  Unicron runs Lean after the step.
- Interpolate `UNICRON_PROJECTS_HOST_PATH` as the host-side source for the
  Compose projects volume: unset or empty keeps the named volume `projects`;
  an absolute or `./` relative path bind-mounts that host directory into both
  the app and `lean-verifier` (read-only for the verifier).
- Interpolate `UNICRON_PROJECTS_ROOT` as both the in-container mount root and
  the app's projects root, and pass it to the verifier as
  `UNICRON_LEAN_VERIFIER_ROOTS`, so the app and verifier stay project-path
  agnostic.
- Add prompt tests asserting the project-agnostic Lean guidance is present for
  every verifier prompt.
- Update the agent-orchestration, intent-proof, and factory-configuration
  capability specs, README, and `openspec/config.yaml` baseline notes.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `agent-orchestration`: the verifier task prompt states that Unicron supplies
  Lean verification project-agnostically and directs the agent not to search
  for or invoke Lean itself.
- `intent-proof`: verification is explicitly project-agnostic — the verifier
  service supplies Lean and the Unicron Lean modules, so a project needs no
  Lean toolchain or Unicron files.
- `factory-configuration`: the Compose projects volume and Lean verifier root
  are path-agnostic and host-mountable at an environment-specified location.

## Impact

- `crates/orchestrator/src/runner.rs`: verifier prompt guidance and prompt
  unit tests.
- `docker-compose.yml`, `README.md`, `openspec/config.yaml`.
- `openspec/specs/agent-orchestration/spec.md`,
  `openspec/specs/intent-proof/spec.md`,
  `openspec/specs/factory-configuration/spec.md`.
- No runtime verification semantics or sandbox boundaries change: Unicron's
  embedded library, generated evidence, and dedicated verifier service remain
  the source of truth for every project.
