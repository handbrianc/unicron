# Tasks

## 1. Workspace and repo baseline

- [x] 1.1 Convert to a Cargo workspace with crates `core`, `config`, `opencode-client`, `orchestrator`, `server`, and binary `unicron` (CLI crate); verify `cargo build` passes and `unicron --help` lists the subcommands
- [x] 1.2 Add MIT LICENSE and README with the quickstart (compose up → `unicron init` → `unicron serve`); verify the README commands match the actual compose file and CLI
- [ ] 1.3 Write `docker-compose.yml` (app + postgres + nats, named volumes, healthchecks); verify `docker compose up -d` brings up all three services healthy

## 2. Configuration (`config` crate)

- [ ] 2.1 Define the `unicron.toml` schema and parsing/validation (project path, per-role models with instance-default fallback, Postgres/NATS/OpenCode endpoints, sidecar reference, bind address); verify unit tests cover defaults, fallbacks, and invalid configs
- [ ] 2.2 Implement `unicron init`: writes `unicron.toml`, installs role agent definitions into the factory project's `.opencode/`, verifies sidecar and OpenCode reachability; verify init on a sample project produces the config and agent files, and that an unreachable sidecar fails init with a clear message
- [ ] 2.3 Implement `unicron config check` and `unicron status`; verify both run against a sample project and report effective per-role models

## 3. Domain core (`core` crate)

- [ ] 3.1 Implement Ticket, Status, and Event types plus the pipeline state machine with DoR/DoD gates; verify unit tests: illegal transitions refused with unmet criteria listed, Ready requires approved proposal + atomic breakdown + current-state docs, Done requires passing tests
- [ ] 3.2 Define ports (ticket repository, work queue, session gateway) and in-memory implementations; verify unit tests exercise the in-memory stack end to end
- [ ] 3.3 Implement escalation rules as pure functions over the eight human-in-the-loop cases; verify unit tests: each case moves a ticket to blocked with case + reason, and human resume resets failure counters

## 4. Persistence (PostgreSQL via sqlx)

- [ ] 4.1 Write embedded migrations for tickets, ticket_events (audit), sessions, escalations, and persisted transcripts; verify migrations run against the Compose Postgres in an integration test
- [ ] 4.2 Implement the core repository traits with compile-time-checked queries; verify integration tests against real Postgres cover ticket lifecycle, escalation records, and session links

## 5. OpenCode client (`opencode-client` crate)

- [ ] 5.1 Implement the typed client (create session, send prompt, switch agent, list/get messages, list active sessions, subscribe to `/api/event`); verify integration tests against a stub OpenCode server cover each call and error paths
- [ ] 5.2 Implement session binding and transcript persistence (mirror event stream into the transcripts table); verify an integration test replays a stub event stream and the persisted transcript is queryable

## 6. Orchestrator (`orchestrator` crate)

- [ ] 6.1 Set up NATS JetStream: `unicron.ticket.*` subjects, one durable pull consumer per role; verify integration tests with real NATS: trigger delivery with ack, and durable resume after a forced reconnect
- [ ] 6.2 Implement the role runner (consume trigger → open OpenCode session with the role's agent definition and configured model → publish result events); verify with the stub OpenCode client and unit tests over role/model resolution
- [ ] 6.3 Implement the escalation engine (consecutive-failure threshold, failing-test-suite case, contradictory-requirements case) publishing blocked transitions through the core state machine; verify unit + integration tests for each escalation path
- [ ] 6.4 Wire board event fan-out (orchestrator state changes → NATS → server broadcaster); verify an integration test observes a status change end to end

## 7. Web server and board UI (`server` crate)

- [ ] 7.1 Implement the Axum API (create/list tickets, validated transitions with refusal reasons, drill-down data, SSE stream); verify integration tests cover the endpoints and refusal payloads
- [ ] 7.2 Build the Leptos board (SSR + islands): left-to-right columns, cards, empty-state hint; verify Playwright smoke test renders all columns from the Compose stack
- [ ] 7.3 Wire live updates over SSE (card moves without reload, active-work indicator on generating sessions); verify Playwright test moves a ticket via the API and observes the card move
- [ ] 7.4 Build the drill-down view (proposal and supplemental docs rendering, session list with roles, live transcript pane, OpenChamber deep links that hide gracefully when unconfigured); verify Playwright tests for drill-down and live transcript against a stub event feed
- [ ] 7.5 Build the blocked UX (distinct blocked cards, escalation reason + case, resume/stop actions); verify Playwright test escalates and unblocks a ticket
- [ ] 7.6 Enforce loopback default bind with a startup warning for any non-loopback bind; verify integration test asserts the default bind and the warning log

## 8. End-to-end integration

- [ ] 8.1 Run the full factory flow on the Compose stack (ticket from OpenSpec change → ready → blocked escalation → human unblock → implementing) with real Postgres + NATS and the stub OpenCode; verify the Playwright E2E suite passes green
- [ ] 8.2 Verify `cargo fmt --check`, `cargo clippy -- -D warnings`, and the full `cargo test` suite pass; verify the README quickstart works end to end on a clean checkout
