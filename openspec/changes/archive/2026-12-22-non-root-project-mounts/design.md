# Design

## Context

See `proposal.md` — Why. `docker-compose.yml` currently has no `user:` on
`app`, `stub-opencode`, or `e2e-app`; the `app`/`e2e` images are `FROM
scratch` with no `USER` directive, and `/root` is mode 0700. The host project
mount is writable by the app, so files created there are root-owned on the
host. The Lean verifier services explicitly use `user: "0:0"` because
`intent-proof-verifier` requires `euid == 0` to `setpriv` authored Lean as
UID 65533, and they bind the project mount read-only. The socket directory is
created by the verifier as root mode 0700 and the socket as root mode 0600.

## Goals / Non-Goals

**Goals:**
- Project-writing Compose services run as the host UID/GID (configurable via
  `UNICRON_UID`/`UNICRON_GID`, defaulting to `1000:1000`), so project files
  created in the mount are owned by the host user.
- Non-verifier runtime images default to a non-root user with a writable
  `/home/unicron` home and `HOME=/home/unicron`, so OpenCode, git, OpenSpec,
  CodeGraph, and npm caches work without root.
- The OpenCode global config path is `/home/unicron/.config/opencode/opencode.json`
  (the standard `$HOME/.config/opencode` path for that user).
- The verifier socket is accessible to the app runtime user (owned by the
  configured UID/GID, mode 0600), while the verifier remains root-started and
  its project mount remains read-only.

**Non-Goals:**
- Running the verifier main process as non-root: the Lean isolation contract
  requires the root verifier to start and drop authored Lean to UID 65533.
- Changing project paths or the writable/read-only mount split between app
  and verifier.
- Automatically chowning existing host project trees inside container startup.

## Decisions

### D1 — Map the host UID/GID through Compose `user:`

Set `user: "${UNICRON_UID:-1000}:${UNICRON_GID:-1000}"` on `app`,
`stub-opencode`, and `e2e-app`; pass the same values to the verifier services
as the socket owner. Compose cannot execute `id -u` during interpolation, so
the variables carry the host identity (default 1000, the conventional first
host user). `README.md` instructs operators whose UID differs to write
`UNICRON_UID=$(id -u)` and `UNICRON_GID=$(id -g)` into `.env`; the e2e harness
injects `process.getuid()`/`process.getgid()` so tests use the runner's
identity on any host. This is preferred over a root entrypoint because the
long-running app, OpenCode, and stub processes are non-root from PID 1.

Rejected alternatives:
- A root entrypoint that chowns volumes and drops via `setpriv`: solves
  automatic migration but adds `setpriv` to the app image and briefly runs a
  root process against the project mount; the requirement is that project
  mounts are accessed as the host user, not as root.
- Baked `USER 1000` with no Compose override: does not adapt to hosts whose
  user id is not 1000.
- Bind-mounting host `/etc/passwd`: leaks host account data and still does
  not solve Compose `user:` interpolation.

### D2 — Bake a writable non-root home and passwd entry

In the toolchain rootfs, create `/home/unicron`, `/home/unicron/.config`,
and `/home/unicron/.config/opencode` mode 0777 and add
`unicron:x:1000:1000:unicron:/home/unicron:/bin/sh` plus group 1000. Set
`ENV HOME=/home/unicron` in `app` and `e2e` (and `unicron`), and default the
`app`, `e2e`, `stub`, and `unicron` runtime stages to `USER 1000:1000`.
Compose's explicit `user:` overrides the image user for arbitrary host UIDs;
the world-writable home lets arbitrary UIDs write tool caches. The container
is single-purpose and its filesystem is disposable, so broad home
permissions are an acceptable trade-off.

The OpenCode config mount moves from `/root/.config/opencode/opencode.json` to
`/home/unicron/.config/opencode/opencode.json`; the host source file keeps its
host ownership/permissions and is readable by the runtime UID because the
compose mapping matches the host user.

### D3 — Chown only the verifier socket

Keep `user: "0:0"` on `lean-verifier` and `e2e-lean-verifier`: the verifier
must be root to call `setpriv --reuid=65533` for authored Lean, and its
project mount is read-only. Change startup to create the socket directory as
root mode 0711 (traversable by the app user, still unlistable) and chown the
socket file to `UNICRON_LEAN_VERIFIER_SOCKET_UID`/`UNICRON_LEAN_VERIFIER_SOCKET_GID`
(default 1000:1000, mode 0600). Compose passes `${UNICRON_UID:-1000}` /
`${UNICRON_GID:-1000}` to both verifier services so the app user is the socket
owner. The root verifier can still unlink and rebind the socket because the
parent directory stays root-owned and writable by root; the app user can
connect because it owns the socket.

### D4 — Host directory ownership and migration

Docker daemon creates a missing bind source as root-owned. `README.md`
therefore tells operators to create `~/project` as themselves before the first
start, and gives a one-time host `chown` command for existing root-owned
project directories produced by the old root-running container. Future files
created by the non-root app inherit the host user's ownership.

## Risks / Trade-offs

- Hosts whose UID/GID is not 1000 must set `UNICRON_UID`/`UNICRON_GID`
  (documented in the quickstart and `.env` snippet). If omitted, the app runs
  as 1000 and may not be able to write a project directory owned by another
  UID; git may also report dubious ownership. Mitigation: explicit README
  instructions and e2e harness injection.
- Existing project trees with root-owned files from the previous container
  need a one-time chown. Mitigation: documented migration command in README;
  the error is obvious on the host.
- The verifier remains root-started by design; it never writes to the project
  mount (read-only) and its trusted inputs stay root-owned. The user-visible
  project writer (app) is non-root.
- A world-writable `/home/unicron` inside the container is broader than ideal
  for multi-tenant hosts, but the container is dedicated to one Unicron
  instance and has no other login users.
- Mounting a provider config under `/home/unicron/.config/opencode` requires
  updating operator overrides that still target `/root`; the README snippet
  is updated accordingly.
