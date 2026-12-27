# Design: Host tool bridge and approval-gated installation

## Decisions

### D1 — Host bridge process and Unix socket

A new `unicron host-bridge` subcommand runs on the machine hosting Unicron.
It listens on a Unix socket (default
`~/.local/share/unicron-host-tools/bridge.sock` on the host, mounted at
`/run/unicron-host-tools/bridge.sock` in Compose) and speaks newline-delimited
JSON one-request-per-connection. The app selects it when
`UNICRON_HOST_TOOLS_SOCKET` names a socket; otherwise it uses an in-process
direct host backend (the local `unicron serve` deployment already runs on the
host). The host bridge maps container project paths to host paths via
repeatable `--map <container-prefix>=<host-prefix>` arguments.

### D2 — Operations: probe, run, install

- `probe`: validate the tool name, resolve it on the host PATH (augmented with
  the host user's `~/.local/bin`), and when missing return an install plan from
  the detected package manager (`apt-get`, `dnf`, `yum`, `apk`, `pacman`) with
  a curated package mapping for common tools (`tar`, `zip`, `unzip`, `gzip`,
  `jar`, `java`, `javac`, `mvn`) and the tool name as fallback.
  `requires_approval` is true when installation needs a human (non-root and
  passwordless `sudo -n true` fails) or no supported manager exists.
- `run`: resolve the tool on the host, translate the working directory through
  the configured maps, execute argv without a shell, capture stdout/stderr and
  exit code. A missing tool returns a structured missing result plus the
  install plan. The `unicron host-exec` CLI prints a clear
  `UNICRON_HOST_TOOL_MISSING: <tool>` marker and exits 127.
- `install`: recompute the plan on the bridge (clients send only the tool
  name, never arbitrary package commands), run the manager's install command,
  prefixing `sudo` when non-root. A supplied sudo password is passed to
  `sudo -S -p ''` over stdin and is never echoed, logged, or persisted. After
  installation the tool is re-probed and reported.

### D3 — Agent-facing host commands

The runtime image installs `/usr/local/bin` shims for `tar`, `zip`, `unzip`,
`jar`, `java`, `javac`, and `mvn` that call `unicron host-exec <tool>`. Any
other host command can be invoked as `unicron host-exec <tool> [args...]`.
Prompt operating rules and the verdict protocol add
`unicron-verdict: host-tool-missing: <tool>`; agents do not mark a missing
host tool as a generic failure.

### D4 — Runner flow

`HostToolProvisioner` is an orchestrator port backed by the server's host tool
backend. On `host-tool-missing` the runner calls it during step completion:

- `AlreadyAvailable` / `Installed`: the step persists a non-failing
  `host_tool_ready` outcome and the runner republishes the same status
  trigger so the role retries without advancing.
- `ApprovalRequired`: the outcome carries the install request and the engine
  escalates to `blocked` with case `host_tool_installation`, preserving the
  prior status and attaching the typed request to `BlockInfo`.
- Error/no backend: existing failed-step handling records the failure.

### D5 — Approval endpoint and UI

`POST /api/tickets/{id}/host-tool/approve` and its Leptos server function
accept an optional `sudo_password` and call the backend install for the
ticket's blocked `host_tool` request. Success clears the block through the
normal resume path (which republishes the prior-status trigger); failure keeps
the ticket blocked and returns the error. The password lives only in the
request and stdin pipe: it is redacted from debug output and absent from
tickets, events, logs, and responses. The blocked drill-down renders tool,
packages, install command, an approve button, and a password input cleared
after submission.

### D6 — Migration and compatibility

Migration `0010_host_tool_installation.sql` widens the `blocked_case` and
`escalation_case` CHECK constraints to include `host_tool_installation`.
`BlockInfo`/`Escalation` gain serde-defaulted optional host-tool fields so
older stored JSON decodes unchanged.

## Risks

- Host package installation is privileged; the bridge exposes only curated
  tool-name-to-package plans, no arbitrary commands, and runs over a private
  Unix socket.
- Password handling is request-scoped; process listings and shell histories are
  avoided by piping stdin and executing argv directly.
- Compose deployments without a running host bridge fail clearly at
  `host-exec` instead of silently installing tools in the container.
