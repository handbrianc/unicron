# Design — establish-factory-baseline

## Context

Greenfield Rust workspace (currently hello-world). The factory drives a target project's OpenSpec flow; unicron is the harness around it: board, tickets, agents, and session visibility. External systems are fixed by the baseline: PostgreSQL, a message broker, the OpenCode server HTTP API, OpenChamber (links), and the bestpractices sidecar repo. See proposal.md for motivation; the capability specs define the behavior contract.

## Goals / Non-Goals

**Goals:**
- A running factory control plane on one laptop via Docker Compose: board, tickets, agent orchestration, live session transcripts.
- Architecture that degrades gracefully (broker outage, OpenChamber absent, OpenCode down) without losing board state.
- Gates (DoR/DoD) enforced by domain logic, not by convention; every agent action auditable.

**Non-Goals:**
- Multi-project instances, dashboard auth, GitHub PR/deploy automation, system-1 decision models, enterprise orchestration (k8s) — all later changes.
- Being an OpenCode replacement: unicron drives and observes OpenCode, it does not re-implement it.

## Decisions

**D1 — Cargo workspace, four crates.**
- `unicron-core`: domain types (ticket, status, gates, escalations), config, Postgres repositories, transition state machine.
- `unicron-factory`: NATS orchestration, OpenCode HTTP client, agent roles, guardrail loading.
- `unicron-web`: Axum + Leptos SSR/islands board.
- `unicron` (bin): clap CLI (`init`, `serve`, `ticket`, `status`).
- *Alternatives*: single crate (boundary rot, slow incremental builds as this grows); separate services (operational overkill for a laptop-first tool).

**D2 — Broker: NATS with JetStream (over Redis).**
JetStream durable pull consumers give work-queue semantics for agent triggers (survive broker restarts — required by the broker-outage scenario), while core NATS pub/sub gives the observer pattern; subject scheme `factory.ticket.<ticket_id>.<event>` with wildcards lets roles subscribe narrowly. `async-nats` is a first-class Tokio client (v0.53, stable API). *Alternative considered*: Redis Streams — more ops familiarity, but consumer groups are manual and it mixes cache/stream mental models; NATS maps 1:1 onto observe/delegate and is one static binary in Compose.

**D3 — Board live updates over SSE.**
Axum `Sse` with keep-alive; an internal fan-out (tokio broadcast) fed by the NATS subscription and the OpenCode event stream. SSE is one-way (all the board needs), auto-reconnects, and needs no client state machine. *Alternative*: WebSocket — needed only when the board becomes interactive in both directions; HTTP POST already covers actions.

**D4 — Leptos SSR shell + islands.**
SSR for first paint and no-JS readability; islands (`HydrationScripts islands=true`, `leptos_axum` integration, `ssr`/`hydrate` feature gates) for interactive parts: live board, drill-down panes, transcript view. Server functions fetch ticket/session data. *Alternative*: full-WASM SPA (slower first paint, duplicated API layer).

**D5 — Agents are driven through the OpenCode server HTTP API.**
Confirmed endpoints: `POST /api/session` (create), `POST /api/session/{id}/prompt` (send), `POST /api/session/{id}/agent` (role), `GET /api/session/{id}/message` (transcript), `GET /api/session/active`, `GET /api/event` (subscribe: generation state, streaming), permission list/reply endpoints (surfaced for blocked-by-permission cases). Per-role model config is applied at session creation. *Alternative*: `opencode run` subprocess per role — no streaming back, transcript binding is guesswork, process sprawl.

**D6 — Agent roles as OpenCode agent definitions.**
Unicron ships role definitions (planner, implementer, verifier, gatekeeper) and invokes them by name at session creation; per-role model resolution falls back to the instance default. Guardrails and guidance are loaded from the bestpractices sidecar (configured path/repo) and injected as role instruction context at session creation — never copied into unicron. Sidecar unreachable ⇒ agents refuse to start (spec'd).

**D7 — Gates are domain logic.**
The status state machine and DoR/DoD rules are pure functions in `unicron-core` over ticket state; agent verdicts (atomicity, contradiction, test results) are recorded gate results. LLM-decided gates sit behind a `GateDecider` trait so the later system-1 swap is a trait implementation, not a refactor.

**D8 — Data model (sqlx, embedded migrations).**
`tickets` (status, openspec_change, dor/dod state, blocked case/reason), `ticket_events` (audit: role, action, outcome, timestamp), `sessions` (ticket, role, opencode_session_id, model, state), `escalations`. Postgres is the source of truth; broker triggers are re-derivable from ticket status (idempotent re-publish on startup), so message loss degrades latency, never correctness.

**D9 — Escalation mechanism now, GitHub integration later.**
All eight human-in-the-loop cases map to blocked status with a case enum + reason. Cases 7–8 (PR/deploy review) fire the same mechanism; the GitHub-specific detection lands in a later change.

## Risks / Trade-offs

- [OpenCode API drift; some endpoints marked experimental] → depend only on the stable core session/prompt/message/event endpoints, isolated behind a client trait in `unicron-factory`; one place to adapt.
- [Leptos islands learning curve / compile times] → keep islands small and SSR functional without them; the board must remain usable (read-only) if hydration fails.
- [NATS JetStream misconfiguration drops triggers] → durable consumers + explicit redelivery policy; startup re-publishes pending status triggers (idempotent); integration test covers reconnect.
- [LLM-gate verdicts are unreliable] → thresholds configurable; every verdict recorded in `ticket_events`; humans can always override/unblock; gate interface ready for system-1 models.
- [Unauthenticated dashboard] → loopback bind by default; non-loopback bind logs a prominent warning; auth is a later change.
- [bestpractices sidecar churn breaks agents] → startup reachability gate with a precise error; sidecar is read-only from unicron's perspective.

## Migration Plan

Greenfield: `docker compose up` (Postgres + NATS + unicron), `sqlx::migrate!` runs on start, board on `localhost:<port>`. Rollback = `compose down`; volumes hold the only state. No data migrations exist yet.

## Open Questions

- Exact column labels/visual design may be tuned when the user supplies design material — behavior contract stays as specced.
- OpenChamber deep-link URL format — resolved from the configured OpenChamber base URL at runtime; exact session path confirmed during implementation.
- Default per-role models — sensible defaults read from OpenCode's provider list at `unicron init`; the user overrides per role.
