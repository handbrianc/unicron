# Tasks: code-hygiene-const-dedup

## 1. Core

- [x] 1.1 `crates/core/src/event.rs`: `pub const NATS_SUBJECT_PREFIX`;
  `DomainEvent::subject` builds from it; update the server's
  `real.rs:284` subscription and the orchestrator's `queue.rs` builders
  to concatenate it (test literals stay literal)
- [x] 1.2 `crates/core/src/event.rs`: `ActorRole::as_str` + `FromStr`;
  Display delegates; `machine.rs`/`event.rs` `format!` sites and
  `gateway.rs::parse_session_title` use it
- [x] 1.3 `crates/core/src/ticket.rs`, `ports.rs`, `memory.rs`: route
  `Utc::now()` through `time::now()`; extract the `"user"` speaker and
  `"unicron"` system-actor consts
- [x] 1.4 `crates/core/src/memory.rs` + pg `session_store.rs`: poison
  recovery (`into_inner`) at every mutex lock (design D2)
- [x] 1.5 `crates/core/src/pg/mod.rs`: shared `from_json`/`to_json`
  helpers; `ticket_repo.rs`/`transcript_store.rs` use them; session-state
  `'open'`/`'closed'` literals become consts next to `role_name`/`status_name`

## 2. Orchestrator

- [x] 2.1 `crates/orchestrator/src/error.rs`: remove `Nats(String)`;
  `crates/orchestrator/src/queue.rs`: remove `consumer()`
- [x] 2.2 `crates/orchestrator/src/ports.rs` (core): drop
  `SessionRequest.instructions`; update gateway + stub + runner call sites
- [x] 2.3 `crates/orchestrator/src/gateway.rs` + `mirror.rs`: one
  epoch-millis→DateTime helper; one run-marker formatter with speaker
  consts (converging the drifted failure text); `"no-session"` const
- [x] 2.4 Poison recovery at the mirror/fanout/stub mutex sites (design D2)

## 3. Server

- [x] 3.1 `crates/server/src/state.rs` split: `state/ports.rs`,
  `state/registry.rs`, `state/mapping.rs` (design D5); async `std::fs`
  reads become `tokio::fs` in the same pass
- [x] 3.2 Consts: `DASHBOARD_ACTOR` (api.rs, app/fns.rs, state.rs),
  `FANOUT_CAPACITY` (state.rs, real.rs), SSE path const shared by
  `serve.rs` and `app/board.rs`
- [x] 3.3 `crates/server/src/state.rs`: derive `parse_role` /
  `parse_status_slug` from the `ALL` constants; `dto.rs` `COLUMNS` builds
  from `Status::ALL`
- [x] 3.4 `crates/server/src/app/board.rs`: `run_action` helper replaces
  the five action closures; transcript pane renders `TranscriptData.error`;
  `file://` link becomes copyable text (design D6); the
  `session_id`-holding-a-ticket-id misnomer renamed
- [x] 3.5 `crates/server/src/serve.rs`: `ensure_opencode` JoinError maps
  to a startup error (design D2)

## 4. Config and client

- [x] 4.1 `crates/config/src/config.rs`: `file_sources` helper replaces
  the five copy-pasted blocks
- [x] 4.2 `crates/config/src/reachability.rs` + `sidecar.rs`: one
  child-process-with-deadline helper; `SIDECAR_FOUNDATIONS_PATH` const
- [x] 4.3 `crates/config/src/opencode.rs`: the port-4096 test skips when
  the port is occupied (same pattern as `python3_available()`)
- [x] 4.4 `crates/opencode-client/src/lib.rs`: one internal `send`
  helper under `send_json`/`send_raw`/`send_empty`

## 5. Test hygiene and verification

- [x] 5.1 `crates/core/tests/pg_ticket_repo.rs`: import
  `test_support::{CHANGE_ID, PROPOSAL_TEXT}`; the e2e helper duplication
  (`tests/helpers.ts`, `LD_LIBRARY_PATH` block) is out of scope here —
  tracked in `harden-e2e-harness`
- [x] 5.2 `cargo fmt && cargo clippy --workspace --all-features && cargo
  test --workspace` green after each numbered group
- [x] 5.3 Grep: no `"factory.ticket.` literals outside tests; no
  `.expect("… poisoned")` outside `real.rs`'s documented invariant; no
  `Utc::now()` in core domain files
