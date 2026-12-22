# Proposal

## Why

The Compose stack currently stores dashboard-created projects in a
Docker-managed named volume (`projects`) unless the operator explicitly sets
`UNICRON_PROJECTS_HOST_PATH`. Projects are therefore invisible on the host by
default, even though the factory runs on the operator's machine, and users
must discover and set an extra variable to inspect or back them up. The host
directory the projects mount uses should be configurable through the existing
environment variable while defaulting to `~/project` so factory projects live
on the host out of the box.

## What Changes

- Change the Compose default for the projects host source from the named
  volume `projects` to `~/project` (the home directory's `project` folder on
  the host running Compose), keeping `UNICRON_PROJECTS_HOST_PATH` as the
  override when set and non-empty.
- Keep the named volume `projects` declared and usable when an operator sets
  `UNICRON_PROJECTS_HOST_PATH=projects`.
- Keep the in-container mount target and the app/Lean verifier roots at
  `UNICRON_PROJECTS_ROOT` (default `/projects`), writable for the app and
  read-only for `lean-verifier`.
- Update `docker-compose.yml` comments, `README.md`, and the OpenSpec
  configuration context to describe the new default and override behavior.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `factory-configuration`: the Compose projects host source defaults to
  `~/project` instead of the Docker-managed named volume `projects`, while
  `UNICRON_PROJECTS_HOST_PATH` remains the environment override.

## Impact

- `docker-compose.yml`, `README.md`, `openspec/config.yaml`.
- `openspec/specs/factory-configuration/spec.md` (via the change delta and
  archive sync).
- No Rust code, API, database schema, or runtime project-path semantics
  change; the app and verifier continue to address projects under
  `UNICRON_PROJECTS_ROOT`.
