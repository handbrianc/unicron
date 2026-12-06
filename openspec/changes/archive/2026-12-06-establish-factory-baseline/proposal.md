# Proposal — establish-factory-baseline

## Why

Software delivery is bottlenecked by staffing and velocity constraints across engineering, QA, and product. Unicron fills the gap with a "dark factory": agents drive the entire idea-to-production value chain, and humans step in only at defined escalation points. To operate a factory at all, it needs its control plane — a Kanban board that routes work to agents left-to-right, binds every ticket to the OpenCode/OpenChamber sessions doing the work, and enforces the factory's Definition of Ready (docs agreed before code) and Definition of Done (tests prove it). This change establishes that baseline; without it, no factory work can flow.

## What Changes

- **Rust workspace with a single `unicron` binary**: `unicron serve` runs the dashboard + API (Axum, Leptos SSR + WASM islands); further subcommands form the factory CLI.
- **Kanban board (web)**: left-to-right columns mapping the factory pipeline (idea → proposed → ready → implementing → verifying → done, plus blocked); story drill-down shows the ticket's OpenSpec proposal (INVEST format) and supplemental documentation; professional UI (design material to be supplied later).
- **Ticket management**: atomic tickets (no god modules, no 0/1-shot attempts), each bound to an OpenSpec change; DoR and DoD tracked as first-class ticket state.
- **Agent orchestration**: observer pattern over a message broker — agents subscribe to board state, each status column invokes the appropriate agent role, agents delegate to each other; a repeatedly failing loop escalates the ticket to blocked.
- **Human escalation**: the eight defined human-in-the-loop cases (proposal approval, initial architecture, high-risk changes/PRs/deployments, failing loops, failing tests, contradictory requirements) move a ticket to blocked; the board is where humans unblock it.
- **Session linkage**: every ticket links to the OpenCode session(s) driving it — live inline transcripts (OpenCode HTTP API) plus deep links to OpenChamber/OpenCode panels, visible while sessions are still generating.
- **Per-role model configuration**: unicron manages which LLM each agent role (planner, coder, reviewer, gatekeeper, …) uses; decision gates use the configured LLM for now (system-1 decision models come later).
- **Persistence and transport**: PostgreSQL for board state, tickets, specs, and session links; a message broker for observation and hand-off (NATS vs Redis chosen and justified in design).
- **Repo baseline**: MIT LICENSE, README, Docker Compose (app + Postgres + broker), Playwright E2E harness for the board.

## Capabilities

### New Capabilities
- `kanban-board`: the web board — columns, cards, blocked state, story drill-down into proposal and docs, live board updates.
- `ticket-management`: atomic tickets bound to OpenSpec changes; DoR/DoD state; escalation to blocked.
- `agent-orchestration`: broker-based observer pattern; per-column agent invocation; agent-to-agent delegation; failure-loop detection and escalation.
- `session-linkage`: OpenCode session binding per ticket; live inline transcripts; deep links to OpenChamber/OpenCode.
- `factory-configuration`: CLI and configuration — project binding, per-role model config, database/broker settings, bestpractices sidecar reference.

### Modified Capabilities

None — greenfield project; no existing capabilities.

## Impact

- **Code**: greenfield Rust workspace under `src/` (workspace crates for server, orchestration, session-linkage, config).
- **Dependencies (new)**: axum, leptos, tokio, sqlx (PostgreSQL), async broker client (NATS or Redis), serde, clap (CLI); dev: Playwright.
- **External systems**: PostgreSQL, message broker, OpenCode server (HTTP API for sessions), OpenChamber (deep links), bestpractices sidecar repo (read-only guardrails for agent skills/tools).
- **Ops**: Docker Compose stack; server binds to localhost; no auth in v0.
- **Explicitly later (not this change)**: GitHub PR automation for high-risk PR review and deploy gates (escalation cases 7–8 — the escalation *mechanism* ships, the GitHub integration follows), system-1 decision models replacing LLM gates, multi-project instances, dashboard authentication, enterprise deployment targets.
