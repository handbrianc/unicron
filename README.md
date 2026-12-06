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

Prerequisites: Docker with Compose, a Rust toolchain (1.97+), and a running
[OpenCode](https://opencode.ai/docs) server.

1. Start the stack (Postgres + NATS + the unicron app, wired to the real
   orchestration stack):

   ```bash
   docker compose up -d
   ```

   Run Compose from the root of the project you want the factory to work on.
   The project is mounted at the same absolute path inside the app container,
   so the host OpenCode server and the app address the same files.

2. Open the board at <http://localhost:8080>.

For development against a factory project on your machine, run only the
infrastructure in Docker and the app locally:

```bash
docker compose up -d postgres nats
docker compose stop app 2>/dev/null || true   # free port 8080 if it is running
cargo run -- init --project /path/to/your/project
cargo run -- serve
```

`unicron init` writes `unicron.toml` (project binding, per-role models,
endpoints) and the role agent definitions into the project's
`.opencode/agents/`; `unicron serve` binds `127.0.0.1:8080` by default —
set `UNICRON_BIND` for a different port.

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

## License

MIT — see [LICENSE](LICENSE).
