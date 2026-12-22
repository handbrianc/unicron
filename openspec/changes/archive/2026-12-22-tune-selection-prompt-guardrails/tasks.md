# Tasks

## 1. Prompt guardrail tuning

- [x] 1.1 Update the redundant-reading operating rule in `build_task_prompt` in `crates/orchestrator/src/runner.rs` to rely on ticket context/change artifacts, avoid opening OpenSpec skill/command guides or CLI help unless a required step is unclear, prefer `openspec instructions` when CLI guidance is needed, and bound long output; update the runner prompt tests to assert the new wording for every role with and without context reuse
- [x] 1.2 Update the verdict protocol wording in `build_task_prompt` to require a plain final verdict line without backticks or code fences, and add verdict-line normalization in `parse_verdict`/`parse_verdict_line` accepting one matching pair of inline-code backticks while keeping missing/unrecognized verdicts failing; add parser and prompt tests
- [x] 1.3 Update module documentation in `crates/orchestrator/src/runner.rs` and verify `cargo test -p unicron-orchestrator runner` passes

## 2. Documentation and integration verification

- [x] 2.1 Update `README.md` and `openspec/config.yaml` baseline notes for the revised operating rule and verdict parsing tolerance; verify `openspec validate tune-selection-prompt-guardrails --strict` passes
- [x] 2.2 Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets`, and `cargo test --workspace`; verify all checks pass
- [x] 2.3 Archive the change to sync specs into `openspec/specs/` and verify `openspec status` shows the change archived cleanly
