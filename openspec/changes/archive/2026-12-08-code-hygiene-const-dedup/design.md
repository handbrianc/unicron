# Design

## Context

Findings and their locations come from the workspace review (hygiene
lane). The crate-level quality bar is already high — clippy-clean, named
consts with units, documented trade-offs — so this change is strictly
mopping: it removes copies and magic values, it does not redesign
anything. `skip_specs: true` because no externally observable behavior
changes (the two UI touches are error-text polish inside an existing
pane).

## Goals / Non-Goals

**Goals:**

- One spelling per shared value (subject prefix, actor names, capacities,
  paths); one implementation per duplicated helper.
- Dead code gone rather than annotated.
- `state.rs` under ~500 lines per module with its three concerns in
  separate files.
- Green tests after every numbered task group, so each dedup is
  individually revertible.

**Non-Goals:**

- No behavior or performance work (the client's per-frame parse/clone is
  deliberately excluded — it is a perf change, tracked separately if
  profiling ever justifies it).
- No API-shape changes beyond `SessionRequest.instructions` (dead payload
  with a misleading doc).
- No pagination or indexing for the ticket list (fine at current scale).

## Decisions

### D1 — Subject prefix: const in core, builders everywhere else

`unicron_core::NATS_SUBJECT_PREFIX: &str = "factory.ticket."` (next to
`DomainEvent::subject`, the scheme's definition site). The orchestrator's
`STREAM_SUBJECTS`, `trigger_subject`, `role_filter_subject` and the
server's `"factory.ticket.>"` subscription concatenate from it. Test-only
format! literals stay — tests asserting the literal spelling are the
drift guard, not drift victims.

### D2 — Poison policy: recover, don't panic

`unwrap_or_else(PoisonError::into_inner)` at every std-Mutex lock site in
`memory.rs`, the session registry, `fanout`, `mirror`, and `stub`.
Rationale: poisoning only happens after another panic already unwound
through the lock; the state behind the lock is individually small
(slot maps, vecs) and recovering beats panicking a request task. The
orchestrator's existing style kept the expects; the review flagged the
inconsistency with the server's request-path exposure — this change
aligns everything on recovery. `serve.rs:160`'s
`expect("ensure_opencode panicked")` becomes an anyhow error (a panicked
probe task is a startup failure, not a process abort).

### D3 — Dead code: delete, don't gate

`OrchestratorError::Nats` (no constructor anywhere) and
`NatsWorkQueue::consumer` (no callers; its "operations tooling" doc is
aspirational) are removed — git keeps them. `SessionRequest.instructions`
is removed from the port type: `build_prompt` is the single injection
path and the real gateway never reads the field; if a future gateway
wants creation-time instructions, the field can return then, with a
consumer.

### D4 — Derive enum mirrors from `ALL`

`parse_role` and `parse_status_slug` iterate the existing `ALL` constants
(the `parse_case` pattern at `state.rs:1004-1008`); dto's `COLUMNS`
commented duplication of `Status::ALL` becomes a build from it.
`ActorRole` gains `as_str`/`FromStr` in core (`event.rs`), Display
delegates to `as_str`, and `parse_session_title` parses via `FromStr` —
adding a role then updates one match, not four.

### D5 — state.rs split along existing seams

`crates/server/src/state.rs` becomes `state/ports.rs` (the dyn-port
mirrors, lines ~44-237), `state/registry.rs` (`SessionEntry` +
`SessionRegistry`, ~836-941), `state/mapping.rs` (slug/parse/DTO mapping
helpers, ~976-1176), with `state/mod.rs` keeping `AppServices` and the
request paths. Pure move + visibility adjustments; no signature changes.
The async `std::fs` reads move to `tokio::fs` in the same pass (same
files, mechanical).

### D6 — Board action helper

The five `*_action` closures in `app/board.rs:139-228` collapse into
`run_action(id, fut, board, detail, message)`; each call site keeps its
own future. The transcript pane's error path renders
`TranscriptData.error` (the field already exists) instead of the eternal
"Loading transcript…", and the `file://` "Factory rule" link renders the
path as copyable text.

## Risks / Trade-offs

- [A wide mechanical pass can regress behavior silently] → every task
  group ends green under `cargo test --workspace`; the pg round-trip
  tests already pin the serde-spelling duplication this change declines
  to touch.
- [Poison recovery can observe a partially-updated lock] → accepted per
  D2: the alternative panics a request task; the guarded invariants are
  small and slot-shaped.
- [Port-shape change (`SessionRequest`) ripples to implementors] → two
  implementors in-tree (real gateway, stub), both updated in the same
  task; it is a workspace-internal port, not a published API.

## Migration Plan

None — module split is same-crate, no config or data changes. Rollback is
per-task-group revert.

## Open Questions

- None.
