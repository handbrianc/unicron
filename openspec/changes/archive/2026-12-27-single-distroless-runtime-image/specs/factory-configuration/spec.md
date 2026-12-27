# factory-configuration Delta

## ADDED Requirements

### Requirement: Single lean distroless runtime image

The Dockerfile SHALL produce exactly one runtime image target, `unicron`, built
`FROM scratch` with only the runtime payload needed to run Unicron, its
bootstrap/verification tooling, and the folded infrastructure services. The
Compose `app`, `postgres`, `nats`, `lean-verifier`, `e2e-app`, and
`e2e-lean-verifier` services SHALL all run from that same single image tag;
there SHALL NOT be separate `app`, `verifier`, `e2e`, `stub`, or init runtime
image targets.

The runtime image SHALL contain the Unicron and verifier binaries, the
board assets, the baked `unicron.toml`, git, CA certificates/SSH config,
basic POSIX inspection utilities, the OpenCode v2 CLI, the pinned OpenSpec and
CodeGraph CLIs with a single Node runtime, the pruned Lean 4.37.0 runtime, the
minimal PostgreSQL 17 server/init/client payload, the NATS server binary, and
the runtime entrypoints. It SHALL NOT contain e2e test fixtures, the stub
OpenCode binary, test-only libraries or source maps, debug build artifacts,
the unpruned full Lean library, `.ilean` files, compiler `.ir`/`.ir.sig` files
outside the minimal closure needed to compile the embedded libraries, LLVM
JIT, or duplicate Node/npm and CodeGraph WASM trees.

#### Scenario: One runtime target serves every Compose service

- **WHEN** the Dockerfile is built and `docker compose --profile e2e config` is read
- **THEN** there is a single runtime target `unicron`, and every Compose service uses the same `unicron` image without per-service app/verifier/e2e/stub targets

#### Scenario: Runtime image omits e2e and debug payload

- **WHEN** the built `unicron` image is inspected
- **THEN** it contains no `stub_opencode` binary, no baked `/app/factory` demo fixture, no e2e test source or result files, no source maps or type-declaration files, and no debug symbols in bundled ELF binaries

#### Scenario: Folded infrastructure and verifier binaries are present

- **WHEN** the `unicron` image is run
- **THEN** PostgreSQL server/init/client binaries, the NATS server binary, and the pruned Lean runtime with `setpriv` are available from the same image

#### Scenario: Lean runtime is pruned for the checker

- **WHEN** the runtime image's Lean directory is inspected
- **THEN** it contains the minimal Init module closure required by the embedded Lean libraries and the `#print axioms` checker, with unstripped debug sections, `.ilean` files, full Lean/Std libraries, and compiler `.ir` files outside that closure absent

### Requirement: PostgreSQL and NATS services use the shared image

The Compose deployment SHALL run PostgreSQL and NATS as services from the
shared `unicron` runtime image and SHALL NOT pull external `postgres` or
`nats` images. PostgreSQL SHALL run from the in-image PostgreSQL 17 payload
with a writable persistent data volume, initialize its data directory and
configured database on first start, disable LLVM JIT, and expose a healthcheck.
NATS SHALL run from the in-image `nats-server` binary with JetStream and a
writable persistent data volume, and expose a healthcheck.

#### Scenario: Compose has no external database or broker images

- **WHEN** `docker-compose.yml` is rendered for the default and e2e profiles
- **THEN** the `postgres` and `nats` services reference the shared Unicron image, not `postgres:*` or `nats:*` images

#### Scenario: Fresh PostgreSQL volume initializes

- **WHEN** the `postgres` service starts against an empty `pgdata` volume
- **THEN** it initializes the database for the configured `unicron` user and database and becomes healthy

#### Scenario: NATS JetStream starts from the same image

- **WHEN** the `nats` service starts
- **THEN** the in-image `nats-server` runs with JetStream enabled and its health endpoint answers successfully

## MODIFIED Requirements

### Requirement: Application project toolchains stay outside the Unicron image

The Unicron runtime image SHALL remain stack-agnostic: it SHALL NOT install
language-specific SDKs or build toolchains for factory application projects
(for example JDK, Maven, Python, or Go). It SHALL carry Unicron's own runtime,
the OpenCode CLI, Unicron's own bootstrap and verification tooling (git, the
pinned OpenSpec and CodeGraph CLIs with the bundled Node runtime, and the
pruned Lean runtime), the folded PostgreSQL and NATS services, and
general-purpose non-SDK shell utilities needed by agents to inspect and verify
files (`uname`, `cmp`, `od`, `base64`), so application build and test commands
execute in whichever OpenCode server runs the session while basic POSIX
verification tooling is always available. A project's language toolchain SHALL
be provided by either the host running OpenCode or the project's own Docker
image (or both).

#### Scenario: App image omits application stacks

- **WHEN** the Unicron runtime image is built
- **THEN** it contains Unicron's runtime and bootstrap/verifier tooling but does not install application-project SDKs such as JDK or Maven, and does not include e2e test fixtures or the stub server

#### Scenario: App image carries basic verification utilities

- **WHEN** the Unicron runtime image is built
- **THEN** `uname`, `cmp`, `od`, and `base64` are available on `PATH` without
  installing any application SDK

#### Scenario: Compose pointer can target an external execution environment

- **WHEN** the operator sets `OPENCODE_BASE_URL` for the Compose app service
- **THEN** Unicron uses that OpenCode server for sessions and resolves the host via `host.docker.internal`, allowing the project toolchain to live on the host or in the project's own image rather than in Unicron's image

### Requirement: Compose projects volume is host-mountable at an environment-specified path

The Compose deployment SHALL source the app and Lean verifier projects mounts
from the host directory named by `UNICRON_PROJECTS_HOST_PATH` when set and
non-empty, and SHALL default to `~/project` (the `project` directory under the
home directory of the host running Compose) when the variable is unset or
empty, bind-mounting that host directory into both services. The
Docker-managed named volume `projects` SHALL remain available when
`UNICRON_PROJECTS_HOST_PATH` names it. When the projects source is that named
volume, the app container entrypoint SHALL set the volume root's ownership to
the configured runtime UID/GID before dropping to the runtime user and
starting the app, without recursively changing existing contents or changing
bind mounts. There SHALL NOT be a separate `projects-init` Compose service or
alpine init image. The app mount SHALL be writable and the Lean verifier mount
SHALL be read-only. `UNICRON_PROJECTS_ROOT` SHALL set the in-container projects
root for the app and the mount target and allowlisted root
(`UNICRON_LEAN_VERIFIER_ROOTS`) for the Lean verifier, both defaulting to
`/projects`.

#### Scenario: Host host-path is configured

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` names a host directory
- **THEN** Compose bind-mounts that directory into the app (writable) and the Lean verifier (read-only), and the app entrypoint does not chown it

#### Scenario: Host path is unset or empty

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` is unset or empty
- **THEN** the app and Lean verifier bind-mount the host's `~/project` directory (expanded to its absolute path) instead of using the named volume

#### Scenario: Named volume is selected explicitly

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` is set to `projects`
- **THEN** the app and Lean verifier use the Docker-managed named volume `projects`, and the app entrypoint sets only its root directory ownership to the configured runtime UID/GID before dropping privileges

#### Scenario: Existing named volume data

- **WHEN** the projects named volume already contains files
- **THEN** startup changes only the volume root ownership; existing file ownership is migrated explicitly by the operator

#### Scenario: Host bind mounts are not initialized

- **WHEN** the projects source is a host path
- **THEN** entrypoint initialization does not change ownership of the host path

#### Scenario: Container root path is configured

- **WHEN** `UNICRON_PROJECTS_ROOT` is set
- **THEN** both services mount the projects source at that absolute path, the app's projects root is that path, and the Lean verifier allowlists and read-only mounts that same path

#### Scenario: Host and container paths match for external OpenCode

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` and `UNICRON_PROJECTS_ROOT` are set to the same absolute host path
- **THEN** projects are visible on the host and at the same absolute path in the app, the Lean verifier, and a host OpenCode server, satisfying path-addressed session and proof requests

### Requirement: Compose project mounts run as the host runtime user

The Compose services that write to project mounts (`app` and `e2e-app`) SHALL
run their long-running application and spawned OpenCode processes as the host
UID/GID configured by `UNICRON_UID` and `UNICRON_GID`, defaulting to
`1000:1000` when unset or empty, so files and directories created in the
projects mount are owned by the host user running Unicron instead of root. The
`app` and `e2e-app` container entrypoint MAY start as root only to initialize
the selected named volume root and runtime passwd/group entries, then SHALL
drop privileges with `setpriv` before exec'ing the application. The `unicron`
runtime image SHALL default to UID/GID `1000:1000` and SHALL provide a writable
`/home/unicron` home (with `HOME` set to it) and runtime passwd/group entries
matching the actual numeric UID/GID so OpenSSH, OpenCode, git, OpenSpec, and
CodeGraph run without root. The e2e stub OpenCode server SHALL run as a host
process under the test runner identity, not inside an e2e image. `README.md`
SHALL document setting `UNICRON_UID`/`UNICRON_GID` from the host identity
(including `.env`), creating the host projects directory with user ownership,
and the one-time ownership migration for project trees and named volumes
created by an older root-running container.

The OpenCode global provider config mount SHALL use the non-root home path
`/home/unicron/.config/opencode/opencode.json` rather than
`/root/.config/opencode/opencode.json`.

#### Scenario: App runs as the configured host user

- **WHEN** Compose starts the `app` service with `UNICRON_UID` and
  `UNICRON_GID` set to the host user's ids (or unset, defaulting to
  `1000:1000`)
- **THEN** the long-running `unicron` and spawned OpenCode processes run as
  that UID/GID, not root

#### Scenario: Files written to the projects mount are host-owned

- **WHEN** the app or e2e services create or modify files under the mounted
  projects directory
- **THEN** the created files are owned by the host user's UID/GID on the host
  and are editable by that user

#### Scenario: Non-root home supports OpenCode configuration

- **WHEN** the app image runs as the non-root runtime user
- **THEN** `HOME` is `/home/unicron`, the home directories needed by tool
  caches are writable, and a provider config mounted at
  `/home/unicron/.config/opencode/opencode.json` is readable by OpenCode

#### Scenario: Arbitrary numeric runtime identity

- **WHEN** the app or e2e service starts as a configured UID/GID
- **THEN** passwd and group lookup resolve that identity with home `/home/unicron`, including for IDs absent from the baked account files, and OpenSSH can determine its local username without root privileges

#### Scenario: e2e Compose harness uses the runner identity

- **WHEN** the Compose e2e harness starts its services
- **THEN** it passes the test runner's UID/GID as `UNICRON_UID`/`UNICRON_GID`
  when the corresponding override is unset or empty, and preserves non-empty
  overrides

### Requirement: Runtime images carry OCI provenance metadata

The Dockerfile SHALL accept build arguments for source revision, source
location, version, and creation timestamp and SHALL emit standard OCI image
labels (`org.opencontainers.image.revision`, `org.opencontainers.image.source`,
`org.opencontainers.image.version`, `org.opencontainers.image.created`) on the
single runtime target `unicron`. When an argument is unset the image SHALL
carry a deterministic non-empty default (`unknown` or the crate version)
rather than omitting the label. The image labels SHALL be observable with
`docker image inspect` and SHALL identify the built revision and source when
provided.

#### Scenario: Provenance args become image labels
- **WHEN** the `unicron` image is built with explicit revision, source, version, and created build arguments
- **THEN** `docker image inspect` shows those values in the corresponding `org.opencontainers.image.*` labels

#### Scenario: Unset provenance args yield non-empty defaults
- **WHEN** the image is built without provenance build arguments
- **THEN** the OCI labels are still present with non-empty default values

#### Scenario: Runtime targets carry labels
- **WHEN** the `unicron` target is built
- **THEN** it carries the OCI provenance labels

### Requirement: Deployment documentation matches image contents

`README.md` SHALL accurately describe what the single `unicron` runtime image
contains and does not contain: it SHALL NOT claim that application-project SDKs
or build toolchains (such as OpenJDK or Maven) are installed in the image, and
SHALL document the single image target, the pinned bootstrap CLIs with the
bundled Node runtime, the OpenCode CLI, the pruned Lean runtime, the folded
PostgreSQL 17 and NATS server payloads, the non-root runtime user and
entrypoint privilege drop, the persistent OpenCode/Postgres/NATS volumes, the
absence of a separate init service/image, and how to pass build provenance
arguments when building images. It SHALL describe the e2e Compose profile as
using the same image with a host-run stub server, not a separate e2e image.

#### Scenario: README does not claim shipped application SDKs
- **WHEN** a reader checks the README's description of the runtime image
- **THEN** it states that application-project SDKs and build toolchains are not baked into the image and does not claim OpenJDK or Maven are installed

#### Scenario: README documents volumes and build provenance
- **WHEN** a reader seeks deployment guidance in the README
- **THEN** it documents the OpenCode named volumes, the UID/GID runtime identity, the folded database/broker services, the single image target, and the build provenance build arguments

#### Scenario: README matches the single-image layout
- **WHEN** a reader checks the README's container image and e2e sections
- **THEN** it describes one `unicron` runtime image used by every Compose service, no separate `projects-init`/`e2e`/`stub` image, and the host-run e2e stub
