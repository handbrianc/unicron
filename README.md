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

1. Start the stack (Postgres + NATS + the unicron app):

   ```bash
   docker compose up -d
   ```

   Run Compose from the root of the project you want the factory to work on.
   The project is mounted at the same absolute path inside the app container;
   the container runs its own OpenCode server (spawned by `unicron serve`),
   whose sessions address the project through that path. Set
   `OPENCODE_PASSWORD` in a `.env` file to choose its browser password;
   when unset, unicron generates one and prints it once at startup. The
   factory ships a default model the bundled OpenCode catalog serves without
   credentials, so the planner runs out of the box; to run a different model,
   set `UNICRON_DEFAULT_MODEL` in the same `.env` file — no rebuild needed.

2. Open the board at <http://localhost:8080>.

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
choose another binary. An already-running OpenCode is reused as-is.

Two more knobs tune the running factory without a rebuild:
`UNICRON_PG_MAX_CONNECTIONS` (Postgres connection-pool size, default 5) and
`UNICRON_RUNNER_POLL_MS` (how often role runners poll for work, in
milliseconds, default 250). Both expect a positive integer; an unparsable
value refuses startup with an error naming the variable. The instance
default model is a third: `UNICRON_DEFAULT_MODEL` overrides `[defaults]`
`model` in `unicron.toml` (an empty value means unset); `unicron config
check` reports which layer — environment, file, or built-in default —
supplied the effective model.

OpenCode v2 always answers behind HTTP basic auth. A spawned server runs
with the environment's `OPENCODE_PASSWORD` when one is set, and otherwise
with a generated one that unicron prints once at startup — that is the
password the board's OpenCode deep links ask for in the browser. Reusing an
already-running server whose password you did not choose yourself? Set
`OPENCODE_PASSWORD` (and `OPENCODE_USERNAME` if it is not `opencode`) to
what that server expects.

`unicron init` writes `unicron.toml` (project binding, per-role models,
endpoints) and the role agent definitions into the project's
`.opencode/agents/`. With a server running, the CLI drives the same factory
the board shows:

```bash
cargo run -- ticket create "Add a sleep timer" --change add-sleep-timer
cargo run -- ticket list
cargo run -- status        # config summary + ticket counts and blocked reasons
```


## Architecture

- `crates/core` — domain types, pipeline state machine, DoR/DoD gates, persistence
- `crates/config` — `unicron.toml` configuration (project binding, per-role models)
- `crates/opencode-client` — typed client for the OpenCode HTTP API
- `crates/orchestrator` — NATS JetStream orchestration, agent roles, escalations
- `crates/server` — Axum + Leptos board (SSR + islands), SSE live updates
- `unicron` (bin) — CLI: `init`, `serve`, `ticket`, `status`, `config check`

The specification-driven development workflow lives in `openspec/`; agent
guardrails and best practices come from the companion
[bestpractices](https://github.com/handbrianc/bestpractices) project, which
unicron references read-only.

## Development

```bash
cargo build
cargo test
cargo fmt
cargo clippy
```

The server crate's two render configurations are mutually exclusive:
default features build the Axum server (`ssr`), and the WASM islands
build is `cargo clippy -p unicron-server --no-default-features --features
hydrate --lib` (what `Trunk.toml` drives for the browser bundle). Don't
combine them — `--all-features` fails to compile by design (the Leptos
client runtime panics in SSR paths when `hydrate` is compiled into the
server).

## License

MIT — see [LICENSE](LICENSE).
