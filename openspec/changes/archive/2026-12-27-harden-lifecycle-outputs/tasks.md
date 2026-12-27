# Tasks

## 1. Lifecycle output reconciliation

- [x] 1.1 Implement post-archive active-path rewriting for Markdown/JSON/YAML/text artifacts and repository docs, skipping evidence logs and binary files
- [x] 1.2 Label archived `verification-plan.json` as a planning snapshot with `final_results_ref` to archived `test-results.json`; reject malformed plan JSON
- [x] 1.3 Replace placeholder `## Purpose` bodies in synced main specs and append a fallback non-empty `context:` block to `openspec/config.yaml` when absent
- [x] 1.4 Normalize `/init`-generated `## Repo state` / `## Repository state` sections during guidance refresh while preserving CodeGraph markers and lifecycle block

## 2. Specialist documentation proportionality and freshness prompts

- [x] 2.1 Add risk-proportional, non-duplication, stable-reference, and not-needed guidance to specialist and post-verification step asks
- [x] 2.2 Update technical-writer ask to prefer stable main spec links, avoid TBD/volatile metadata, and maintain `openspec/config.yaml` context

## 3. Browser-test hydration audit

- [x] 3.1 Replace raw `page.goto` with hydrated-board waits in board live-update tests that mutate tickets via API before SSE assertions, keeping raw navigation only for pre-hydration and no-JS tests

## 4. Tests, spec sync, and closeout

- [x] 4.1 Add lifecycle tests covering archive reference rewriting, plan snapshot labeling and malformed refusal, spec purpose/config context repair, repo-state normalization, and idempotent retry
- [x] 4.2 Add runner prompt tests for specialist proportionality and technical-writer freshness guidance
- [x] 4.3 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, focused lifecycle/runner tests, workspace tests, and Playwright checks
- [x] 4.4 Sync the `agent-orchestration` spec delta, update `openspec/config.yaml` context, archive the change, commit, and open a PR
