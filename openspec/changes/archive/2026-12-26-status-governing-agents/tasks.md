# Tasks

## 1. Domain status routing and role vocabulary

- [x] 1.1 Add the twelve specialist `ActorRole` variants (`ux_researcher`, `product_designer`, `frontend_engineer`, `data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`, `technical_writer`, `devops_release_engineer`, `site_reliability_engineer`, `support_engineer`, `privacy_compliance_engineer`), update `ActorRole::ALL`/`as_str`/`FromStr`, and add `ActionOutcome::Skipped`; verify `cargo test -p unicron-core event` and `cargo test -p unicron-core ticket`.
- [x] 1.2 Replace `Status::next_pipeline` with `Status::next_status` following `Status::ALL` lifecycle order (skipping `Blocked`, terminal `Done`), update `can_advance_to` and `Status::default_role` to cover every non-terminal non-blocked status (blocked/done `None`); update the status unit test to assert the full chain and role mapping; verify `cargo test -p unicron-core status`.
- [x] 1.3 Remap `machine::gate_for` to `(Idea, UxResearcher) => Proposal`, `(Ready, Implementing) => DefinitionOfReady`, `(PrivacyComplianceEngineer, Done) => DefinitionOfDone`, and update gate/transition tests and doc comments; verify `cargo test -p unicron-core machine` and `cargo test -p unicron-core gate`.
- [x] 1.4 Update core ports/memory/test_support fixtures and walks for the expanded 18-status chain (`WorkTrigger::for_status` role lookup, advance walks, fixture tickets reaching verifying/done), and run `cargo test -p unicron-core --lib`.

## 2. Persistence migration and mappings

- [x] 2.1 Add `crates/core/migrations/0009_status_agent_roles.sql` widening `ticket_events.role` and `sessions.role` CHECK constraints to the sixteen agent role slugs plus `human`/`system`, and widening `ticket_events.outcome` to include `'skipped'`; verify migration applies in `cargo test -p unicron-core --test pg_migrations` (skips cleanly without Postgres).
- [x] 2.2 Update `crates/core/src/pg/mod.rs` role/outcome mapping and round-trip tests for all sixteen roles and `skipped`; verify `cargo test -p unicron-core pg` (or `--lib` when Postgres is unavailable) and `cargo test -p unicron-core --test pg_ticket_repo` with Postgres when available.

## 3. Configuration and installed agent definitions

- [x] 3.1 Extend `unicron_config::Role`/`ROLES` to all sixteen roles in lifecycle order, add the twelve `RolesConfig` optional role fields and `Config` role accessors, and update model/selection/provenance resolution; add tests covering specialist overrides/fallbacks; verify `cargo test -p unicron-config config role`.
- [x] 3.2 Extend `crates/config/src/agents.rs` to sixteen `AGENT_DEFINITIONS` (keep the four existing definitions unchanged; add concise specialist role duty bodies derived from the bestpractices role foundations, all with restricted permissions); update install tests to expect sixteen definitions, preserve hand-tuned files, and assert specialist restricted permissions; verify `cargo test -p unicron-config agents`.
- [x] 3.3 Update orchestrator `models.rs` (`config_role` for sixteen actor roles, `RoleModels` resolution) and its tests; verify `cargo test -p unicron-orchestrator models`.

## 4. Server bootstrap, board, reconcile, and CLI

- [x] 4.1 Add role-agent-definitions bootstrap marking and backfill: check all sixteen `.opencode/agents/<role>.md` files in `project_is_bootstrapped`/creation-step reporting, add `BootstrapStep::RoleAgents` (first action in `SystemProjectBootstrapper::ensure` calling `install_agent_definitions(project, false)`), and add bootstrap/server tests for fresh seeding, missing-definition backfill, and preservation of existing definitions; verify `cargo test -p unicron-server bootstrap` and project-creation tests.
- [x] 4.2 Update server DTO/board mapping: `PIPELINE` becomes the 18-entry non-blocked lifecycle chain derived in lockstep with `Status::next_status`; board advance targets the lifecycle successor and offers advance on every non-terminal non-blocked column; expose `needed`/`needfulness_reason` on `BestPracticesAuditInfo` and render `skipped` outcome/decision in the drill-down; add exhaustive match arms for new roles/outcomes; verify `cargo test -p unicron-server --lib` and `cargo test -p unicron-server --test api`.
- [x] 4.3 Update `crates/server/src/real.rs` reconcile/gate logic to `next_status` and verify Proposal refusal at `idea→ux_researcher` still triggers drafted-proposal link-back while final DoD refusal does not wait; add/adjust reconcile tests; verify `cargo test -p unicron-server real` (or targeted reconcile tests).
- [x] 4.4 Update CLI status/role output paths affected by expanded `ROLES`/status chain and any root crate config-check expectations; verify `cargo test -p unicron --bin unicron` (or root package test target) and `cargo run -- config check` smoke check.

## 5. Orchestrator needfulness, routing, and final-status lifecycle

- [x] 5.1 Add `NOT_NEEDED` verdict parsing (`unicron-verdict: not-needed: <reason>`), `OutcomeKind::Skipped`/`RoleOutcome::skipped`, non-failing escalation-engine handling, `BestPracticesAudit` `needed`/`needfulness_reason` fields, `StepOutcome::Skipped`, `ActionOutcome::Skipped`, `step_action` arms for all sixteen roles, and `step_ask` arms for the twelve specialist statuses; verify `cargo test -p unicron-orchestrator runner` parser/ask tests and `cargo test -p unicron-orchestrator engine`.
- [x] 5.2 Add the needfulness instruction block to the task prompt (definition of needed, evaluate-before-work rule, not-needed protocol, no file changes on skip) and set audit needed/reason on completed vs skipped verdicts; add prompt/parser tests; verify `cargo test -p unicron-orchestrator runner` prompt tests.
- [x] 5.3 Update `apply_step_outcome_inner` to treat `Completed | Skipped` as successful handoff and advance to `next_status`, keep gate refusals recorded (including skip crossing an unmet gate), and add tests for skip advancement, planner skip blocked by Proposal gate, specialist completion handoff; verify `cargo test -p unicron-orchestrator runner`.
- [x] 5.4 Generalize the Definition-of-Done refusal step-failure path and project lifecycle finalizer trigger to the final non-terminal status (`privacy_compliance_engineer → done`), including checkpoint reuse, lifecycle-failure failed step, and test-results rebase; add tests that a failed DoD/lifecycle fails only the final status step and counts toward escalation; verify targeted `cargo test -p unicron-orchestrator runner`.
- [x] 5.5 Update existing orchestrator/runner stub/e2e tests and fixtures for the expanded chain and final-status lifecycle timing (existing transcripts without `not-needed` remain needed; update status walks, gate expectations, lifecycle timing, and stub scripts); verify `cargo test -p unicron-orchestrator` (including integration tests).

## 6. Browser E2E and documentation

- [x] 6.1 Update Chromium E2E specs/features for the lifecycle advance behavior and specialist role columns (advance action on role statuses, no advance on blocked/done, skip handoff rendering if covered); verify `cd e2e && npm test`.
- [x] 6.2 Update documentation: `README.md` role/agent counts and status routing description, and `openspec/config.yaml` context (role count, agent definitions, status routing/needfulness decisions); verify the docs name sixteen roles and full lifecycle routing with `grep`.

## 7. Integration validation

- [x] 7.1 Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, hydrate clippy for `wasm32-unknown-unknown` when installed, `cargo test --workspace`, and `openspec validate status-governing-agents --strict`; fix failures and record results.
- [x] 7.2 Verify a local SSR render of the board shows all nineteen columns, advance targeting on role statuses, and the new audit fields render without hydration errors.

## 8. Change lifecycle closeout

- [x] 8.1 After operator review and approval, sync the delta specs into `openspec/specs/`, archive the change (`openspec archive status-governing-agents --yes`), commit on branch `change/status-governing-agents`, push, and open a PR.
