# Tasks

## 1. Session model, effort, and persisted closed state
- [x] 1.1 Add persisted session record shape (closed/closed_at) to the core `SessionStore` port with default and Postgres/in-memory implementations
- [x] 1.2 Update server ticket-detail session assembly to preserve persisted closed state across restarts
- [x] 1.3 Add model/effort parsing helper and render task model, effort, and closed state in the session list; add CSS selectors/styles
- [x] 1.4 Add unit/API/browser tests for session model/effort display and persisted closure

## 2. Complete, durable, chronological transcripts
- [x] 2.1 Extend server `store_entry` mapping to preserve real timestamps, tool/action summaries, model switches, run markers, and drop blank entries; exclude reasoning
- [x] 2.2 Extend gateways/orchestrator transcript entry mapping to include assistant tool/action summaries
- [x] 2.3 Paginate and chronologically sort live transcript reads; fall back to mirrored store when live read errors or returns empty for a closed session
- [x] 2.4 Normalize fallback reads (no row cap, chronological sort, reasoning/blank filtering) and make transcript snapshots idempotent via CAS replace
- [x] 2.5 Add transcript UI normalization: chronological sort, blank-row suppression, collapsed system prompt detail; preserve documented selectors
- [x] 2.6 Add tests for multi-page/out-of-order live reads, empty live closed-session fallback, long fallback completeness, and UI normalization

## 3. Automatic snapshot and terminal session finalization
- [x] 3.1 Add `TranscriptFinalizer` port and `RunnerOptions.finalizer`; implement snapshot and idempotent finalize (snapshot-before-close, skip close on snapshot failure)
- [x] 3.2 Hook snapshot after every role step and finalize when a ticket enters `done` or `blocked` in runner and server save paths; reuse in `stop_sessions`
- [x] 3.3 Wire the server real-stack finalizer into all role runners
- [x] 3.4 Add runner/server tests for step snapshot, done/blocked finalization, idempotency, and snapshot-failure safety

## 4. Structured bestpractices audit and attestations
- [x] 4.1 Add core audit types and `EventKind::BestPracticesAudit`; emit via `Ticket::record_best_practices_audit` and include in conflict-replay audit filter
- [x] 4.2 Carry audit data through `RoleOutcome`; record selection metadata (models/effort, docs, requested/kept/omitted pieces, budget/chars, skip/failure stage) in `run_step`
- [x] 4.3 Add prompt attestation instructions (per-piece lines; verifier QA adherence) and parsers with missing/unknown handling
- [x] 4.4 Parse attestations/QA from final assistant message, attach to audit record, and emit audit event in `apply_step_outcome`
- [x] 4.5 Expose audit records in ticket detail DTO/mapping and render dashboard bestpractices audit section with flags/empty state and live refresh
- [x] 4.6 Add unit/API/UI tests for selection audit, over-budget/unknown omissions, applied/n/a/missing attestations, verifier QA, and failure recording

## 5. Durable OpenCode volumes and deployment provenance
- [x] 5.1 Add named OpenCode data/cache volumes to Compose app and isolated e2e volumes; create writable runtime directories in Dockerfile
- [x] 5.2 Add OCI provenance build args/labels to runtime Dockerfile targets and Compose build args; verify trunk download checksum
- [x] 5.3 Fix README stale JDK/Maven claim and document volumes, runtime identity, image contents, and provenance build args
- [x] 5.4 Add Dockerfile/Compose provenance and volume tests/checks

## 6. Repository CI
- [x] 6.1 Add `.github/workflows/ci.yml` with PR/main triggers, per-ref concurrency, Rust fmt/clippy/test + hydrate compilation, OpenSpec validation, Playwright dev suite, and image provenance label verification
- [x] 6.2 Update `openspec/config.yaml` context with new stack/deployment decisions
- [x] 6.3 Validate workflow syntax and run the exact checks locally where feasible

## 7. Verification, archive, and PR
- [x] 7.1 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, hydrate clippy, `cargo test --workspace`
- [x] 7.2 Run `openspec validate --specs --strict`, `openspec validate --changes --strict`, and Playwright dev suite; fix failures
- [x] 7.3 Sync delta specs into `openspec/specs/` and archive `audit-factory-runs`
- [x] 7.4 Commit clean branch, push `change/audit-factory-runs`, open PR to `main`, report statuses of #44–#48
