# Design

## Context

See `proposal.md` for the motivation. The current implementation has four
structural gaps that shape this design:

- The ticket drill-down already receives `SessionInfo.model`, but the board
  never renders it and persisted session rows are reconstructed with
  `closed: false` because `SessionHandle` carries no closed state.
- Live transcripts are read one page of OpenCode's newest-first message list,
  while the durable fallback is filled only by the SSE mirror (`text.ended` and
  run markers) and by a manual stop snapshot. OpenCode's message list is the
  only complete source of prompts, tool calls, model switches, and run markers.
- The runner computes bestpractices selection locally inside `run_step` and
  discards most of it after logging; no structured selection/attestation data
  reaches the ticket. The runner also has no port to snapshot/close sessions
  when a step completes or a ticket becomes terminal.
- The image has no OCI provenance metadata and the repository has no CI.

## Goals / Non-Goals

**Goals**
- A reviewer can see, from the ticket alone, which model/effort ran each
  session, what bestpractices pieces it received, how it attested applying
  them, whether the verifier attested QA adherence, and read a complete
  chronological transcript after the session/container is gone.
- Sessions are snapshotted after every role step and finalized (snapshot then
  close) at terminal ticket statuses, idempotently.
- OpenCode state is durable in Compose and image provenance/CI gates are
  automated.

**Non-Goals**
- Replacing Postgres audit storage with a new schema or migrating existing
  rows (`ticket_events` JSONB already accepts new event kinds).
- Mirroring every OpenCode event over SSE (the authoritative transcript
  snapshot is the message-list read; SSE mirroring remains a live fallback and
  compatibility path).
- Making missing attestations or failing QA statements change verdict
  semantics; they are flagged audit findings, not new failure gates.
- Shipping application-project toolchains in the image, or making the image
  reproducible regardless of external downloads beyond recording provenance.

## Decisions

### D1: Model/effort and persisted session closure

`SessionInfo.model` is the configured task model string
(`<provider>/<model>[#variant]`). A small helper parses it into model ref and
effort (`variant`, else `default`), shared by the board and audit rendering;
transcript `TranscriptModel` already exposes `model_ref()`/`effort()`.

Persisted closure is added to the `SessionStore` port as a new record shape
(`StoredSession { handle, closed, closed_at }`) exposed by a new
`list_session_records_for_ticket` method with a default implementation over
`list_for_ticket` (closed=false) so existing test stores keep compiling; the
Postgres store overrides it with `state = closed` and `closed_at`; the
in-memory store tracks closed ids. `ticket_detail` merges live registry entries
and persisted records, preserving persisted `closed`/`closed_at` instead of
hardcoding false. **Alternative rejected:** adding `closed` to `SessionHandle`
— it would touch every session constructor and conflate an open handle with
persisted state.

### D2: Authoritative transcript snapshot from the message list

One snapshot algorithm reads OpenCode messages across all pages (existing
pagination cap, error on truncation), maps each message to a `TranscriptEntry`
using its real timestamp (not `now()`), and atomically replaces the stored
transcript via `TranscriptStore::replace` with an expected-value compare; CAS
conflict retries. Mapping includes:

- `user` prompts, assistant text, `model-switched` entries with
  previous/current model and effort, `system`/`synthetic`/`shell`/
  `compaction`/`skill`/`agent-switched`/`location-switched`/`idle` entries
  where they carry renderable content, and assistant tool/action summaries
  (`[tool <name> — <status>]`) so tool actions survive in the fallback;
- raw reasoning is excluded (kept live-only);
- blank/unrenderable entries are dropped.

The SSE mirror stays as-is for live append compatibility (its entries are
replaced by complete snapshots). `snapshot_transcript` in the server and the
gateway's `transcript()` share the same pagination/chronology contract; the
snapshot path owns persistence. The server's `store_entry` mapper is updated
to use real message timestamps and include tool/action summaries.

The live transcript endpoint paginates all pages, sorts oldest-first stably by
message creation time, and falls back to the store when the live read errors or
when the live message list is empty while stored entries exist (covering
closed sessions whose live list returns `[]`). Fallback reads all rows,
filters reasoning, drops blank rows, and sorts chronologically. UI rendering
also sorts and filters blank/unrenderable messages and renders `system` as a
collapsed `<details>` block. **Alternative rejected:** relying only on SSE
mirror events — the event model lacks typed user prompts/model switches/tool
completion, and SSE gaps lose data.

### D3: Transcript finalizer port and lifecycle hooks

Define a `TranscriptFinalizer` port in the orchestrator (boxed-future trait
like `WorkGate`):

```rust
pub trait TranscriptFinalizer: Send + Sync {
    fn snapshot(&self, session_id: &str) -> BoxFuture<'_, Result<(), String>>;
    fn finalize_ticket(&self, ticket_id: TicketId) -> BoxFuture<'_, Result<u32, String>>;
}
```

`RunnerOptions` gains `finalizer: Option<Arc<dyn TranscriptFinalizer>>`; the
server's real wiring implements it over the same snapshot/close operations as
`AppServices` (`snapshot_transcript`, open-session discovery, close, persisted
close record, registry marker). The runner calls `snapshot(session_id)` after
`run_step` returns (before applying the step outcome) and
`finalize_ticket(ticket_id)` after a successful save when the ticket is `done`
or `blocked`. Server-side ticket transitions (`save_and_publish`) also call
finalize when entering `done`/`blocked`, so board/CLI paths are covered.
`stop_sessions` reuses the same finalize routine.

Finalization iterates open sessions (registry plus persisted open rows,
deduplicated): snapshot first; only on snapshot success close OpenCode, record
closed state, and mark closed in the registry. A snapshot failure leaves the
session open and logs a warning. Closed sessions are skipped, making repeat
calls no-ops. **Alternative rejected:** adding store/client dependencies
directly to `RoleRunner` — it would couple the orchestrator to server
persistence and complicate in-memory runner tests.

### D4: Structured bestpractices audit in ticket events

Core gets serializable audit types (`BestPracticesAudit`, `KeptPieceAudit`,
`OmittedPieceAudit`, `PracticeAttestation`, `QaAdherence`) and a new
`EventKind::BestPracticesAudit { audit }` variant on the existing ticket event
trail (JSONB, no migration). `Ticket::record_best_practices_audit(actor, audit)`
emits it; conflict-replay filters that copy audit events during a stale
save include both `AgentAction` and `BestPracticesAudit`.

`RoleOutcome` carries `audit: Option<BestPracticesAudit>` (all existing
constructors set `None`). `run_step` builds the audit record as selection
proceeds — role, task model, selection model, selected document ids, requested
piece ids, kept pieces with lengths, omitted pieces with reasons, budget and
total chars, selection skipped reason, failure stage — then parses
attestations from the final assistant message and attaches the completed
record to every outcome constructor path. `apply_step_outcome` records it on
the ticket before advancing.

Attestation line grammar:
- `unicron-practice: <piece-id> applied — <evidence>`
- `unicron-practice: <piece-id> n/a — <reason>`

Parsing scans the final assistant message lines, matches kept piece ids,
records status/evidence, ignores unknown ids with a warning, and flags kept
ids with no line as missing. Verifier QA grammar:
`unicron-qa: pass[ — <summary>]` / `unicron-qa: fail — <reason>`; missing/fail
is recorded for verifier steps. Task prompts list kept piece ids with the
exact line format; verifier prompts add QA adherence instruction; non-verifier
prompts omit it. Missing attestations/QA do not alter verdict outcomes.

`TicketDetail` gains `best_practices_audit: Vec<BestPracticesAuditInfo>`
(serde-defaulted for older fixtures) mapped from ticket events; the board
renders a section near test results/intent proof.

**Alternative rejected:** a new ticket JSONB column — it needs a migration and
`.sqlx` cache update for no benefit over the existing audit trail.

### D5: Compose durable OpenCode volumes

Add named volumes `opencode-data` and `opencode-cache` mounted in `app` at
`/home/unicron/.local/share/opencode` and `/home/unicron/.cache/opencode`;
Dockerfile runtime rootfs creates those directories writable by the non-root
runtime user. The provider config stays a file bind mount at
`/home/unicron/.config/opencode/opencode.json`, untouched by these mounts.
The e2e profile uses separate named volumes (`e2e-opencode-data`,
`e2e-opencode-cache`) so e2e runs never share production state. README
documents volumes and reset behavior.

### D6: OCI provenance labels and CI

Dockerfile declares global build args `BUILD_REVISION`, `BUILD_SOURCE`,
`BUILD_VERSION` (default `0.1.0`), `BUILD_CREATED` (default `unknown`) and
emits `org.opencontainers.image.{revision,source,version,created}` labels on
the runtime targets (`stub`, `verifier`, `app`, `e2e`, `unicron`). Compose
passes them from optional environment variables with the same non-empty
defaults. The trunk download is verified by SHA-256; OpenCode download URL is
recorded via a build arg if pinned later. README removes the false JDK/Maven
claim and documents the runtime contents, volumes, UID/GID, and provenance
args.

`.github/workflows/ci.yml` triggers on pull requests and pushes to `main` with
per-ref concurrency + cancel-in-progress:

- Rust job: `cargo fmt --all --check`; `cargo clippy --workspace --all-targets
  -- -D warnings`; hydrate clippy (`unicron-server` with
  `--no-default-features --features hydrate --target wasm32-unknown-unknown`);
  `cargo test --workspace`; `SQLX_OFFLINE=true`.
- OpenSpec job: Node + pinned `@fission-ai/openspec@1.13.2`; `openspec
  validate --specs --strict` and `openspec validate --changes --strict`.
- Browser job: Rust/Trunk/Node setup, Playwright Chromium, `e2e` dev harness
  (builds binaries/trunk itself). Compose full-flow stays a local/stack test.
- Image job: build `app` with explicit provenance args and inspect labels with
  `docker image inspect`, failing when any label is missing/mismatched.

## Risks / Trade-offs

- [New `EventKind` variant breaks an older binary's deserialization on
  rollback] → Forward-only deploy; rollback plan notes that audit rows must be
  tolerated/removed or rollback uses a binary with the variant. Acceptable for
  a single-repo factory.
- [Snapshot pagination cap reached for very long transcripts] → Snapshot
  returns an error and finalization refuses to close, preserving live data; cap
  remains high and logged.
- [Attestation parsing is heuristic on free-form agent output] → Prompt gives
  exact format; parser tolerates spacing/separators, flags missing without
  failing steps, and warnings make malformed ids visible.
- [Finalizer calls OpenCode sequentially and may slow terminal transitions] →
  Few sessions per ticket; failures time out/log and leave sessions open;
  idempotent retries on later hooks.
- [CI Playwright requires browser/system libs] → CI installs Playwright with
  dependencies; local suite keeps vendored browser libs fallback.
- [Docker provenance labels absent on cached builds] → Labels set in runtime
  stages independent of cache; CI builds with `--no-cache` or fresh args and
  checks labels.

## Migration Plan

No SQL migration. Deploy via Compose rebuild; volumes are created on first
up; existing running sessions are finalized on subsequent terminal
transitions. Existing tickets without audit events render the empty audit
state; existing transcripts without new metadata remain readable via defaults.
Rollback: revert code/image; persistent OpenCode volumes are additive and can
be removed with `docker compose down -v` if reset is intended.

## Open Questions

- Whether a later change should fail steps on missing attestations after role
  fixtures/stubs learn the protocol; intentionally not enforced now.
- Whether OpenCode tool/action summaries should become structured fallback
  entries rather than assistant text lines; text suffix is sufficient for
  audit readability now.
