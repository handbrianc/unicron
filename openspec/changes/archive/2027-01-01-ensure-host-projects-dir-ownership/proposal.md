# Proposal

## Why

When `UNICRON_PROJECTS_HOST_PATH` (or the default `~/projects`) does not exist
on the host, Docker creates the missing bind-mount source as `root:root`. The
app container runs as `UNICRON_UID:UNICRON_GID` (default `1000:1000`), so the
first dashboard project creation fails with `Permission denied (os error 13)`
until an operator manually chowns the directory. This closes issue #72 by
having host-side startup create a missing projects directory with the runtime
identity's ownership before Docker starts containers.

## What Changes

- Make `unicron up` resolve the host bind source for the projects mount and,
  when that directory does not exist, create it before starting the host tool
  bridge and invoking `docker compose up`, owned by the configured
  `UNICRON_UID`/`UNICRON_GID` (or the invoking host account when unset, with a
  non-root `1000:1000` fallback for root identities).
- Pass the resolved `UNICRON_UID`/`UNICRON_GID` to the Compose subprocess when
  they were unset or empty so the app runtime matches the host directory owner,
  while preserving explicit configuration, and resolve `.env` interpolation
  under that same effective identity so Compose and the wrapper agree on
  interpolated paths and bridge settings.
- Leave existing host bind-mount directories and their contents untouched, and
  skip host directory creation when `UNICRON_PROJECTS_HOST_PATH=projects`
  selects the named volume.
- Fail startup with actionable guidance if a newly created directory cannot be
  assigned to the configured runtime identity (including rejecting the reserved
  maximum 32-bit UID/GID), rolling back the fresh empty directory so a
  corrected retry recreates it with the right ownership.
- Add unit and integration coverage for missing-directory creation, ownership
  rollback and retry, Compose identity propagation and `.env` interpolation,
  preservation of existing directories, named-volume bypass, and invalid
  UID/GID configuration.
- Update `README.md`, `docker-compose.yml` comments, `openspec/config.yaml`
  context, and the `factory-configuration` specs to document the startup
  behavior.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `factory-configuration`: host-side startup (`unicron up`) creates a missing
  host projects directory with the runtime UID/GID ownership while leaving
  existing host bind mounts and the named projects volume untouched.

## Impact

- `src/compose.rs`, `tests/compose_up.rs`.
- `README.md`, `docker-compose.yml`, `openspec/config.yaml`.
- `openspec/specs/factory-configuration/spec.md` (via the change delta and
  archive sync).
- No API, database schema, or container image behavior changes; plain
  `docker compose up` behavior is unchanged and remains documented.
