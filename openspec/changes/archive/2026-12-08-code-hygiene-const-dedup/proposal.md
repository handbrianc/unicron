# Proposal

## Why

The review's hygiene lane found duplicated helpers, hand-maintained
enum/string mirrors, magic strings and numbers in prod paths, and dead
code — none of it changes behavior today, but each copy is a place where
the next edit can silently diverge (the run-marker texts already have:
the gateway and mirror render the same failure differently).

## What Changes

- Shared NATS subject vocabulary: the `factory.ticket.` prefix becomes a
  public const in `unicron-core`; `DomainEvent::subject`, the orchestrator
  queue's subject builders, and the server's subscription all build from
  it (a typo in one spelling currently only a test would catch).
- Named consts replace inline magic values: the `"dashboard"` actor
  (5 sites), the fanout capacity `256` (2 sites), `"no-session"`,
  the transcript `"user"` speaker, `Actor::system`'s `"unicron"`, the
  session-store `'open'`/`'closed'` literals, the SSE `/api/events` path,
  and the sidecar contract path `src/vol-22-role-foundations.md`.
- Deduplicated helpers: `from_json` (two identical copies in the pg
  lane), the epoch-millis→DateTime conversion (gateway + mirror), the
  run-marker rendering (gateway + mirror, converging the drifted failure
  text), the five near-identical board action closures, the config
  crate's five copy-pasted `if is_some() { File } else { Builtin }`
  blocks, and the ~40-line child-process-with-deadline poll loop
  (reachability + sidecar). Test-only: `pg_ticket_repo` imports
  `test_support` consts; the e2e Rust test that can bind the real port
  4096 skips when it is occupied.
- Enum mirrors derived from the source of truth: `parse_role`,
  `parse_status_slug`, and dto's `COLUMNS` build from the `ALL` constants
  (like `parse_case` already does); `ActorRole` gains `as_str`/`FromStr`
  and `parse_session_title` uses it, so a new role can no longer print
  but fail to parse.
- Dead code removed: `OrchestratorError::Nats` (never constructed) and
  `NatsWorkQueue::consumer` (no callers); `SessionRequest.instructions`
  is dropped from the port — the prompt builder is the single injection
  path and the real gateway never reads it.
- Domain clocks routed through `time::now()`: the direct `Utc::now()`
  calls in `ticket.rs`, `ports.rs`, and `memory.rs` use the module whose
  stated purpose is being that single place.
- Panics become recovery: the `.expect("… poisoned")` mutex locks in
  `memory.rs`, the session registry, fanout, mirror, and stub recover via
  `into_inner()`; `serve.rs` maps the `ensure_opencode` JoinError to a
  startup error instead of a panic.
- `state.rs` (1,179 lines) splits into three modules along its existing
  seams: the dyn-port mirrors, the session registry, and the slug/mapping
  helpers. Async file reads in `state.rs` move to `tokio::fs`.
- The dashboard's transcript pane surfaces a fetch error instead of
  showing "Loading transcript…" forever; the `file://` deep link renders
  as copyable text (browsers block cross-scheme navigation).

## Capabilities

### New Capabilities

- (none)

### Modified Capabilities

- (none) — behavior-preserving refactor; `.openspec.yaml` sets
  `skip_specs: true`. The two user-visible touches (transcript-pane error
  text, `file://` link rendered as text) are UI polish, not requirement
  changes.

## Impact

- `crates/core/src/` — subject const, time routing, memory store panic
  recovery, event/gate/status name helpers stay as-is (round-trip tests
  remain the guard for the serde-spelling duplication, per review).
- `crates/orchestrator/src/` — queue/mirror/gateway const + helper dedup,
  dead-code removal, `ports`-adjacent `SessionRequest` shape change.
- `crates/server/src/` — `state.rs` split, consts, `tokio::fs`, pane
  error surfacing, board action helper.
- `crates/config/src/` — `file_sources` helper, shared deadline-poll
  helper, sidecar path const, port-occupied test skip.
- `crates/opencode-client/src/` — `send_*` triplication collapses to one
  internal send helper.
- No new dependencies; no compose or doc changes beyond module docs.
