# Design

## Context

See `proposal.md` — Why. Today `docker-compose.yml` declares the projects
mount as `${UNICRON_PROJECTS_HOST_PATH:-projects}:${UNICRON_PROJECTS_ROOT:-/projects}`
in both `app` and `lean-verifier`, with a top-level named volume `projects`.
Unset or empty `UNICRON_PROJECTS_HOST_PATH` therefore keeps projects inside a
Docker-managed volume rather than on the host filesystem.

## Goals / Non-Goals

**Goals:**
- Default the projects mount source to `~/project` on the host running
  Compose, while keeping `UNICRON_PROJECTS_HOST_PATH` as the override.
- Preserve the existing container mount target, app projects root, verifier
  allowlist, and writable/read-only split.
- Keep the named volume `projects` usable when an operator selects it.

**Non-Goals:**
- Changing the in-container root default (`/projects`) or the app/verifier
  project-path contract.
- Creating or seeding the host directory from the image; Docker Compose
  bind-mount semantics govern directory creation.
- Migrating data out of an existing named volume automatically.

## Decisions

### D1 — Interpolate `~/project` as the default host source

Use `${UNICRON_PROJECTS_HOST_PATH:-~/project}` as the source in both service
mount entries. Compose expands a leading `~` in a bind-mount source to the
home directory of the host running Compose, so the default resolves to
`<home>/project` while an explicit variable value still wins. Tilde expansion
is used instead of `${HOME}` interpolation so the compose file does not depend
on `HOME` being exported for variable interpolation; Compose resolves `~`
itself.

Rejected alternatives:

- Keep the named volume default and only document the variable: leaves
  projects hidden from the host by default, which is the gap this change
  closes.
- Default to a `./` relative host directory: ties projects to the checkout
  location, and the README already warns that the unicron checkout must not
  become a project container; a home-relative path is host-wide and
  checkout-independent.
- Remove the named volume declaration: breaks operators who explicitly select
  `UNICRON_PROJECTS_HOST_PATH=projects` or rely on the previous default.

### D2 — Keep the named volume declaration and the in-container default

Retain the top-level `projects:` volume and the read-only modifier for
`lean-verifier`. The container target stays `${UNICRON_PROJECTS_ROOT:-/projects}`
and the verifier's `UNICRON_LEAN_VERIFIER_ROOTS` stays tied to the same value,
so the host path and container path remain independently configurable and can
be matched when an external OpenCode server addresses projects by host path.

## Risks / Trade-offs

- An existing deployment relying on the named volume `projects` will start
  seeing an empty `~/project` after upgrading. Mitigation: documented in
  `README.md`; operators who want the old volume set
  `UNICRON_PROJECTS_HOST_PATH=projects` in `.env`.
- Docker may create a missing host bind directory as root-owned when the
  container starts. Mitigation: operators can pre-create `~/project` with
  their own ownership; the app container runs as root, so writes succeed
  either way and the host user can inspect or fix ownership.
