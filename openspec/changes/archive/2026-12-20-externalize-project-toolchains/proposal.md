# Proposal

## Why

The previous approach installed OpenJDK 21 and Maven in Unicron's Compose app
image to unblock a Java factory project. That couples Unicron's image to one
application project's technical stack. Unicron is a generic factory: its image
should carry only its own runtime, the OpenCode CLI, and its own bootstrap and
verification tooling. An application project's SDKs and build tools belong on
the host it is built on or in the project's own Docker image.

Agent build and test commands run inside whichever OpenCode server executes
the session, not in the Unicron server process itself, so the execution
environment is the correct place for the project toolchain.

## What Changes

- Keep the Compose app image stack-agnostic: no JDK/Maven (or other
  application-project SDKs) baked into `Dockerfile`.
- Make the Compose app's OpenCode endpoint overridable from the environment
  (`OPENCODE_BASE_URL` interpolation) and map `host.docker.internal` to the
  host so it can point at a host-run OpenCode server or a project-image
  OpenCode container.
- Document both supported toolchain placements — the host running OpenCode,
  and the project's own Docker image — in `README.md` and the factory
  configuration context.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `factory-configuration`: application project toolchains stay outside the
  Unicron image and come from the OpenCode execution environment (host or
  project image).

## Impact

- `Dockerfile` comments, `docker-compose.yml` app environment/network mapping,
  `README.md`, and `openspec/`; no Rust code or API changes.
