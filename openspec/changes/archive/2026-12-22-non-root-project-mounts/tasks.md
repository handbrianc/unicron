# Tasks

## 1. Runtime user, home, and OpenCode config path

- [x] 1.1 Update `Dockerfile` to create `/home/unicron` (with writable `.config`/`.config/opencode`), add the `unicron` passwd/group entries, set `HOME=/home/unicron`, and default non-verifier runtime stages (`app`, `e2e`, `stub`, `unicron`) to `USER 1000:1000`; verify the image builds for `app`, `e2e`, and default targets
- [x] 1.2 Update `docker-compose.yml` to run `app`, `stub-opencode`, and `e2e-app` as `${UNICRON_UID:-1000}:${UNICRON_GID:-1000}`, pass the same UID/GID to `lean-verifier` and `e2e-lean-verifier` as socket ownership env, and update inline comments/override path documentation; verify `docker compose config` resolves the expected user and env values

## 2. Verifier socket ownership

- [x] 2.1 Update `src/bin/intent-proof-verifier.rs` to parse `UNICRON_LEAN_VERIFIER_SOCKET_UID`/`UNICRON_LEAN_VERIFIER_SOCKET_GID` (defaults 1000:1000), keep the socket directory root-owned mode 0711, and chown the socket to that UID/GID mode 0600; add unit tests for env parsing/defaults and verify targeted `cargo test` passes
- [x] 2.2 Update `e2e/compose-global-setup.ts` to pass the Node process UID/GID as `UNICRON_UID`/`UNICRON_GID` when invoking Compose and fix the now-stale root-owned `.git` comment; verify TypeScript syntax and compose E2E setup imports are sound

## 3. Documentation, verification, and archive

- [x] 3.1 Update `README.md` and `openspec/config.yaml` to document the non-root project mount user, `.env` UID/GID setup, pre-creating `~/project` and chowning existing root-owned projects, the `/home/unicron/.config/opencode/opencode.json` config path, and verifier socket ownership; verify `openspec validate non-root-project-mounts --strict` passes
- [x] 3.2 Run `docker compose config` checks (default and explicit UID/GID), `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets`, `cargo test --workspace`, and rebuild/recreate the live Compose stack to verify `app` runs as the host UID/GID, writes host-owned project files, reaches the verifier socket, and serves the board; verify all checks pass
- [x] 3.3 Archive the change to sync the spec deltas into `openspec/specs/`, verify `openspec validate --specs --strict` passes, commit the change on its branch, push, and open a pull request
