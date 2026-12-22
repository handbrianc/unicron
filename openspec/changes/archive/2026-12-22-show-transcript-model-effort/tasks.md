# Tasks

## 1. Transcript data model and mapping

- [x] 1.1 Add optional `TranscriptModel` (`provider`, `id`, optional `variant`) plus `model`/`previous_model` fields to `TranscriptEntry` in `crates/core/src/ports.rs`, re-export it, and update existing `TranscriptEntry` literals across the workspace to set `model: None, previous_model: None`; then verify `cargo check --workspace --all-targets` passes
- [x] 1.2 Add the matching `TranscriptModel` and optional `model`/`previous_model` fields with display helpers (`model_ref`, `effort`, `describe`) to `TranscriptMessage` in `crates/server/src/dto.rs`; map assistant models and `model-switched` entries (role, text, current/previous model) in `crates/server/src/state/mapping.rs`, persist them in `store_entry`, and map stored entries into the fallback response in `crates/server/src/state/mod.rs`; add mapping unit tests and verify targeted `unicron-server` tests pass

## 2. Transcript UI and stub coverage

- [x] 2.1 Render assistant model/effort metadata and structured model-switch from/to notices in `crates/server/src/app/board.rs` and style them in `crates/server/assets/board.css` without breaking existing `.msg-*` markup; add an integration test in `crates/server/tests/api.rs` covering live assistant model/effort, model-switch from/to fields/text, and the persisted fallback after stop; verify targeted `unicron-server` tests pass
- [x] 2.2 Extend `crates/server/examples/stub_opencode.rs` to emit/record `model-switched` messages and carry session/assistant model references, and add a Playwright E2E test in `e2e/tests/board.spec.ts` asserting assistant model/effort and from → to model-switch rendering; verify stub unit tests and any available E2E check pass

## 3. Documentation, verification, and archive

- [x] 3.1 Update `README.md` and `openspec/config.yaml` baseline notes to document transcript model/effort display and model-switch records; verify `openspec validate show-transcript-model-effort --strict` passes
- [x] 3.2 Run `openspec validate show-transcript-model-effort --strict`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets`, and `cargo test --workspace`; verify all checks pass
- [x] 3.3 Archive the change to sync the spec delta into `openspec/specs/`, verify `openspec status` shows the change archived cleanly, commit the change on its branch, push, and open a pull request
