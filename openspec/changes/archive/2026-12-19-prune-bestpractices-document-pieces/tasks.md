# Tasks: prune-bestpractices-document-pieces

## 1. OpenSpec planning

- [x] 1.1 Create change branch `change/prune-bestpractices-document-pieces`
  and OpenSpec change `2026-12-19-prune-bestpractices-document-pieces`
- [x] 1.2 Write proposal, capability spec deltas, design, and these tasks;
  validate with `openspec validate 2026-12-19-prune-bestpractices-document-pieces --strict`

## 2. Config: document and piece library

- [x] 2.1 Extend `crates/config/src/library.rs`: parse documents (id, path,
  title, summary) and pieces at all heading levels; add `SidecarDocument`,
  `documents()`, `document_catalog()`, `catalog_for_documents()`,
  `resolve_documents()`, and scoped `resolve_pieces()`
- [x] 2.2 Export new types from `crates/config/src/lib.rs`, update sidecar
  loader usage/tests, and add library tests for summaries, catalogs, scoped
  piece resolution, all-level headings, and document resolution

## 3. Orchestrator: two-stage document -> piece selection

- [x] 3.1 Add `DOCUMENTS_PREFIX`, `PIECES_PREFIX`,
  `parse_document_selection`, `parse_piece_selection`,
  `build_document_selection_prompt`, and `build_piece_selection_prompt` in
  `crates/orchestrator/src/runner.rs`
- [x] 3.2 Update `RoleRunner::run_step` to run document selection, scope piece
  catalog/resolution to selected documents, prune pieces, and inject only
  selected piece text into the task prompt; preserve `none`, failure, unknown,
  and no-library semantics
- [x] 3.3 Update/add runner tests for both parsers, prompt content, scoped
  resolution, two-selection flow, none cases, selection failures, and
  single-prompt fallback

## 4. Server stub and docs

- [x] 4.1 Update `crates/server/examples/stub_opencode.rs` to answer the
  document and piece selection turns without side effects or attempt counting
- [x] 4.2 Update `openspec/config.yaml` implemented-baseline note and README
  bestpractices description

## 5. Verification and archive

- [x] 5.1 `cargo fmt --check`, `cargo clippy --workspace --all-targets`,
  `cargo clippy -p unicron-server --no-default-features --features hydrate --lib`
- [x] 5.2 `cargo test --workspace` green
- [x] 5.3 Sync specs into `openspec/specs/`, archive the change, commit on the
  branch, push, and open a PR
