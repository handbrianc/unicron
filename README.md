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

1. Start the stack (Postgres + NATS + the unicron app):

   ```bash
   docker compose up -d
   ```

2. Initialize unicron for your factory project and serve the board:

   ```bash
   cargo run -- init
   cargo run -- serve
   ```

3. Open the board at <http://localhost:8080>.

For development, run only the infrastructure and the app locally:

```bash
docker compose up -d postgres nats
cargo run -- serve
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

## License

MIT — see [LICENSE](LICENSE).
