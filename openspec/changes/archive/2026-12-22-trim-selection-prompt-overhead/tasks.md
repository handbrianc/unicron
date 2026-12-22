# Tasks

## 1. Compact document catalog summaries

- [x] 1.1 Add `DOCUMENT_CATALOG_SUMMARY_MAX_CHARS = 160` and a word-boundary `compact_summary` helper in `crates/config/src/library.rs`, and render the compacted excerpt in both `document_catalog()` and selected-document headers of `catalog_for_documents()` while keeping ids, titles, paths, piece ids, headings, lengths, and totals exact; verify `cargo test -p unicron-config library` covers unchanged short summaries, word-boundary truncation with ellipsis, cap enforcement, unicode character counting, and catalog rendering
- [x] 1.2 Update affected config crate tests and module docs for the compact catalog excerpts and verify `cargo test -p unicron-config` passes

## 2. Selection prompt economy and operating rules

- [x] 2.1 Update `build_piece_selection_prompt` in `crates/orchestrator/src/runner.rs` to state the budget, necessity ordering, runner-applied prefix trimming without exact-sum arithmetic, and preference for fewer genuinely necessary pieces; keep parser and `apply_piece_budget` semantics unchanged; verify `cargo test -p unicron-orchestrator runner` prompt tests assert the new wording while budget tests still pass
- [x] 2.2 Add operating rules to `build_task_prompt` for avoiding redundant Openspec workflow-guide reads/bounded reads, and avoiding duplicate build/test runs within a role unless inputs changed; verify runner prompt tests assert the new rules for every role with and without context reuse
- [x] 2.3 Update module documentation in `crates/orchestrator/src/runner.rs` for the revised selection/operating prompt behavior and verify `cargo test -p unicron-orchestrator` passes

## 3. Documentation and integration verification

- [x] 3.1 Update `README.md` and `openspec/config.yaml` implemented-baseline notes for compact catalog summaries, refined piece-selection prompt economy, and the added operating rules; verify `openspec validate trim-selection-prompt-overhead --strict` passes
- [x] 3.2 Run `cargo fmt --check`, `cargo clippy --workspace --all-targets`, and `cargo test --workspace`; verify all checks pass
- [x] 3.3 Archive the change to sync specs into `openspec/specs/` and verify `openspec status` shows the change archived cleanly
