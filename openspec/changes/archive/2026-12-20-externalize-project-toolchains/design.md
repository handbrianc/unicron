# Design

## Context

Unicron's Compose `app` service currently spawns its own OpenCode server when
nothing answers `OPENCODE_BASE_URL`. Agent shell commands are executed by that
OpenCode server in the ticket project's directory. Putting a language stack
such as Java/Maven in the app image works only because OpenCode happens to run
inside the app image; it also makes every deployment of Unicron carry stacks
for whatever projects it might be asked to build.

## Choice

Keep the app image stack-agnostic and treat the OpenCode execution environment
as the place where project toolchains live. Two placements are supported by
the existing `OPENCODE_BASE_URL` mechanism:

1. **Host toolchain**: OpenCode runs on the host with the project's SDKs on
   `PATH` (the local `cargo run -- serve` flow already does this). The
   Compose app can point `OPENCODE_BASE_URL` at the host's OpenCode endpoint.
   Because Unicron addresses sessions with absolute project paths, the project
   root must be mounted at the same absolute path on the host and in the app
   container.
2. **Project image**: OpenCode runs in a container built from the project's
   own Dockerfile/image with its toolchain installed, with the project root
   mounted at the same absolute path Unicron uses, and Unicron points at that
   server.

`docker-compose.yml` reads `OPENCODE_BASE_URL` with its previous spawned-server
default and maps `host.docker.internal` to the host gateway, so an operator
override or `.env` can select the execution environment without rebuilding
the Unicron image. Bootstrap still runs Unicron's own tooling (`git`,
`openspec`, `codegraph`) in the app container; only application build/test
commands need the project's stack.

## Alternatives

- Bake `openjdk-21-jdk-headless maven` into `Dockerfile`: rejected — couples
  Unicron to one project's stack and scales by accumulating every language.
- Run a per-project container from Unicron itself: out of scope for this
  change; the existing external-OpenCode endpoint already supports a host or
  project-image execution server without adding Docker control to Unicron.
