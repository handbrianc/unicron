# Tasks

## 1. Core domain, migration, and artifact readers
- [x] 1.1 Add `VerificationPlan`/`PlannedSuite`, `SuiteStatus`/extended `SuiteResult`/`TestResults`, `LifecycleReport`, and new `Ticket` fields/methods; add migration `0007_ticket_verification_lifecycle.sql`, update `PgTicketRepository` and `Ticket::reassemble`
- [x] 1.2 Add `read_verification_plan` and attach it in `openspec_fs::apply_change_artifacts`; add repo-relative path validation helper
- [x] 1.3 Update DoR gate with verification-plan criterion; update DoD gate with honest suite statuses, evidence/output_ref validation, residual-risk rule, dashboard e2e refusal, and lifecycle criterion; add `check_definition_of_done_without_lifecycle`
- [x] 1.4 Update intent-proof suite satisfaction to use `satisfies_required()`
- [x] 1.5 Regenerate `.sqlx` offline cache and update migration tests

## 2. Server persistence and DoR derivation
- [x] 2.1 Extend server `derive_ready_inputs` to read `verification-plan.json` async
- [x] 2.2 Map verification plan, lifecycle report, suite statuses/evidence, residual risk, and audit reuse fields into DTOs/board rendering
- [x] 2.3 Update server API fixtures/tests for new ticket fields and suite shape

## 3. Orchestrator prompts, verification flow, and lifecycle port
- [x] 3.1 Update planner/gatekeeper/implementer/verifier step asks and task prompt blocks for verification plan, repeatable in-repo tests/evidence, honest suite statuses, and failure-honesty wording
- [x] 3.2 Add generic retry failure context for non-verifier roles; add operating rule for batching tool calls and repo-only evidence
- [x] 3.3 Add `ProjectLifecycle` trait, `RunnerOptions.lifecycle`, lifecycle invocation before Done advance when other DoD inputs pass, and lifecycle report recording
- [x] 3.4 Add bestpractices selection cache with audit `selection_reused`, cache document catalog in `SidecarLibrary`, reorder static prompt prefix, compress boilerplate helpers
- [x] 3.5 Update gateway transcript mapping to populate structured tool calls

## 4. Server project lifecycle finalizer
- [x] 4.1 Add `crates/server/src/lifecycle.rs` with cleanup, `openspec archive`/spec sync verification, managed AGENTS.md block refresh, and git commit
- [x] 4.2 Wire `SystemProjectLifecycle` into `real.rs` runner options
- [x] 4.3 Add lifecycle unit/integration tests with tempdirs, fake openspec/git binaries, core-dump cleanup, failure refusal

## 5. Transcript observability
- [x] 5.1 Add `TranscriptToolCall`, redaction/truncation helpers, and optional `tools` on `TranscriptEntry` in core
- [x] 5.2 Capture tool args/status/output/exit/truncated/output_ref/error for assistant tools and shell messages in snapshot mapping
- [x] 5.3 Reconstruct structured tool parts in fallback and render exit/truncation/reference in board; ensure ticket-context entry in snapshots
- [x] 5.4 Add unit/API tests for redaction, truncation, shell exit, fallback structured tools, and context entry

## 6. E2E fixtures, specs, and documentation
- [x] 6.1 Update stub OpenCode and compose fixtures with `verification-plan.json`, honest test-results shape, evidence logs, and full-flow assertions including lifecycle
- [x] 6.2 Update OpenSpec main specs via archive, `openspec/config.yaml` context, and `README.md` docs for verification plan/lifecycle/transcript tool fields
- [x] 6.3 Add/update unit, integration, API, and browser tests for all new behavior

## 7. Verification, archive, and PR
- [x] 7.1 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, hydrate clippy, and `cargo test --workspace`
- [x] 7.2 Run `openspec validate --specs --strict` and `--changes --strict`; run Playwright dev suite where feasible
- [x] 7.3 Sync delta specs into `openspec/specs/` and archive the change
- [x] 7.4 Commit on `change/harden-factory-run-quality`, push branch, open PR to `main`
