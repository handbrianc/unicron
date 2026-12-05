# Tasks

## 1. Workspace and repo baseline

- [ ] 1.1 Convert to a Cargo workspace with crates `unicron-core`, `unicron-factory`, `unicron-web`, bin `unicron` (edition 2024); verify `cargo build` succeeds for the workspace
- [ ] 1.2 Add MIT `LICENSE` and a `README.md` (what unicron is, quickstart, architecture pointer to openspec/); verify README quickstart commands run as written
- [ ] 1.3 Implement config in `unicron-core` (project binding, Postgres/NATS/OpenCode/OpenChamber URLs, per-role models with instance default, sidecar reference, bind address defaulting to loopback) and the clap CLI skeleton (`init`, `serve`, `ticket`, `status`); verify unit tests cover config parsing, defaults, and the unbound-start refusal

## 2. Persistence and domain model (unicron-core)

- [ ] 2.1 Add sqlx migrations for `tickets`, `ticket_events`, `sessions`, `escalations`; verify migrations run cleanly against a fresh Postgres (compose) and `cargo sqlx prepare`/offline checks pass
- [ ] 2.2 Implement the ticket repository and the status state machine (idea → proposed → ready → implementing → verifying → done, plus blocked) with DoR/DoD gate rules as pure functions; verify unit tests cover every allowed transition, every refused transition, and listed unmet DoR criteria
- [ ] 2.3 Implement escalation recording (8-case enum, reason, links → blocked status); verify unit test: escalating sets blocked with case and reason, and resume returns the ticket to its prior status

## 3. Message broker integration (unicron-factory)

- [ ] 3.1 Set up the NATS JetStream stream and durable pull consumers with subject scheme `factory.ticket.<ticket_id>.<event>`; verify an integration test against the compose NATS: a published trigger survives a client reconnect and is consumed exactly once
- [ ] 3.2 Implement the event fan-out service (NATS subscription → tokio broadcast → SSE); verify integration test: two SSE subscribers receive a board event published via NATS
- [ ] 3.3 Implement startup idempotent re-publish of pending status triggers; verify integration test: trigger for a ticket stuck in `ready` is re-delivered after restart

## 4. OpenCode integration (unicron-factory)

- [ ] 4.1 Implement the OpenCode client behind a trait (create session, send prompt, set agent, list/get messages, subscribe event stream) using the confirmed endpoints; verify integration test against a running OpenCode server: session created, prompt sent, transcript listed
- [ ] 4.2 Implement session binding and audit: persist each created session per ticket with role, model, and state, and append to `ticket_events`; verify integration test: session appears on the ticket with role and effective model
- [ ] 4.3 Implement the live-transcript bridge (OpenCode event stream → per-ticket message updates); verify integration test with event replay: a message update propagates to a subscribed transcript listener while the session is generating

## 5. Agent roles, guardrails, and loop protection

- [ ] 5.1 Ship role definitions (planner, implementer, verifier, gatekeeper) as OpenCode agent configs and implement per-role model resolution with instance-default fallback; verify unit test: each role resolves its configured or default model and the effective model is recorded
- [ ] 5.2 Implement the bestpractices sidecar loader (read guardrails from the configured path/repo, inject into role instruction context, refuse to start agents when unreachable); verify: with a stub sidecar present, prompts include its guardrails; with it unreachable, startup reports the configuration incomplete and no agents start
- [ ] 5.3 Implement repeated-failure detection (configurable consecutive-failure threshold per ticket) that escalates to blocked with failure summary and session links; verify unit test: threshold exceeded → blocked case "repeatedly failing loop"; human resume resets the counter

## 6. Board web UI (unicron-web)

- [ ] 6.1 Scaffold the Axum server with the Leptos SSR shell and `leptos_axum` routes, loopback bind by default with warning on non-loopback; verify `cargo run -- serve` serves the board shell on localhost and the startup log warns when bound non-loopback
- [ ] 6.2 Build the board columns and cards (pipeline order, empty-state hint) in SSR; verify E2E: columns render in pipeline order and a created ticket appears in its status column
- [ ] 6.3 Add SSE live updates (card moves without reload, active-work indicator for generating sessions); verify E2E: a status change is reflected in an open board without reload
- [ ] 6.4 Build the story drill-down (INVEST proposal, supplemental docs, linked sessions with roles, missing-proposal state with rule link); verify E2E: drill-down renders docs for a prepared ticket and the missing-proposal state for an idea ticket
- [ ] 6.5 Build the blocked UX (distinct styling, escalation case + reason, resume/stop actions); verify E2E: escalating a ticket shows it blocked with its case, and resume returns it to the prior column
- [ ] 6.6 Build the transcript pane (inline transcript, live updates, OpenChamber deep link when configured, hidden links + notice when not); verify E2E with replayed session data: transcript updates live, deep link appears only when OpenChamber is configured
- [ ] 6.7 Build the per-ticket activity history (role, timestamp, outcome per agent invocation); verify E2E: actions from earlier groups appear in order on the ticket

## 7. Factory flows (CLI + orchestration)

- [ ] 7.1 Implement `unicron ticket` commands (create from OpenSpec change / raw idea, list); verify integration test: change-linked ticket appears on the board; idea ticket sits in the idea column and cannot advance without a proposal
- [ ] 7.2 Implement `unicron status` (counts per column, blocked tickets with reasons); verify CLI test: output matches board state
- [ ] 7.3 Wire the orchestrator end to end: status entry → broker trigger → role invocation with proposal/docs context → delegation (implementing → verifying); verify integration test with a real OpenCode server: a ready ticket starts an implementer session and completion triggers the verifier

## 8. Integration, E2E, and baseline validation

- [ ] 8.1 Finalize Docker Compose (unicron + Postgres + NATS) with bootstrap docs in README; verify: `docker compose up` from clean state, board reachable on localhost, migrations applied
- [ ] 8.2 Write the Playwright E2E for the full pipeline: idea → proposal → blocked (approval) → ready → implementing (session + live transcript visible) → verifying → done; verify the E2E passes in CI-style run
- [ ] 8.3 Validate the baseline: `openspec validate` passes, every spec scenario maps to at least one test, README/AGENTS.md/config context reflect shipped reality; verify `openspec validate --strict` and the test suite are green
