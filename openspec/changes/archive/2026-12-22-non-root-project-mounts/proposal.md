# Proposal

## Why

The Compose `app` and e2e services run as root, so every project file they
create in the bind-mounted projects directory is owned by `root:root` on the
host. The host user running Unicron cannot edit, move, or remove those files
without elevated permissions, and OpenCode's global config is mounted under
`/root` where a non-root container user cannot reach it. The verifier's Unix
socket is also root-only, which prevents a non-root app container from talking
to it.

The project mounts should be accessed as the user id that runs Unicron on the
host: files created there should be owned by that user, and the supporting
config/home/socket paths should work for that non-root identity.

## What Changes

- Run the project-writing Compose services (`app`, `stub-opencode`,
  `e2e-app`) as the host runtime user, configured with `UNICRON_UID` /
  `UNICRON_GID` and defaulting to `1000:1000`, instead of root.
- Bake a non-root home at `/home/unicron` (with the `unicron` passwd entry,
  writable runtime directories, and `HOME=/home/unicron`) and make the
  non-verifier runtime images default to UID 1000 so direct image runs are
  non-root too.
- Move the documented OpenCode global config mount path from
  `/root/.config/opencode/opencode.json` to
  `/home/unicron/.config/opencode/opencode.json`.
- Have the Lean verifier chown its socket to the app runtime UID/GID
  (`UNICRON_LEAN_VERIFIER_SOCKET_UID` / `UNICRON_LEAN_VERIFIER_SOCKET_GID`)
  while keeping the verifier's root start, read-only project mount, and
  isolated Lean privilege drop intact.
- Update the Compose e2e harness to pass the test runner's UID/GID to Compose,
  and update `README.md`, `openspec/config.yaml`, and spec deltas.

Out of scope: re-architecting the verifier's root start (it is required for
the Lean setpriv isolation), changing project path semantics, or migrating
existing project contents automatically.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `factory-configuration`: Compose project-writing services run as the host
  runtime user, with a non-root image home and updated OpenCode config path.
- `intent-proof`: the verifier's private Unix socket is owned by the app
  runtime user while the verifier keeps its root start and read-only project
  mount.

## Impact

- `docker-compose.yml`, `Dockerfile`, `README.md`, `openspec/config.yaml`.
- `src/bin/intent-proof-verifier.rs` (socket ownership and tests).
- `e2e/compose-global-setup.ts` (compose UID/GID environment).
- Existing root-owned project directories need a one-time host chown (or
  pre-created user-owned directories); documented in `README.md`.
- No database migration, API change, or project path contract change.
