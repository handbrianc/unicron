# Tasks — fix-factory-run-findings

## 1. Intent proof multi-claim outcomes

- [x] 1.1 Remove duplicate `outcome_id` rejection from
  `validate_manifest`; retain unique claim id/theorem/safe-id checks.
- [x] 1.2 Clarify verifier prompt and `intent-proof` spec that multiple claims
  may share one outcome id.
- [x] 1.3 Add unit/generated-contract/real-Lean tests for shared outcome ids
  and still-duplicate id/theorem/safe-id rejection.

## 2. Final-status precheck and lifecycle scope/cache

- [x] 2.1 Extract final-input refresh helper and precheck DoD prerequisites
  before opening a final-status session; record DoD refusal/failure without an
  empty privacy session.
- [x] 2.2 Keep post-handoff refresh/lifecycle path; update/add runner and gate
  tests for failing proof, repaired proof retry, and legitimate skipped final
  step.
- [x] 2.3 Make linked-change proof mandatory and record unrelated project proof
  failures as advisory in `LifecycleReport.proof_failures`; cache unchanged
  proof verification per change fingerprint and invalidate on input changes.

## 3. Active-ticket window

- [x] 3.1 Add `UNICRON_ACTIVE_TICKETS` env parser/config (default 3, range
  1..=8), tests, Compose pass-through, README/spec updates.
- [x] 3.2 Add ordered active-window repository query excluding `Done` and
  `Blocked`; apply the same window in trigger publish, admission, wake,
  manual session open, and reconcile.
- [x] 3.3 Update strict-order tests/specs/UI copy for active window and blocked
  exclusion; add concurrency tests proving up to N tickets are admitted and
  later tickets proceed past blocked ones.

## 4. Session reuse and duplicate-work reductions

- [x] 4.1 Add migration `0015_session_step_marker.sql`, `StoredSession.last_step_at`,
  store methods, and in-flight checks based on step marker.
- [x] 4.2 Reuse latest open session per `(ticket, role)` through admission and
  runner; open fresh on closed/model-changed/remote-gone; snapshot each step and
  finalize once; add runner/store/API tests and spec updates.
- [x] 4.3 Cache parsed sidecar library/bundles by source metadata/digest (and
  remote HEAD check) with invalidation tests; cache unchanged evidence-binding
  proof results per change fingerprint; avoid empty final-status privacy
  sessions; reuse role sessions across retries.

## 5. Changed files and side-by-side diff UI

- [x] 5.1 Record `LifecycleReport.base_commit_sha` on checkpoints/lifecycle
  and derive legacy baseline from matching change commits.
- [x] 5.2 Add SSR `changes` module and `/api/tickets/{id}/changes` +
  `/api/tickets/{id}/changes/{*path}` routes with path confinement, size/binary
  limits, and hunk DTOs; add server tests.
- [x] 5.3 Add drill-down “Changed files” section and responsive side-by-side
  diff view with accessible controls/CSS, SSR tests, and Playwright coverage.

## 6. Terminal default opt-in and persisted opt-out

- [x] 6.1 Flip `UNICRON_TERMINAL` parsing to default enabled for unset/blank,
  keep explicit false/off opt-out and invalid-value refusal; update config
  tests/spec/docs/Compose.
- [x] 6.2 Add migration `0016_factory_state_terminal_opt_out.sql`, state/store
  methods, settings API/DTO/UI toggle, effective-state resolver with env
  precedence, terminal endpoint enforcement, warnings, and API/terminal/E2E
  tests.

## 7. Grouped PRD promotion and extraction filtering

- [x] 7.1 Add deterministic `group_atomic_ideas` partition/coverage validation
  over evaluated order while leaving atomic Lean proof inputs unchanged.
- [x] 7.2 Promote whole groups into one ticket carrying all member intents,
  constraints, acceptance, bounded source excerpt, stable id, and legacy
  `idea_id` plus `idea_ids`/`group_id`; make auto-promotion group-aware within
  the 32-idea cap and legacy idempotent.
- [x] 7.3 Add extraction version 2 filtering for glossary/RFC/meta boilerplate
  while preserving version 1 revalidation of existing manifests.
- [x] 7.4 Expose groups/member counts in PRD DTO/UI and add core/server/SSR/E2E
  tests ensuring every intent remains covered/persisted.

## 8. Verification and lifecycle

- [x] 8.1 Run `cargo fmt --all --check`, workspace and wasm hydrate clippy,
  `cargo test --workspace`, Playwright suite where available, and
  `openspec validate --strict`.
- [x] 8.2 Update specs/config/README, archive the change, open PR, request
  Copilot review, resolve findings/conflicts, merge, clean branches, and pull
  fresh `main`.
