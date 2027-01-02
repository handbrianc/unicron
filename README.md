# unicron

**Unicron** is a "Dark Factory" AI harness: an agent-driven software factory that
takes ideas to production with minimal human intervention. Work flows left to
right across a Kanban board; agents — driven through
[OpenCode](https://opencode.ai) — observe board state and hand work to each
other. Humans step in only at defined escalation points, which surface as
blocked tickets on the board.

> Status: baseline under construction (change `establish-factory-baseline`).
> The specification-driven plan lives in `openspec/`; the development workflow
> and conventions live in `AGENTS.md`.

## Quickstart

Prerequisites: Docker with Compose and a Rust toolchain (1.97+). An OpenCode
server is not one: `unicron serve` brings up OpenCode itself when nothing is
reachable at the configured endpoint (the Compose image ships the OpenCode v2
CLI), and reuses an already-running one otherwise.

1. Record your host UID/GID in `.env` (Compose reads it automatically; plain
   Compose defaults to `1000:1000` when unset, while `unicron up` uses your
   invoking host account with a non-root fallback) and start the stack
   (Postgres + NATS + the unicron app) through the host-side startup wrapper:

   ```bash
   printf 'UNICRON_UID=%s\nUNICRON_GID=%s\n' "$(id -u)" "$(id -g)" >> .env
   cargo run --release -- up -d
   ```

   `unicron up` is a host-side precondition around `docker compose up`: it
   creates a missing host projects directory (`UNICRON_PROJECTS_HOST_PATH`,
   default `~/projects`) with the configured runtime ownership, passes the same
   resolved `UNICRON_UID`/`UNICRON_GID` to Compose, checks the configured host
   tool bridge, starts a detached `unicron host-bridge` when it
   is not answering, waits for a real bridge probe, then forwards its arguments
   to `docker compose up` and preserves its exit status. A reachable bridge is
   reused. Plain `docker compose up -d` remains available when you manage the
   bridge yourself (see "Host tool bridge and installation approval" below),
   but Docker creates a missing bind source root-owned when you bypass the
   wrapper, so pre-create `~/projects` as yourself for that path.

   The app/e2e-app, postgres, and nats services start their entrypoint as root
   only long enough to prepare runtime identity state and their dedicated named
   volumes (`pgdata` and `natsdata` ownership is migrated; the `projects`
   volume root is initialized when selected), then drop privileges to
   `UNICRON_UID` / `UNICRON_GID` before running `unicron`, spawned OpenCode,
   PostgreSQL, and NATS. The container entrypoint never chowns host bind
   mounts: `unicron up` creates a missing host projects directory with the
   runtime UID/GID (or the invoking host account when unset, with a non-root
   `1000:1000` fallback for root) and leaves existing host directories and
   contents untouched. The long-running processes and project files they create
   under the projects mount are therefore owned by you on the host. If an older
   root-running container already created root-owned files in `~/projects`,
   chown the tree once before starting
   (`sudo chown -R "$(id -u):$(id -g)" ~/projects`).

   The app mounts a dedicated projects directory at `/projects`
   (`UNICRON_PROJECTS_ROOT`); the unicron checkout itself is not mounted, so
   nothing unicron-specific leaks into the projects the factory builds.
   By default that directory is the host's `~/projects` (the `projects` folder
   under the home directory of the machine running Compose). Set
   `UNICRON_PROJECTS_HOST_PATH` in `.env` to another host directory (absolute
   or `./` relative) — or to `projects` to use the Docker-managed named volume
   — and Compose bind-mounts it into the app and the read-only `lean-verifier`
   container at `UNICRON_PROJECTS_ROOT` (see "Project toolchains" below). Open
   the board at <http://localhost:8080> and create the first project from the
   create-project form: the name you type becomes the top-level folder
   (`/projects/<name>`) that unicron works on. Before any ticket work, unicron
   bootstraps the project: installs the role agent definitions, initializes
   git, initializes OpenSpec, indexes the project with CodeGraph and wires its
   OpenCode MCP entry, registers the `oh-my-opencode-slim` plugin in the
   project's OpenCode config, and runs OpenCode `/init` to create the
   project's own `AGENTS.md`. The active project persists across restarts;
   creating another project rebinds the factory at run time and the board shows
   only the active project's stories. Each project is an independent context:
   its tickets, OpenSpec changes, sessions, and code work stay in its own
   folder, and other projects' tickets are hidden and refused until that
   project is activated again from the board's project strip. Existing
   projects missing any
   bootstrap piece are backfilled before a ticket is created, a session opens,
   a trigger is re-derived, or a role step runs; a failed bootstrap refuses
   that work. To pin an existing directory as the factory project instead,
   set `UNICRON_PROJECT_PATH` and mount it into the `app` service.

   The board follows your operating system's light/dark color-scheme preference
   by default; use the **Dark mode** toggle in the topbar to override it. The
   choice is remembered in the browser across reloads and applied before paint.

   The container runs its own OpenCode server (spawned by `unicron serve`),
   whose sessions address the project through its volume path. Set
   `OPENCODE_PASSWORD` in a `.env` file to choose its browser password;
   when unset, unicron generates one and prints it once at startup. The
   factory ships a default model the bundled OpenCode catalog serves without
   credentials, so the planner runs out of the box; to run a different model,
   set `UNICRON_DEFAULT_MODEL` in the same `.env` file — no rebuild needed.

2. Open the board at <http://localhost:8080>.

### Container image

`Dockerfile` produces **one** runtime image target, `unicron`, built
`FROM scratch`. Build-only stages compile the static musl Rust binaries and
trunk WASM board assets and assemble the minimal payloads; every Compose
service (`app`, `postgres`, `nats`, `lean-verifier`, and the e2e services
`e2e-app` / `e2e-lean-verifier`) runs from that same `unicron:local` image,
selecting its role by entrypoint/command. There are no separate `app`,
`verifier`, `e2e`, `stub`, or `projects-init` images/targets, and no external
`postgres` or `nats` image is pulled.

The single image contains:

- the static `unicron` server and `intent-proof-verifier` binaries, board
  assets, baked config, CA certificates, git, SSH, bash/dash and basic POSIX
  verification utilities (`uname`, `cmp`, `od`, `base64`, `sha256sum`, `tee`,
  `diff`, ...), and `setpriv`;
- the OpenCode v2 CLI (shipped as published; it has no debug sections, and
  GNU stripping corrupts its Bun standalone payload so `opencode serve`
  breaks), the pinned OpenSpec 1.13.2 and CodeGraph 1.6.0 CLIs, and
  CodeGraph's bundled Node 24 runtime at `/usr/local/bin/node` (the image
  carries no Debian Node/npm package tree);
- the pruned Lean 4.37.0 verifier runtime under `/opt/lean` (custom minimal
  `Init` closure plus the minimal compiler IR needed by the embedded
  libraries; the full `Lean`/`Std` libraries and `.ilean` files are absent);
- a minimal PostgreSQL 17 payload (server/init/client binaries, core
  extensions, share/ICU/timezone data) without LLVM JIT or bitcode, plus the
  NATS server binary, so PostgreSQL and NATS run as services from the same
  image;
- `runtime-entrypoint`, `postgres-entrypoint`, and `nats-entrypoint` for
  runtime identity/volume initialization and privilege drop.

The image deliberately excludes e2e payload: there is no `stub_opencode`
binary, no baked `/app/factory` demo fixture, no e2e or dependency test
source/result files, no source maps or type declarations, no debug build
artifacts/debug symbols, no duplicate CodeGraph `tree-sitter-wasms` tree, no
unpruned Lean library, and no application-project SDKs such as OpenJDK or
Maven. The `e2e/` directory is excluded from the Docker build context, and the
e2e Compose services live behind the opt-in `e2e` profile so a plain
`docker compose up` never starts them. The built single image is
about 0.84 GiB of rootfs content (~1.23 GB reported by Docker's image store),
compared with the previous multi-image stack of several gigabytes.

The image defaults to non-root UID/GID `1000:1000`, with a writable
`/home/unicron` home (`HOME=/home/unicron`) and matching runtime passwd/group
entries. Compose runs the `app`/`e2e-app`, `postgres`, and `nats` entrypoints
as root only to prepare runtime identity state and their dedicated named
volumes: the app and postgres entrypoints write runtime passwd/group entries,
`postgres-entrypoint` and `nats-entrypoint` migrate `pgdata`/`natsdata`
ownership (including root-owned files left by former root-running containers),
and the `app` entrypoint initializes the `projects` named volume root only when
selected. They then drop privileges with `setpriv` to the configured
`UNICRON_UID`/`UNICRON_GID`; the container entrypoints never chown host bind
mounts (a missing host projects directory is created by `unicron up` before
Compose starts), and `postgres-entrypoint` and `nats-entrypoint` refuse a zero
runtime UID (`UNICRON_UID=0`) with an actionable error. The app and postgres
entrypoints generate entries for the actual numeric UID/GID before starting the command,
including for arbitrary
`docker run --user` identities, so OpenSSH also works with non-default
identities. Overriding the image
entrypoint bypasses this setup; a read-only container root filesystem must
provide a writable `/home/unicron` for it. `docker exec --user` does not rerun
the entrypoint: use the container's configured user, and rebuild and recreate
existing containers to pick up image or UID/GID changes. Build the runtime
directly with `docker build --target unicron .` (the default target is
`unicron`).

The `unicron` runtime image carries standard OCI provenance labels
(`org.opencontainers.image.revision`, `org.opencontainers.image.source`,
`org.opencontainers.image.version`, and `org.opencontainers.image.created`).
The `Dockerfile` declares global build arguments `BUILD_REVISION` (default
`unknown`), `BUILD_SOURCE` (default `unknown`), `BUILD_VERSION` (default
`0.1.0`), and `BUILD_CREATED` (default `unknown`). Compose maps them from the
optional environment variables `UNICRON_BUILD_REVISION`,
`UNICRON_BUILD_SOURCE`, `UNICRON_BUILD_VERSION`, and `UNICRON_BUILD_CREATED`
with the same defaults; pass `docker build --build-arg BUILD_REVISION=...`
(and likewise for the others) when building directly. For example:

```bash
UNICRON_BUILD_REVISION="$(git rev-parse HEAD)" \
UNICRON_BUILD_SOURCE="https://github.com/handbrianc/unicron" \
UNICRON_BUILD_VERSION="0.1.0" \
UNICRON_BUILD_CREATED="$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
docker compose build app
```

or directly:

```bash
docker build --target unicron \
  --build-arg BUILD_REVISION="$(git rev-parse HEAD)" \
  --build-arg BUILD_SOURCE="https://github.com/handbrianc/unicron" \
  --build-arg BUILD_VERSION="0.1.0" \
  --build-arg BUILD_CREATED="$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  -t unicron .
```

Inspect the labels with
`docker image inspect unicron:local --format '{{json .Config.Labels}}'`.

### OpenCode state volumes

The Compose `app` service persists OpenCode sessions, messages, and database
state in two named Docker volumes mounted at the non-root user's OpenCode
directories: `opencode-data` at `/home/unicron/.local/share/opencode` and
`opencode-cache` at `/home/unicron/.cache/opencode`. The volumes are created on
first `docker compose up -d` and survive app container recreation and
`docker compose down` (which removes containers but keeps volumes). The image
creates those directories writable by an arbitrary non-root UID/GID, matching
the `UNICRON_UID`/`UNICRON_GID` runtime identity. The provider config bind
mount at `/home/unicron/.config/opencode/opencode.json` stays outside these
volumes and is not shadowed by them. To reset OpenCode state, remove the
volumes with `docker compose down -v` (this also removes the Compose named
volumes `pgdata`, `natsdata`, `projects`, and the verifier sockets); plain
`docker compose down` preserves them. PostgreSQL persists its data in `pgdata`
at `/var/lib/postgresql/data` (the postgres entrypoint fixes that dedicated
volume's ownership before dropping privileges); NATS persists JetStream data
in `natsdata` at `/data` (the NATS entrypoint migrates the dedicated volume's
ownership, including root-owned files left by former root-running NATS
containers, before dropping privileges).

The opt-in `e2e` Compose profile uses the same `unicron:local` image and
separate named volumes `e2e-opencode-data` and `e2e-opencode-cache`, so e2e
runs never share or corrupt the production OpenCode state; neither e2e
service starts under a plain `docker compose up -d`. The stub OpenCode server is
not a Compose service or image: `e2e/compose-global-setup.ts` builds and runs
`stub_opencode` on the host as the test runner, and the shared factory
directory is mounted at the same absolute path (`E2E_FACTORY_DIR`, defaulting
to `${PWD}/e2e/.compose-factory`) on the host and in `e2e-app` /
`e2e-lean-verifier`. The e2e app reaches the host stub through
`host.docker.internal` (`OPENCODE_BASE_URL=http://host.docker.internal:4097`
by default). The host stub binds only the Docker bridge gateway address
(override `E2E_STUB_HOST_IP` if needed), so containers reach it through
`host.docker.internal` while LAN hosts cannot reach the stub; it never binds
`0.0.0.0`.

### Project toolchains

The single `unicron` image is deliberately stack-agnostic: it carries Unicron
itself, the OpenCode CLI, Unicron's own bootstrap tooling (`git`, `openspec`,
`codegraph`, using CodeGraph's bundled Node runtime; there is no Debian
Node/npm payload), the pruned Lean 4.37.0 runtime for isolated intent proofs,
the folded PostgreSQL 17 and NATS server payloads used by the Compose
services, and general-purpose POSIX verification utilities (`uname`, `cmp`,
`od`, `base64`, `sha256sum`, `tee`, `diff`, ...). It does not bake application-project SDKs or build
tools (OpenJDK, Maven, Python, Go, ...); Node is present only as the runtime
for the pinned bootstrap CLIs, not as a project toolchain guarantee. Agent
shell commands run inside whichever OpenCode server executes the session, so
the project's stack belongs to that execution environment:

- **Host toolchain** — run OpenCode on the host with the project's SDKs on
  `PATH`. For Compose, choose an `OPENCODE_PASSWORD` and start OpenCode on
  an interface reachable from Docker, not just `localhost`:

  ```bash
  read -r -s -p "OpenCode password: " OPENCODE_PASSWORD; echo
  export OPENCODE_PASSWORD
  opencode serve --hostname 0.0.0.0 --port 4096
  ```

  Restrict access to that port with a firewall; `0.0.0.0` listens on all
  host interfaces. Set the same `OPENCODE_PASSWORD` in Compose's `.env`
  and set `OPENCODE_BASE_URL=http://host.docker.internal:4096`. The local
  development flow below binds to localhost and cannot be reused for this
  route on Linux.
- **Project image** — run OpenCode inside a container built from the
  project's own Dockerfile/image with its toolchain installed, mounting the
  project root at the same absolute path Unicron uses, and set
  `OPENCODE_BASE_URL` to that server.

#### Host tool bridge and installation approval

The runtime image installs `/usr/local/bin` shims for common host commands
(`tar`, `zip`, `unzip`, `jar`, `java`, `javac`, `mvn`) that call
`unicron host-exec <tool>`; any other host command can be run explicitly as
`unicron host-exec <tool> [args...]`. Under Compose these execute on the Docker
host through a host-side bridge process. The bridge runs on Linux, macOS, and
Windows hosts: Unix sockets are the Linux default, while an authenticated TCP
transport covers macOS/Windows and Docker Desktop where host socket bind mounts
are unreliable.

**Compose automatic startup (`unicron up`):** start the stack through the
host-side wrapper instead of calling `docker compose up` directly:

```bash
cargo run --release -- up -d
# or, with the binary installed:
unicron up -d
```

Before `docker compose up` starts containers, `unicron up` resolves bridge
settings from the host process environment and `./.env` (it does not read
Compose override files for these settings): a non-empty process environment
value wins, and a process variable that is present but empty overrides `.env`
and falls back to the default (matching Compose's `:-` interpolation).
Unquoted and double-quoted `.env` values support Compose-style variable
interpolation (`${VAR}`, `$VAR`, and defaults such as `${VAR:-fallback}`);
single-quoted values stay literal (with `\'` escaping an apostrophe).
Malformed interpolation errors name the variable key without echoing values
or tokens.

- Projects map: `UNICRON_PROJECTS_ROOT` (default `/projects`) to
  `UNICRON_PROJECTS_HOST_PATH` (default `~/projects`; `~` and relative paths
  resolve on the host). If `UNICRON_PROJECTS_HOST_PATH=projects` selects the
  named Docker volume, no host map is passed and a warning explains that host
  tools cannot access project files on a named volume.
- Linux/Unix socket default: host socket
  `UNICRON_HOST_TOOLS_HOST_SOCKET` when set, otherwise
  `${UNICRON_HOST_TOOLS_HOST_DIR:-~/.local/share/unicron-host-tools}/<path of UNICRON_HOST_TOOLS_SOCKET relative to /run/unicron-host-tools>`
  (`UNICRON_HOST_TOOLS_SOCKET` defaults to
  `/run/unicron-host-tools/bridge.sock`). Subdirectories under that mount are
  preserved; a container socket outside the mounted directory (or containing
  `..`) is refused unless `UNICRON_HOST_TOOLS_HOST_SOCKET` names the exact
  host path. `UNICRON_HOST_TOOLS_TOKEN`, when non-empty, is passed to the
  bridge and must not have leading or trailing whitespace.
- TCP mode: when `UNICRON_HOST_TOOLS_TCP` is non-empty (for example
  `host.docker.internal:7890`), `UNICRON_HOST_TOOLS_TOKEN` MUST be non-empty
  without surrounding whitespace. The host bridge binds
  `UNICRON_HOST_BRIDGE_TCP` when set (its port MUST match the port in
  `UNICRON_HOST_TOOLS_TCP`), otherwise `127.0.0.1:<port>` derived from the
  container-facing port; a wildcard bind is probed through loopback. Windows
  has no Unix sockets and therefore requires this TCP configuration;
  macOS/Docker Desktop should use it because host socket bind mounts are
  unreliable there.

`unicron up` first probes the configured bridge using the real bridge
protocol. If it answers and reports the same path map, the bridge is reused. A
bridge started with different maps, or an older bridge that does not report
its maps, fails with an instruction to restart the bridge before Compose
starts containers. If the endpoint rejects authentication or returns a
protocol error, `unicron up` fails with that error instead of replacing the
live bridge; a replacement is launched only when the endpoint is confirmed
missing or refused (a refused Unix endpoint must be a real socket, so a
non-socket file at the path is left untouched and fails). Startup is serialized
by a `<host-tools-dir>/bridge.lock` cross-process lock and re-probed under that
lock before spawning, so concurrent wrappers reuse one listener. Otherwise the
wrapper launches the current `unicron` executable as a detached
`unicron host-bridge` process (Unix `setsid`, Windows detached creation
flags), appends its output to `<host-tools-dir>/bridge.log`, records its PID in
`<host-tools-dir>/bridge.pid`, and waits up to 15 seconds for a probe response
before invoking `docker compose up`. Each readiness response is verified
against the resolved path map, and a mismatched or rejected response cleans up
the spawned child. An early bridge exit, bind failure, or timeout fails
`unicron up` with the endpoint and log path and does not start containers.
Bridge logs and PIDs are diagnostics only: a stale PID is never treated as a
running bridge. Docker termination by signal on Unix maps to exit status
`128 + signal`.

`docker-compose.yml` mounts
`${UNICRON_HOST_TOOLS_HOST_DIR:-~/.local/share/unicron-host-tools}` at
`/run/unicron-host-tools`; pre-create that host directory as the runtime user
(Docker creates a missing bind source root-owned) if you use a manual bridge.
Set `UNICRON_HOST_TOOLS_HOST_DIR`/`UNICRON_HOST_TOOLS_SOCKET` together if the
socket lives elsewhere (or set `UNICRON_HOST_TOOLS_HOST_SOCKET` to the exact
host path). `unicron serve` also probes a configured external bridge once at
startup and logs a warning with remediation if it is unreachable, without
failing startup. A local `unicron serve` process runs on the host already and
uses its in-process host backend without a bridge.

**Linux (Unix socket, manual/fallback):** start the bridge as the same user
that owns the socket directory, mapping the container projects root to the
host projects folder:

```bash
mkdir -p ~/.local/share/unicron-host-tools
cargo run --release -- host-bridge \
  --socket ~/.local/share/unicron-host-tools/bridge.sock \
  --map /projects="$HOME/projects"
```

**macOS and Windows (authenticated TCP):** pick a shared secret, configure
`UNICRON_HOST_TOOLS_TCP` and `UNICRON_HOST_TOOLS_TOKEN` in `.env` or the host
process environment (not only in a Compose override, since automatic
`unicron up` startup reads `./.env` and the host environment), then let
`unicron up` start the bridge. For a manual start, run the bridge with `--tcp`
and the same `UNICRON_HOST_TOOLS_TOKEN`. For example, on macOS:

```bash
export UNICRON_HOST_TOOLS_TOKEN="$(openssl rand -hex 24)"
cargo run --release -- host-bridge \
  --tcp 127.0.0.1:7890 \
  --map /projects="$HOME/projects"
# add to .env or export in the host environment:
#   UNICRON_HOST_TOOLS_TCP=host.docker.internal:7890
#   UNICRON_HOST_TOOLS_TOKEN=<the same secret>
```

On Windows (PowerShell), with the project folder mapped through WSL/Docker
Desktop:

```powershell
$env:UNICRON_HOST_TOOLS_TOKEN = -join ((1..24) | ForEach-Object {
  ("{0:x2}" -f (Get-Random -Maximum 256)) })
cargo run --release -- host-bridge `
  --tcp 127.0.0.1:7890 `
  --map /projects=C:\Users\you\projects
# add to .env (or configure in the environment):
#   UNICRON_HOST_TOOLS_TCP=host.docker.internal:7890
#   UNICRON_HOST_TOOLS_TOKEN=<the same secret>
# then start the stack with: cargo run --release -- up -d
```

Bare `unicron host-bridge` on Windows defaults to `127.0.0.1:7890` and still
requires a non-empty token. If a container cannot reach a loopback-bound
bridge, set `UNICRON_HOST_BRIDGE_TCP=0.0.0.0:7890` (or the Docker gateway
address) and firewall the port: the token is a bearer secret sent over
plaintext TCP, so never expose the bridge port on an untrusted network. TCP
mode refuses to start without a token, refuses requests with a missing or
mismatched token without executing anything, and never logs the token.
Configure these values in `.env` or the host process environment alongside
`UNICRON_HOST_TOOLS_TCP`; automatic `unicron up` startup does not read Compose
override files, so if you place them only in a `docker-compose.override.yml`,
also export them for `unicron up` or use a manual bridge. The `app` service
forwards both environment variables.

When a required host tool is missing, `unicron host-exec` exits 127 and prints
`UNICRON_HOST_TOOL_MISSING: <tool>`; agents report
`unicron-verdict: host-tool-missing: <tool>`. Host install requests are
executable-scoped: the requested name must be a single safe executable
basename, and language names, capability or package labels, target triples
(for example `wasm32-unknown-unknown`), version strings, paths, and
non-identifier names are rejected with named validation errors and create no
install plan or escalation. A request is grounded in the ticket's canonical
environment preflight (`environment-preflight.json`) or a targeted host probe:
a tool the preflight records available resolves without blocking or
provisioning, while an executable recorded unavailable proceeds to the
install path. Unicron collects every executable the preflight identifies
unavailable plus the reported tool, resolves each through the host bridge, and
omits tools already available or installed automatically; if nothing remains
it retries the role step without blocking. Otherwise the ticket moves to
`blocked` with case `host_tool_installation`; its drill-down summarizes the
missing tools in one list, showing each tool's packages and install command or
manual-install guidance, requests permission to install them on the host,
offers an **Approve installation** button when a planned install exists, and
shows a sudo password field only when credentials are needed. On Unix the
password is piped to `sudo -S` for the planned installs and is never
persisted, logged, or returned; approval installs every planned tool and
resumes the ticket only when no manual-installation items remain, otherwise it
keeps the ticket blocked listing the remaining manual items or the failure
error.

The bridge detects the platform package manager — `brew`/`port` on macOS,
`scoop`/`winget`/`choco` on Windows, `apt-get`/`dnf`/`yum`/`apk`/`pacman` on
Linux — maps common tools to explicitly curated candidate packages (`openjdk`,
`maven`, `node-playwright`, etc.), and runs argv without a shell, exposing only
validated tool names, never arbitrary install commands. Before a candidate is
proposed, the bridge verifies it exists and is installable through the
manager's own read-only catalog query (for example `apt-get -s install`), so
packages that do not exist on the host are never requested, and snap
transitional shims (such as Ubuntu's `chromium-browser`/`firefox` apt packages
that fail when `snapd` cannot run or pull `snapd`) are rejected for package
plans. When no distro package verifies, the bridge looks up the best supported
way to install the
tool: a verified package-manager alternative first (`cargo install` for a
crates.io package such as `wasm-bindgen-cli`, or `npm install -g` for a
registry package such as `playwright`), and other means second through manual
guidance naming the proper method (for example the official Google Chrome
`.deb` or the rustup installer) without fabricating a package command. An
executable with no known curated mapping is refused with manual-install
guidance and no install plan instead of falling back to the raw tool name;
when it is identified missing it appears in the blocked summary for manual
installation on the host. `cargo`/`npm`, Homebrew, and Scoop install without
elevation and run automatically; Windows `winget`/`choco` plans are
approval-gated with no password field because UAC/elevation cannot be driven
through stdin (an elevation failure keeps the ticket blocked with the manager
error). Host PATH
lookup includes common macOS Homebrew/MacPorts locations and Windows
Scoop/Chocolatey/WindowsApps directories; Windows resolves `.exe`/`.cmd`/`.bat`
via `PATHEXT` and runs `.cmd`/`.bat` shims through `cmd.exe`; `--map` accepts
POSIX or Windows absolute host paths (`C:\...` or `\\server\share`).

For either route, mount the same project root at the same absolute path in
OpenCode, `app`, and `lean-verifier`: sessions and proof requests use absolute
paths. The Compose stack takes both the host bind source and the container
root from the environment, so no `docker-compose.yml` edits are needed. For
example, to keep projects in `/home/user/projects` on the host and address the
same absolute path in every container, set in `.env`:

```dotenv
UNICRON_PROJECTS_HOST_PATH=/home/user/projects
UNICRON_PROJECTS_ROOT=/home/user/projects
```

The Compose app, e2e app, PostgreSQL, and NATS entrypoints drop to the host
UID/GID from `UNICRON_UID` and `UNICRON_GID` (default `1000:1000`); set them in
`.env` to `$(id -u)`/`$(id -g)` when your host user is not 1000 so the
long-running processes can write the projects mount and created files stay
host-owned. `postgres-entrypoint` and `nats-entrypoint` refuse a zero UID
(`UNICRON_UID=0` exits with an actionable error), and the e2e harness never
passes a zero UID/GID. The host-run e2e stub
runs directly under the test runner identity (falling back to `1000:1000` when
the runner or override is root). `unicron up` creates a missing host projects
directory with the configured runtime ownership before Compose starts and
passes that resolved identity to Compose, so first-start dashboard project
creation works without a manual `chown`; plain `docker compose up` still needs
the host directory pre-created as yourself (Docker creates a missing bind
source root-owned). Existing host directories and contents are never chowned;
`chown` existing project trees created by an older root-running container once.

`UNICRON_PROJECTS_HOST_PATH` is the host-side bind source; unset or empty
defaults to `~/projects` on the host running Compose (Compose expands `~` to
the host's home directory). Use an absolute path, a `./` relative path, or
`projects` to keep the Docker-managed named volume `projects`. For a host bind
source, `unicron up` creates the directory only when it is missing, owned by
the configured `UNICRON_UID`/`UNICRON_GID` when set (or the invoking host
account's UID/GID when unset, falling back to non-root `1000:1000` for root
invocations), passes the same resolved values to Compose, and fails with
actionable guidance if that ownership cannot be applied (reserved maximum IDs
are rejected). Existing host bind directories and contents are left untouched; set
`UNICRON_PROJECTS_HOST_PATH=projects` only for the named volume path, which
skips host directory creation. There is no separate `projects-init` service or
init image: the `app` entrypoint starts as root only long enough to set
**only the named volume root** ownership to `UNICRON_UID:UNICRON_GID` when
`projects` is selected (including for a fresh empty volume), writes the
runtime passwd/group entries, and then drops privileges to run the app. It
never recursively changes existing projects or touches a host bind mount, and
host bind sources are never chowned by the entrypoint. The entrypoint runs for
`docker compose run --no-deps app` too, so named-volume initialization works
there as well.

Upgrades from the former named-volume default do not move data into the new
`~/projects` default. Set `UNICRON_PROJECTS_HOST_PATH=projects` to keep using
the existing Compose project's volume. For existing root-owned contents, or
after changing UID/GID, stop the app and back up the volume before explicitly
transferring ownership of **all** its contents:

```bash
docker compose stop app
docker compose run --rm --no-deps --user 0:0 \
  --entrypoint /bin/sh app -ec \
  'chown -R "${UNICRON_UID:-1000}:${UNICRON_GID:-1000}" "${UNICRON_PROJECTS_ROOT:-/projects}"'
docker compose up -d
```

This affects every file in that named volume, not host bind mounts or
OpenCode's separate state volumes. Review ownership before running it; migrate
those state volumes separately if the runtime UID/GID changes.
`UNICRON_PROJECTS_ROOT` is the in-container projects root
(default `/projects`) and the verifier's allowlisted root
(`UNICRON_LEAN_VERIFIER_ROOTS`). The app mounts the projects source there
writable and `lean-verifier` mounts the same source read-only there. Setting
only `UNICRON_PROJECTS_HOST_PATH` exposes the projects on the host at that
location while the containers keep using `/projects`; set
`UNICRON_PROJECTS_ROOT` to the same host path when an external host OpenCode
server must address projects by the same absolute path. Keep the other
environment settings and socket mounts in both services; the verifier mount
must remain read-only.

`docker-compose.yml` interpolates `OPENCODE_BASE_URL` from the environment
(default `http://0.0.0.0:4096`, its own spawned server) and maps
`host.docker.internal` to the host, so an operator override or `.env` can
point the app at a host or project-image OpenCode without rebuilding the
Unicron image. An external OpenCode server requires matching credentials
(`OPENCODE_USERNAME`/`OPENCODE_PASSWORD`) as described below.

For development against a factory project on your machine, run only the
infrastructure in Docker and the app locally:

```bash
docker compose up -d postgres nats
docker compose stop app 2>/dev/null || true   # free port 8080 if it is running
cargo run -- init --project /path/to/your/project
cargo run -- serve
```

`unicron serve` runs the persisted stack: board state lives in Postgres and
orchestration over NATS, so it needs both endpoints configured (`unicron
init` writes working defaults to `unicron.toml`; the environment —
`DATABASE_URL`, `NATS_URL` — wins) and reachable, and it refuses to start
with an actionable error otherwise. It binds `127.0.0.1:8080` by default
(set `UNICRON_BIND` for a different port) and starts an OpenCode server on
the configured endpoint
(default `http://localhost:4096`) when none is reachable there — set
`UNICRON_OPENCODE_AUTOSTART=0` to opt out and `UNICRON_OPENCODE_BIN` to
choose another binary. Bare names use `PATH`; relative paths are resolved
against the directory where `unicron serve` starts. An already-running
OpenCode is reused as-is.

More knobs tune the running factory without a rebuild:
`UNICRON_PG_MAX_CONNECTIONS` (Postgres connection-pool size, default 5; size
it for expanded worker pools), `UNICRON_RUNNER_POLL_MS` (how often role runners
poll for work, in milliseconds, default 250), and `UNICRON_ROLE_WORKERS`
(comma-separated bounded per-role worker counts, for example
`planner=4,product_designer=4,gatekeeper=4,implementer=2,ux_researcher=2`).
Roles not named keep their defaults: planner 3, every other role 1. Planner
entries are bounded to 1..=4; every other role to 1..=8. Empty entries are
ignored; malformed entries, unknown roles, duplicates, missing/non-integer/zero
counts, and out-of-range values refuse startup with an error naming
`UNICRON_ROLE_WORKERS` and the offending role or value. The legacy
`UNICRON_PLANNER_WORKERS` (planner only, default 3, range 1..=4) remains
accepted for compatibility and, when set, takes precedence for the planner
role; its existing error messages still name that variable. Every role runner
over one role's durable consumer shares the same project step locks, so a
raised pool overlaps artifact steps safely while mutating steps still serialize
per project.
`UNICRON_PLANNER_MODEL` optionally overrides only the planner role's model
reference (for example `litellm/deepseek-ai/DeepSeek-V4-Flash#low`); other
roles keep the instance default `UNICRON_DEFAULT_MODEL` or their own
`[roles.<role>]` model. `UNICRON_DEFAULT_MODEL` accepts the same `#low`
variant suffix; setting it to the low variant lowers turn latency for every
role that does not have its own override.
`UNICRON_TERMINAL` controls the dashboard's **Host shell** terminal and is
enabled by default when unset or blank; accepted values are case-insensitive
`1`/`true`/`yes`/`on` to force-enable and `0`/`false`/`no`/`off` to
force-disable, and any other value refuses startup naming the variable. When
no explicit environment value applies, the persisted dashboard **Host shell
opt-out** setting applies (default off/not opted out, so the terminal stays
enabled); an explicit environment value takes precedence over the persisted
setting. The topbar terminal control opens an interactive `bash` PTY in the
environment of the Unicron server process itself — the local machine for
`unicron serve`, or the `app` container under Compose — as the Unicron user,
inheriting its working directory and environment. The terminal requires a
same-origin browser WebSocket (``/api/terminal``) whose `Host` and `Origin`
are in the server's trusted-host allowlist: loopback names/IPs (and the
configured bind IP) by default, plus comma-separated hosts from
`UNICRON_TERMINAL_ALLOWED_HOSTS` when the dashboard is reached through a LAN
hostname/IP. When the dashboard binds a non-loopback address, startup warns
that anyone reaching it can execute arbitrary commands as the Unicron user.
The dashboard has no authentication in v0, so explicitly disable the terminal
(persisted opt-out or `UNICRON_TERMINAL=0`) on untrusted networks. The
terminal panel uses locally vendored xterm.js assets served by the dashboard
(no external network); closing the panel terminates its shell. This is not a
shell on the Docker host outside the container — use the host tool bridge, the
host toolchain, or the host OpenCode route above for host commands.
`UNICRON_LEAN_VERIFIER_SOCKET` points the app to the verifier's private Unix
socket; it is required to accept intent proofs. The worker's
`UNICRON_LEAN_BIN` selects the Lean binary (the Compose image pins Lean 4.37.0
under `/opt/lean`). Proofs run in the dedicated
`lean-verifier` container, which has no network, a read-only project mount,
and bounded CPU, memory, process, and scratch resources. Authored Lean runs
as a separate unprivileged user and cannot modify the root-owned checker
inputs. Authored proof sources are wrapped in Lean module mode, imported
privately by the checker, and rejected if they declare macros, syntax
extensions, meta commands, or module/prelude headers; axiom reporting runs in
a separate trusted module whose search path excludes the authored proof
module, so proof macros cannot override `#print axioms` (wrapped axiom-list
reports are reassembled and validated). The verifier keeps its root start
(needed to drop authored Lean
privileges) and read-only project mount, so it never writes into the project;
its private Unix socket is owned by the app runtime UID/GID
(`UNICRON_UID`/`UNICRON_GID`, default `1000:1000`) so the non-root app can
connect. The verifier service communicates with the app over that socket; a
missing service fails closed. Each verification has a 120-second
deadline. The verifier's task prompt names the exact project-relative paths
for `test-results.json`, `intent-proof.json`, and `proofs/IntentProofs.lean`
under `openspec/changes/<change-id>/`, and a retry after a refused Definition
of Done carries the previous failure summary so the agent can fix the
missing or misplaced artifact. The prompt also requires each claim's
`theorem` field to hold only the bare Lean identifier declared inside
`namespace UnicronProofs` (never a namespace-qualified name), clarifies that
multiple claims may share one `outcome_id` when they prove distinct aspects
of that outcome and have unique claim ids and theorem names, and directs the
proof module to set `set_option maxRecDepth 100000` after the imports and
before the namespace so `by decide` over long statements/evidence does not hit
Lean's default recursion-depth limit; an invalid theorem field fails closed
with a reason naming the expected bare form. The prompt also states that Lean
verification is project-agnostic — Unicron supplies the Lean toolchain and
embedded `Unicron.Intent` / generated `UnicronGenerated` modules for any
project — so the agent writes the proof artifacts and does not search the
project or toolchain for Lean or try to run it itself. The proof result is
labelled as an evidence-binding proof (fixed `proof_kind: "evidence_binding"`,
defaulting legacy results to the same kind): Lean binds manifest claim
metadata, artifact SHA-256 digests, and recorded suite outcomes together, and
does not prove the runtime behavior or correctness of the built software.

The Definition of Ready requires a canonical environment preflight
(`openspec/changes/<id>/environment-preflight.json`, written from read-only
probes with no package installs or project mutation) and a verification plan
(`verification-plan.json`). The plan declares `browser_facing`, names exact
unit and integration commands, an optional distinct `host_e2e` harness (Node
or fake-DOM etc.), and a browser `e2e` suite when `browser_facing` is true;
every planned suite records `command`, `runnable`, string `evidence` that
cites the preflight, repository-relative `test_paths`, and a plain-string
`environment` summary. The gate parses the preflight, requires a non-empty
schema/environment and probed tools covering every planned suite executable,
and refuses blocker disagreement: a recorded-unavailable executable with a
`runnable: false` plan is refused naming the suite and blocker, never treated
as runnable. A browser-facing plan whose browser E2E is not runnable is
refused unless the ticket carries a recorded human browser-verification waiver
approving manual browser smoke, in which case the plan records the manual smoke
plan instead of claiming browser E2E ran; non-browser browser `e2e` may be
omitted or explicitly not applicable. Planner and gatekeeper prompts carry the
bounded preflight summary and state the exact snake_case JSON shape; the
reader still accepts common agent aliases (`testPaths`, `capabilityEvidence`,
`browser_e2e`, list-valued evidence/paths, and an object environment rendered
as a summary). A corrected plan or preflight on disk is re-derived on reconcile
for a refused `ready` ticket, so it unblocks instead of waiting forever.

Recorded suite results carry an explicit status (`executed`, `inapplicable`,
`not_run`, `manual`, or `unspecified`), repository-relative evidence paths, a
repository-relative `output_ref`, and optional residual risk; `executed` passes
must include real evidence and output references, `not_run`/`manual`/
`unspecified` never satisfy the Definition of Done, `inapplicable` is allowed
only for non-browser suites with a justification and recorded residual risk,
and browser `e2e` is always browser E2E: an executed pass declares its browser
engine and repository-relative browser-runner evidence, and a host/fake-DOM
harness recorded as `e2e` is refused. Host `host_e2e` and browser `e2e` stay
distinct at plan and results level. Browser-facing tickets
(`browser_facing: true`) satisfy browser verification at Done either with an
executed passing browser E2E or with a recorded human decision; the decision
is recorded only through the dashboard/human action (`POST
/api/tickets/{id}/browser-verification`, status `manual_smoke_passed` with a
repository-relative evidence path or `waived` with a non-empty reason), never
from agent-authored test results or verdict text. Missing decisions and
outstanding manual smoke refuse Done naming browser verification unmet, while
non-browser tickets skip that requirement. The verifier prompt includes the
ticket's recorded human browser-verification decision and exempts unavailable
browser E2E from its required failed verdict when a valid human sign-off or
waiver satisfies the gate. The verifier prompt directs repeatable tests and
evidence logs into repository paths (for example
`openspec/changes/<id>/evidence/`), never `/tmp`.

### Human browser verification credentials

Human browser-verification sign-off/waiver actions require an authorization
credential configured through `UNICRON_HUMAN_CREDENTIALS`: one or more
comma-separated `actor=credential` grants, with a non-empty actor and a
credential of at least 16 characters. Missing, blank, or malformed values leave
human actions unauthorized (fail closed, returning 401). Under Compose, set it
in the host shell or the Compose `.env` file; the `app` service forwards it
into the unicron server container:

```bash
# .env (or host environment) — choose a long random secret:
UNICRON_HUMAN_CREDENTIALS=alice=<at-least-16-character-secret>
# Multiple grantors: UNICRON_HUMAN_CREDENTIALS=alice=<secret1>,bob=<secret2>
```

Only the unicron server reads the variable; every server-spawned child
process (OpenCode/agent processes, host-tool commands including the direct
host-tool backend, project git/OpenSpec/CodeGraph commands, and terminal
shells) has it stripped from its environment, so agent sessions never receive
the credential values. On Linux, `unicron serve` (and
`unicron host-bridge`) also set `prctl(PR_SET_DUMPABLE, 0)` at startup, so the
kernel denies same-UID agent processes access to the server's
`/proc/<pid>/environ` (and ptrace/memory reads) even though the bundled image
runs agents and the server under the same UID (1000). The server keeps its
parsed grants in memory and continues to read its own environment normally.
On non-Linux platforms the `/proc` dumpability boundary does not apply, but
child-environment stripping still does. Record a decision by sending the matched
credential as an HTTP bearer token in the `Authorization` header to
`POST /api/tickets/{id}/browser-verification`:

```bash
curl -X POST http://localhost:8080/api/tickets/<ticket-id>/browser-verification \
  -H 'Authorization: Bearer <credential>' \
  -H 'Content-Type: application/json' \
  -d '{"status":"waived","summary":"browser runtime unavailable","waiver_reason":"no browsers in this environment"}'
```

Use `status: "manual_smoke_passed"` with a repository-relative `evidence_path`
(for example `openspec/changes/<change-id>/evidence/manual-smoke.md`) for a
manual smoke sign-off, or `status: "waived"` with a non-empty `waiver_reason`
for a waiver. The actor bound to the credential is recorded in the ticket
audit trail; requests without a matching `Authorization: Bearer <credential>`
header are refused with 401.

Every non-terminal, non-blocked status has a governing agent role, and tickets
advance left to right through the board's full lifecycle chain:
`idea` → `ux_researcher` → `product_designer` → `proposed` → `ready` →
`implementing` → `frontend_engineer` → `data_engineer` → `ai_ml_engineer` →
`platform_engineer` → `security_engineer` → `technical_writer` → `verifying` →
`devops_release_engineer` → `site_reliability_engineer` → `support_engineer` →
`privacy_compliance_engineer` → `done`. `blocked` stays the human-escalation
lane and `done` is terminal; neither invokes an autonomous agent. The factory
has sixteen agent roles: the four existing roles (`planner`, `implementer`,
`verifier`, `gatekeeper`) and twelve specialist status agents named for their
columns (`ux_researcher`, `product_designer`, `frontend_engineer`,
`data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`,
`technical_writer`, `devops_release_engineer`, `site_reliability_engineer`,
`support_engineer`, `privacy_compliance_engineer`), with per-role model
configuration, installed agent definitions, and NATS durable consumers.

Every status agent first performs a quick tool-free needfulness determination
for its role and ticket: needed means valuable outcomes will occur if the
agent works through to conclusion of its role's goal before handoff to the
next status on the board, justifying the time and tokens to support the work.
It answers `unicron-needfulness: needed` or
`unicron-needfulness: not-needed: <reason>`. When a role judges the ticket not
needed, no memory or role work runs, no files are modified, the runner records
the skipped decision and reason in the step audit and counts no failure, and
the ticket advances to the next status through the existing skipped-step path
without performing that role's deliverable. A protocol violation (missing
marker, missing assistant message, errored run) fails the step. Gates stay at
their stage boundaries: the Proposal gate on leaving `idea`, the Definition
of Ready on `ready` → `implementing`, and the Definition of Done on
`privacy_compliance_engineer` → `done`; a skip cannot cross an unmet gate.

The four statuses after `verifying` (`devops_release_engineer`,
`site_reliability_engineer`, `support_engineer`, `privacy_compliance_engineer`)
are artifact/documentation stages: their agents produce records,
specifications, plans, docs, and evidence only, and must not modify
application implementation, tests, runtime configuration, or verification
artifacts after verification, so the verified suites stay valid. The runner
enforces this by snapshotting protected project files around each
post-verification step; a completed or skipped step that changes protected
files (or `test-results.json`, `intent-proof.json`, `verification-plan.json`,
`proofs/`, `evidence/built_code.rs`, or `evidence/test_code.rs`) fails as a
`post_verification_change` step instead of advancing. Allowed changes are
markdown documentation and non-protected artifacts under the ticket's linked
change directory.

Before opening the final-status role session (`privacy_compliance_engineer`),
the runner refreshes `test-results.json` and the intent proof from the
ticket's project root and checks the non-lifecycle Definition of Done inputs;
when they fail, it records the DoD refusal and failed step without opening a
privacy session or recording a skipped privacy action. When the final
non-terminal status step completes or skips with every Definition-of-Done
input except the project lifecycle satisfied, Unicron runs an idempotent
post-Done lifecycle before advancing into `done`: it removes verified ELF
core-dump files under the project root (never evidence), runs `openspec
archive <change-id> --yes --json` and verifies the archived change/synced
specs, verifies project Lean intent proofs (the ticket's linked change proof
is mandatory; unrelated active/archived proof failures are recorded as
advisory `proof_failures` without blocking this ticket, and unchanged proof
inputs are cached by change fingerprint), updates the project's CodeGraph
index (`codegraph sync`, or `codegraph init --yes` when absent), refreshes
project guidance by running OpenCode `/init` against the project root and
preserving/updating the managed `<!-- unicron:lifecycle:start -->` block in
`AGENTS.md`, and commits the result with the Unicron identity. The lifecycle
report records the baseline commit sha, verified/proof failure change ids,
and committed head sha, is stored on the ticket, shown in the drill-down, and
any failure refuses `done` and becomes a failed final-status step. The verifier
step in `verifying` attaches recorded suite results and verifies the change's
intent proof before handing off along the chain; every completed or skipped
final status step refreshes `test-results.json` and re-verifies the intent
proof from the ticket's project root before lifecycle and the Definition of
Done gate, so repaired artifacts unblock final-status retries and human
resumes and missing or invalid inputs fail closed. The Definition of Done gate
evaluates those refreshed inputs at the final transition into `done`. The instance
default model is a third: `UNICRON_DEFAULT_MODEL` overrides `[defaults]`
`model` in `unicron.toml` (an empty value means unset); `unicron config
check` reports which layer — environment, file, or built-in default —
supplied the effective model. The planner role is additionally overridable
through `UNICRON_PLANNER_MODEL`, which beats `[roles.planner].model` without
changing any other role; empty means unset. Model references accept an
optional `#<variant>` suffix selecting an OpenCode V2 model variant (for
example `litellm/deepseek-ai/DeepSeek-V4-Flash#low`), applied at session
creation and model switches; the runner records the variant as the step's
task effort. The shipped Compose/baked configuration sets the planner role to
`opencode/deepseek-v4.1-flash-free#low` so planner turns run at lower
reasoning effort out of the box, and the Compose app service passes
`UNICRON_PLANNER_MODEL` through for deployments using a gateway model. Legacy `selection_model` keys under `[defaults]` and
`[roles.<role>]` remain parseable but are ignored; `unicron config check`
warns for each ignored key naming the key and provenance and reports no
effective selection model. Every role step runs on its configured task model
with no selection turns or model switches. The built-in default is
`litellm/deepseek-ai/DeepSeek-V4-Flash`, the factory's LiteLLM gateway model:
an instance that runs on it (no file or environment model configured) needs
the `litellm` provider configured in OpenCode, while the Compose stack's baked
configuration keeps a credential-free model so it runs out of the box.

When the effective default names a gateway model, the OpenCode server that
resolves it needs that provider configured. On the host this is the usual
global config (`~/.config/opencode/opencode.json`). The Compose `app`
container ships none and factory projects carry none, so its sessions fail on
every attempt with `run errored: Model unavailable: <provider>/<model>` (three
failures trip the escalation and block the ticket) until the container's
OpenCode learns the provider. Write a provider-only config outside the repo
and bind-mount it read-only at the non-root container user's global path,
`/home/unicron/.config/opencode/opencode.json` (the app runs as the host
UID/GID with `HOME=/home/unicron`):

```yaml
# docker-compose.override.yml — compose reads it automatically (gitignored)
services:
  app:
    volumes:
      - /home/you/.config/unicron/opencode.json:/home/unicron/.config/opencode/opencode.json:ro
```

```jsonc
// /home/you/.config/unicron/opencode.json — keep it provider-only
{
  "$schema": "https://opencode.ai/config.json",
  "providers": {
    "litellm": {
      "name": "LiteLLM",
      "package": "aisdk:@ai-sdk/openai-compatible",
      "settings": {
        // the gateway's OpenAI-compatible endpoint; OpenCode also accepts
        // "{env:VAR}" substitutions here
        "baseURL": "http://litellm.internal.example.com:4000/v1",
        "apiKey": "sk-..."
      },
      "models": {
        // the model id exactly as the gateway serves it (GET /v1/models)
        "GLM-5.3-Flash": { "modelID": "GLM-5.3-Flash", "name": "GLM-5.3-Flash" }
      }
    }
  }
}
```

`docker compose up -d` applies the mount without a rebuild (the bind mount
lands on container recreate). If sessions still fail, check that the mount
landed (`docker compose exec app cat
/home/unicron/.config/opencode/opencode.json`) and that the gateway hostname
resolves inside the container (`docker compose exec app getent hosts
<gateway-host>`).

The factory project binding resolves at startup in this order: an explicit
`UNICRON_PROJECT_PATH` (pin), the persisted active project (a project created
from the dashboard, stored in Postgres), `[project] path` in `unicron.toml`,
and none — unbound is legal when a projects root is configured
(`[projects] root`, overridden by `UNICRON_PROJECTS_ROOT`): the board then
offers project creation. With neither a binding nor a root, startup is
refused naming both surfaces. Projects are created with the dashboard's
create-project form or `unicron project create <name>`: the name is the
top-level folder under the root, validated (`A-Za-z0-9._-`, no leading
separator) and refused when the folder exists. Each created project is
bootstrapped before it binds: `.opencode/agents/` with the sixteen role
definitions, an initialized OpenSpec workspace (`openspec/config.yaml`,
commands/skills),
`.git/`, `.codegraph/` (index) with a CodeGraph MCP entry in
`opencode.jsonc`/`opencode.json`, the `oh-my-opencode-slim` plugin registered
in that project OpenCode config's `plugins` array (added only when absent,
preserving existing settings; OpenCode auto-installs the package from npm when
the project location loads), and a project-specific `AGENTS.md` written by
OpenCode `/init` (then CodeGraph's block appended). No unicron-specific
markdown, specs, or repo files ever enter it: `AGENTS.md` comes from the
project's own `/init` run, not from the unicron checkout or the bestpractices
sidecar. Bootstrap failures roll a new folder back before it binds or
persists; an existing project whose backfill fails refuses ticket creation,
session opening, and agent work until the missing pieces can be created.
Projects are listed under the board's project strip (and `GET /api/projects`)
and can be activated with `POST /api/projects/{name}/activate` (or the
`activate_project` server function): activation validates the name, bootstraps
missing pieces, persists and swaps the active binding, and refreshes the board
to that project's own tickets. Only the active project's tickets are visible or
actionable; ticket detail, mutations, sessions, transcripts, reconcile, work
gates, and role steps refuse or skip tickets from other projects, and change-id
reservation de-collides only within the target project. Unbound boards show no
tickets.

OpenCode v2 always answers behind HTTP basic auth. A spawned server runs
with the environment's `OPENCODE_PASSWORD` when one is set, and otherwise
with a generated one that unicron prints once at startup. Browser-facing
URLs never need the password: the dashboard reverse-proxies its OpenCode
server and authenticates proxied requests with the credentials it already
holds. Reusing an already-running server whose password you did not choose
yourself? Set `OPENCODE_PASSWORD` (and `OPENCODE_USERNAME` if it is not
`opencode`) to what that server expects — unicron needs them for its API
calls and passes them to the proxy the same way.

The dashboard is the browser's single origin for the factory: a live
session's "open in OpenCode" link is a same-origin URL
(`/opencode/?session={id}`), and the dashboard reverse-proxies every request
it does not claim itself to the OpenCode server — the web UI, its API, and
its SSE event feed all work through it, from any machine that can reach the
board, with OpenCode's port left unpublished. Closed sessions remain in the
drill-down with their durable transcript but no longer show the dead deep
link, because OpenCode deletes them when the ticket finishes. The `/opencode/`
mount's trailing slash keeps OpenCode's relative UI assets under that prefix;
the proxy strips the prefix before forwarding so the session page and its
scripts/WASM load fully. Proxied HTTP requests and WebSocket upgrades translate
a same-origin browser `Origin` to the upstream OpenCode origin, so OpenCode's
terminal ticket endpoints and interactive terminal WebSockets work through the
dashboard origin from any dashboard host or IP; cross-origin Origins stay
untranslated. Non-WebSocket upgrades are refused with an explicit 501, and an
unreachable OpenCode answers 502. The factory project's
OpenSpec documents are served too, read-only and confined to `openspec/`,
at `/api/files/openspec/{path}` — where the board's factory-rule links
point. `unicron init` and `unicron status` report OpenCode the same way:
when its direct URL is not published on this machine, they check it
through the dashboard's proxy instead.

`unicron init` writes `unicron.toml` (project binding, per-role models,
endpoints), installs the sixteen role agent
definitions into the project's `.opencode/agents/` (fresh definitions deny
unused media generation, browser control, interactive questions, and
subagents while keeping read/search/edit/shell/skill/web/Code Mode/MCP tools;
existing hand-tuned definitions are preserved unless `--force` is given; a
missing definition is backfilled before ticket work during bootstrap), and
bootstraps the project (git, OpenSpec, CodeGraph,
the `oh-my-opencode-slim` plugin registration, and OpenCode `/init` for
`AGENTS.md`); it therefore needs the toolchain
(`git`, `openspec`, `codegraph` on `PATH`) and a reachable OpenCode server
for the project-facing parts. The Compose image ships pinned
`@fission-ai/openspec@1.13.2` and `@colbymchenry/codegraph@1.6.0` with
CodeGraph's bundled Node runtime (no Debian Node/npm), the OpenCode v2 CLI,
the pruned Lean runtime, folded PostgreSQL/NATS binaries, and
git/CA/bootstrap/verification tools (`awk`, `cmp`, `od`, `base64`,
`sha256sum`, and friends) so project creation works out of the box.
Application-project SDKs and build toolchains (such as OpenJDK, Maven, Python,
or Go) are not baked into the image: run sessions against a host or
project-image OpenCode server that provides the project's stack (see "Project
toolchains"). With a server running, the CLI drives the same factory the board
shows:

```bash
cargo run -- project create my-app   # create a project on the projects root
cargo run -- ticket create "Add a sleep timer" --change add-sleep-timer
cargo run -- ticket list
cargo run -- status        # config summary + ticket counts and blocked reasons
```

Creating a ticket on the board is guided: the form asks for a goal,
constraints, and acceptance criteria — the details and context the planner
needs. With no OpenSpec change id given, the server derives one from the
title (de-collided against existing changes), reserves
`openspec/changes/<id>/` for the ticket, and hands the reserved change plus
that intake to the planner, which drafts `proposal.md` (INVEST format), the
atomic task breakdown, and any supplemental documentation there. Once the
draft lands on disk, the ticket links it and advances to `ux_researcher` so
each status agent can evaluate needfulness in turn. Proposal approval stays
with you at the Definition-of-Ready gate unless the dashboard's **Auto-approve
proposals** toggle is on: the persisted `auto_approve_proposals` setting
(`GET`/`POST /api/settings`, default off) makes Unicorn automatically record
proposal approval when a proposal is linked or drafted and sweep existing
pending proposals (including blocked `proposal_approval` tickets, which return
to their prior status). Automatic approvals are attributed to the system
actor, not a human; turning the setting off restores the human approval gate.
The CLI's `ticket create` still creates title-only tickets.


### PRD discovery

When a project is bound, the board renders a PRD discovery panel that accepts
requirement documents in Markdown (`.md`, `.markdown`), PDF (`.pdf`), Word
(`.docx`), PowerPoint (`.pptx`), Excel (`.xlsx`), draw.io (`.drawio`,
including compressed diagram pages), web (`.html`, `.htm`, `.xhtml`), and XML
(`.xml`) formats. The browser uploads the files to `POST /api/prd/discovery`
as multipart form data with file parts named `files`; `GET
/api/prd/discovery/{id}` returns a stored discovery. The upload request
verifies the proof and stores the manifest as a preview without creating
tickets synchronously; the reconcile loop then automatically promotes
unpromoted groups in evaluated work order, in controlled batches whose
constituent idea count is at most 32, refilling only while the active project
has at most eight unfinished tickets and broker role queues are below the
pending guard. Atomic idea candidates remain the Lean proof layer; the server
derives deterministic broader ticket groups over them (bounded to at most 8
related ideas with compatible phase/stage scope), exposes each group and its
member relationships on the discovery API/board, and promotes one `idea`
ticket per group carrying every member intent statement, all covered intent
constraints, all acceptance criteria, and a bounded group source excerpt.
Selecting any idea member selects and promotes its whole group. The board
shows evaluated rank/stage, grouped promotion progress, and that processing
continues automatically with no selection required. An optional collapsed
manual override still lets the operator select candidates and `POST
/api/prd/discovery/{id}/promote` with a JSON body `{"idea_ids":["…"]}` to
promote the selected groups and get the updated discovery record (at most 32
selected candidate ids per request; empty, unknown, or unverified selections
are refused, and re-promoting already promoted ids/groups or legacy tickets
recorded without group fields is idempotent). Uploads are
bounded (at most 20 files, 20 MiB per file, 64 MiB total, 2000 extracted
document intents, and 512 drafted idea candidates) and fail closed with a
named reason for unsupported or legacy formats (`.doc`/`.ppt`/`.xls`), empty
files, corrupt archives or XML, and oversized inputs; rejected uploads create
no manifest or tickets.

The server extracts normalised text and deterministic atomic requirement
intents with source locators, then retains only intents that would result in
a tangible outcome: application/source code or behavior, test code and QA
artifacts, explicitly requested documentation, application assets
(sprites/images/audio/fonts/textures/media/copy), configuration/build
scripts, schemas, APIs/endpoints/CLI, UI screens/layouts, or data/log/report
artifacts. Metadata and navigation rows, table headers, document-meta prose,
narrative/lore descriptions, definitions/glossary rows, test-case (`TC-…`)
rows, acceptance-test scenario fragments (`Scenario:`, `Given …`, `When …`,
`Then …`), and purely aspirational or experiential statements (for example
"The game MUST be fun" or "Players SHOULD feel immersed") are excluded;
Markdown table rows are retained only when they carry an uppercase normative
modal (`MUST`, `MUST NOT`, `SHALL`, `SHALL NOT`, `SHOULD`, `SHOULD NOT`,
`MAY`). New uploads use extraction version 2, which additionally excludes
glossary definitions, RFC-2119/meta-language explanations, reference-only and
metadata rows before tangible filtering while retaining concrete implementable
requirements that mention standards/RFCs; stored manifests carry their
extraction version so version-1 manifests still re-extract/verify unchanged.
Markdown and extracted office/web/PDF text are
reconstructed into logical blocks before atomization: wrapped paragraphs and
list continuations join, blank lines keep paragraphs separate, common bullet
markers (including Unicode bullets) are recognised, and fenced code blocks,
table delimiter rows, horizontal rules, and headings are skipped. XML
requirement elements and draw.io node labels drive explicit intents when
present; otherwise normative statements, list/table rows, and a non-empty
paragraph fallback apply. If no uploaded document yields a tangible intent,
discovery refuses with a named reason before creating any manifest or idea
ticket. Under the bestpractices requirements-to-epics
(`vol-16-requirements-to-epics`) and story-mapping (`vol-17-story-mapping`)
guidance, it drafts one atomic idea candidate per unique retained requirement
statement (equivalent case/punctuation/whitespace variants deduplicate to one
idea whose `covers` lists every matching source intent), so every retained
document intent is covered by exactly one idea and each
idea's intent statement equals the document statements it covers. Each idea receives
a deterministic summarized title: Markdown table/link/emphasis/code noise,
ID/priority columns, and normative boilerplate are stripped to a concise
human-readable phrase (bounded to 72 characters). Ideas are evaluated in a
deterministic work order: explicit phase/step/milestone labels first, then
dependency stage — foundation/legal constraints, core simulation/mechanics,
presentation/content, platform delivery, verification, documentation — with
source order of covered intents breaking ties within a stage. Stage evidence
uses whole-word matches from the candidate title and requirement subject
(acceptance/id/priority columns excluded), so incidental words cannot reorder
work; existing verified manifests evaluate the same way without rewriting
idea ids or invalidating proofs. API candidates carry their 1-based
`work_order`, `work_stage`, and `work_rationale`, and drafting, promotion, and
persisted ticket ranks follow that evaluated order.

Before candidates become tickets, the server stores the raw uploaded bytes
and manifest under the bound project's
`openspec/prd-discovery/<discovery-id>/` and verifies the discovery in Lean 4
against those actual stored sources. Verification recomputes each source's
SHA-256 digest, re-extracts the retained tangible document intents from the
stored bytes, and
generates evidence, `by decide` theorems over the embedded
`Unicron.PrdDiscovery` library, and a trusted checker that rejects axioms
outside `propext`, `Quot.sound`, and `Classical.choice`. The kernel-checked
theorems prove that all document intents are covered exactly once, that
every idea covers only declared intents, that every idea is non-empty, and
that every idea's intent statement matches every covered document statement.
Generated evidence resolves covered intent ids to numeric intent indexes and
canonical statement ids, and encodes each complete canonical statement key as
an injective `Nat` hex literal so the kernel coverage and statement-match
checks compare exact canonical keys in linear time without reducing
byte-array string equality for every cover. The
checker must emit `UNICRON_PRD_DISCOVERY_VERIFIED <discovery-id>`; a
missing/refused proof, unavailable Lean verifier, or timeout fails closed.
The proof result (with theorem names, source bindings, and any failure
reason) is persisted in the manifest.

Verified groups are promoted to `idea` tickets automatically in evaluated
work order (batches whose constituent idea count is at most 32 as admission
capacity allows) or through explicit selection; promotion skips groups
containing ids/legacy anchors already recorded as promoted. Each promoted
ticket carries all member idea intents as its intake goal, all covered source
references (file, locator, intent id) as constraints, all group acceptance
criteria as acceptance, a bounded group source excerpt, a reserved OpenSpec
change id, a persisted project `work_order` rank matching the promoted
sequence, and legacy anchor `idea_id` plus `idea_ids`/`group_id` in created
ticket records. Tickets persist
`work_order` (migration `0014`, exposed on ticket summaries; legacy rows fall
back to creation order). Up to `UNICRON_ACTIVE_TICKETS` unfinished, non-blocked
tickets in a project's work order form the active window (default 3;
environment-only, accepted range 1..=8). Status-trigger publication, server
work admission (which refuses tickets outside the window with `out_of_order`
and duplicate in-flight steps with `step_in_flight`), manual session opening,
and reconcile all use the same active window; a `blocked` ticket does not
occupy a slot or pause later tickets. When a slot frees (a ticket reaches
`done` or leaves `blocked`), the next eligible ticket(s) are triggered. The
project write lock still serializes mutating role steps until per-ticket
worktree isolation lands; artifact roles can overlap on different changes.
A refused proof creates no tickets and returns a `prd_discovery` gate refusal
with the unmet criteria. In the production stack the proof runs through the
isolated Lean verifier worker socket (`UNICRON_LEAN_VERIFIER_SOCKET`,
protocol kind `prd_discovery`) and refuses when that socket is not configured;
the in-memory test harness injects the structural predicate verifier instead.

### Factory throughput and observability

Project steps coordinate through a reader/writer project lock: artifact-only
roles (`planner`, `ux_researcher`, `product_designer`, `gatekeeper`) hold a
shared lock and may overlap on separate tickets, while mutating roles take an
exclusive lock for the step and its apply/lifecycle/commit work; a busy
project queues the trigger in a fair lock order instead of acknowledging and
dropping it, rechecking ticket status after the wait. Role work runs with
bounded per-role concurrency: the server starts `UNICRON_ROLE_WORKERS` runners
per role over that role's durable consumer (comma-separated `role=count`
entries; defaults are planner 3 and every other role 1, planner capped at 4
and other roles at 8), and the legacy `UNICRON_PLANNER_WORKERS` still
overrides only the planner. Every worker of a role shares the same project step
locks and per-project `.unicron` memory mutex, so batched tickets no longer
serialize behind a single runner per role. Reconcile re-derivation applies
per-ticket/status exponential backoff (15 s base, doubling to a 6-hour cap,
deterministic jitter, reset on status or `updated_at` change); a
pending-queued marker suppresses immediate republishing of an unchanged ticket
whose trigger may still be queued or unstarted (about 15 minutes), and
reconcile skips publishing for a role whose consumer pending backlog is at or
above the bounded limit (8) while capping publishes per pass. The default
`UNICRON_RECONCILE_MS` cadence is 5 s. The NATS `unicron` stream retention is
bounded (256 MiB, 500,000 messages, 24 h) on creation and is tightened in
place for an older unbounded stream.

Role steps reuse the latest open OpenCode session for the same `(ticket,
role)` across retries and status reappearance when its model matches; a
persisted `last_step_at` marker tracks in-flight work (legacy rows fall back
to `opened_at`). Closed, closing, model-mismatched, or remote-gone sessions
open a fresh session instead; each step snapshots the transcript and terminal
`done`/`blocked` finalization closes a reused session once. Manual session
opening still creates a fresh session.
Each role session receives the full deduplicated ticket context (including a
bounded PRD source excerpt carried on verified PRD-promoted tickets and the
step ask) once in the tool-free needfulness prompt; the follow-up task prompt
references that earlier turn instead of repeating the context, while still
carrying protocol, operating rules, guardrails, preflight, and role blocks.
Planner prompts include a shared project-level preflight summary from
`.unicron/environment-preflight.json`, refreshed after a planner completion,
and prohibit sibling-change scans or full PRD manifest/source dumps.

Step audits record `step_duration_ms`, `queue_wait_ms`, and a transcript
turn-latency summary (assistant turns, p50/p90/max gaps) in addition to the
existing bestpractices fields; the runner logs those timings. `GET
/api/metrics` reports the active project, ticket totals per status, oldest
non-terminal age per status, and NATS stream/consumer queue metrics.

## Architecture

- `crates/core` — domain types, lifecycle routing state machine, DoR/DoD gates, persistence
- `crates/config` — `unicron.toml` configuration (project binding, per-role models)
- `crates/opencode-client` — typed client for the OpenCode HTTP API
- `crates/orchestrator` — NATS JetStream orchestration, agent roles, escalations
- `crates/server` — Axum + Leptos board (SSR + islands), SSE live updates
- `unicron` (bin) — CLI: `init`, `serve`, `ticket`, `status`, `config check`

The specification-driven development workflow lives in `openspec/`; agent
guardrails and best practices come from the companion
[bestpractices](https://github.com/handbrianc/bestpractices) project, which
unicron references read-only. Its Markdown documents are indexed into
documents and selectable pieces with a deterministic SHA-256 library
fingerprint. Before any other work, every status agent makes a quick,
tool-free needfulness determination for its role and ticket (whether the work
adds value that justifies the time and tokens): it answers
`unicron-needfulness: needed` or
`unicron-needfulness: not-needed: <reason>`. A not-needed answer skips role
and memory work without modifying files and hands off to the next lifecycle
agent when gates allow; a protocol violation fails the step.

Each agent's guardrails are deterministic sidecar bundles, never in the
Unicron checkout. The bestpractices sidecar publishes `bundles.json` (schema 1)
with a `universal` piece list and a `roles` map from role slugs to piece-id
lists; Unicron validates manifest entries against the indexed library,
deduplicates ids preserving order, applies ancestor subsumption, and enforces
hard caps before writing (`universal` ≤ 20 pieces/8,000 chars, role ≤ 25
pieces/10,000 chars, combined ≤ 40 pieces/18,000 chars; fail closed without
truncation). The manifest bytes and resolved bundles are part of the
deterministic fingerprint so manifest-only changes invalidate memory. The
sidecar repository owns publishing `bundles.json`; a missing or invalid
manifest fails closed with `bestpractices_bundle` until the sidecar publishes
it (Unicron never edits sidecar content or keeps a divergent guardrail copy).
`<project>/.unicron/memory/base.md` renders resolved universal pieces and
`<project>/.unicron/memory/<role>.md` renders the role's non-base pieces, both
schema 2 Markdown with metadata (scope, role slug, fingerprint, piece markers,
body SHA-256 and base-body digest on role overlays) plus verbatim bodies;
valid files are reused and stale, schema 1, missing, mismatched, or corrupt
files are rebuilt atomically after git exclusion. A valid empty universal or
role bundle writes an empty-body metadata file. The full indexed library is
materialized at `<project>/.unicron/bestpractices/library.md` with the current
fingerprint for optional bounded reading on demand; a materialization failure
logs a warning and still delivers the task prompt. `.unicron/memory` and
`.unicron/bestpractices` are excluded through `.git/info/exclude`; lifecycle
commits and post-verification snapshots skip `.unicron`, and tracked lookup or
memory files are refused.

On each needed run Unicron resolves the current bestpractices library
(re-checking local source metadata/content digest and reusing the parsed
library and resolved bundles until a document or `bundles.json` changes, or
checking a remote sidecar's HEAD revision and reusing the cached library and
bundles until it changes), resolves and validates the bundles, and builds or
reuses base + role memory deterministically with no LLM selection turn and no
selection-model switch; the entire role step runs on the configured task
model. Bundle, memory-write, memory-root, or
bestpractices-refresh failures fail the step with their named stage, deliver
no task prompt, and preserve valid memory. Task prompts carry the full ticket
context once (identical current-state and supplemental documentation
deduplicated), the base + role guardrails under a stable prefix ordered as
verdict protocol and operating rules before guardrails, preflight summary,
ticket context, and step asks. Operating rules cover tool batching, bounded
output, no large multi-file dumps, no re-reading prompt guardrails, bounded
lookup-library reads only on demand, and repository-only evidence/harness
paths; retry prompts carry the latest failure summary and reuse compact
memory/preflight without broad re-discovery. Planner asks annotate each
`tasks.md` task with a single owner and keep surfaces non-overlapping; role
asks and seeded agent definitions state ownership boundaries for implementer,
frontend engineer, and technical writer, including recorded minimal stubs and
skip-path behavior. Task prompts require a plain final verdict line, and the
parser tolerates one matching pair of inline-code backticks around a
recognized verdict line.

Role steps report a compact compliance report of at most eight
`unicron-practice:` lines in the form `applied — <evidence>` or
`waived — <reason>` naming only the step's kept piece ids. Unknown ids,
duplicate ids, malformed lines, and lines beyond the cap are recorded as
audit warnings without being accepted or changing a valid verdict; a step
with kept pieces and no compact report is flagged once as missing instead of
marking every piece individually. Verifier steps keep mandatory separate QA
adherence parsing. Every sidecar `src/` document, including the
role-foundations volume, is selectable; the sidecar repository's own
`AGENTS.md` and any fixed baseline text are never injected into prompts,
memory files, or projects. The bestpractices audit records the needfulness
decision, library fingerprint and bundle manifest identity, base/role memory
paths and reused/rebuilt flags, kept pieces, omitted duplicates, total kept
characters, accepted compact attestations, warnings, the single missing-report
flag, and QA adherence; legacy records keep their selection/budget fields
deserializable and render safely with no budget lines or per-piece missing
flags. The planner is directed to pin exact dependency, plugin, and named
toolchain versions in `design.md`, or the project-provided resolution rule, so
downstream roles do not re-research them.
A spawned OpenCode server runs from a neutral empty working directory so a
checkout's `AGENTS.md` is not ambient guidance.

Live transcripts read from OpenCode keep showing collapsible reasoning parts
from the live session, but the persisted transcript mirror stores only
assistant text, structured tool calls, and execution run markers — raw
reasoning is not mirrored — and the mirrored fallback response omits reasoning
entries (including pre-existing rows) while retaining prompts, assistant text,
tool calls, and run markers. Assistant tool and shell entries are captured
with name, status, bounded args, bounded/redacted output, exit code (when the
tool metadata reports one), truncation flag, an `opencode://` reference to the
full OpenCode payload, and error detail; credentials and token patterns are
redacted before storage. Fallback responses reconstruct structured tool parts
(with exit, truncation, and reference fields) instead of flat placeholders.
Snapshots also add one explicit ticket-context entry (title, status, change,
intake, proposal/current-state excerpts, bounded) when the ticket carries
meaningful context.
The transcript pane also shows each assistant turn's model and effort level
(the OpenCode `#variant`, or `default` when absent), and renders
`model-switched` entries as a from → to change of model and effort. Stop
snapshots retain this metadata so the closed-session fallback shows it too.
Tool parts render exit codes, truncation markers, and full-output references
alongside bounded output. The transcript pane displays entries newest-first so
the most recent message stays at the top as a session runs.

## Development

```bash
cargo build
cargo test
cargo fmt
cargo clippy
```

CI (`.github/workflows/ci.yml`) runs on pull requests targeting `main` and
pushes to `main`: Rust formatting, workspace and hydrate clippy, workspace
tests, strict OpenSpec validation, the Playwright dev suite, and single-image
composition/provenance checks.

The BDD features under `e2e/features/` are generated into Playwright tests by
`bddgen` before `cd e2e && npm test`; server-side runtime BDD scenarios run as
`cargo test -p unicron-server --test project_isolation_bdd`.

The server crate's two render configurations are mutually exclusive:
default features build the Axum server (`ssr`), and the WASM islands
build is `cargo clippy -p unicron-server --no-default-features --features
hydrate --lib` (what `Trunk.toml` drives for the browser bundle). Don't
combine them — `--all-features` fails to compile by design (the Leptos
client runtime panics in SSR paths when `hydrate` is compiled into the
server).

## License

MIT — see [LICENSE](LICENSE).
