# Tasks

## 1. Configuration and CLI

- [x] 1.1 In `crates/config/src/config.rs`, remove `ENV_OPENCHAMBER_URL`, `EndpointsConfig.openchamber`, `ConfigSources.openchamber`, `Config::openchamber_url()`, the environment override, provenance wiring, validation entry, and OpenChamber comments; remove `ENV_OPENCHAMBER_URL` re-export from `crates/config/src/lib.rs`. Update config unit tests: drop the OpenChamber config key/assertions and the OpenChamber-specific validation test, keeping authority-less and empty-env coverage for remaining endpoints. Verify: `cargo test -p unicron-config` passes.
- [x] 1.2 In `src/main.rs`, remove `ENV_OPENCHAMBER_URL` import/use, the `UNICRON_OPENCHAMBER_URL` header mention, the `openchamber` field in the `init` config literal, the `config check`/`status` openchamber endpoint line, and stale doc comments. Verify: `cargo test -p unicron` (root crate) passes.
- [x] 1.3 In `crates/opencode-client/src/lib.rs` and `crates/opencode-client/tests/live_smoke.rs`, reword comments that cite OpenChamber as a basic-auth example to a generic password-protected server. Verify: `cargo check -p unicron-opencode-client --all-targets` passes.

## 2. Server and tests

- [x] 2.1 Remove `TicketDetail.openchamber` from `crates/server/src/dto.rs`; update its doc comment on remaining fields if needed. Remove `AppServices.openchamber` from `crates/server/src/state/mod.rs`, plus its construction in `in_memory`/`ticket_detail` and in `crates/server/src/real.rs`. Verify: `cargo check -p unicron-server --all-targets` compiles after test fixtures are updated.
- [x] 2.2 In `crates/server/src/app/board.rs`, remove the `data.openchamber` conditional label/base URL, the "OpenChamber not connected" badge, and OpenChamber comments; always use `opencode_session_link` and label links "open in OpenCode". Verify: `cargo test -p unicron-server` passes.
- [x] 2.3 Update server test fixtures in `crates/server/tests/api.rs`, `crates/server/tests/proxy.rs`, `crates/server/tests/link_back.rs` to drop `openchamber: None`. Verify: `cargo test -p unicron-server` passes.

## 3. E2E and documentation

- [x] 3.1 Update `e2e/global-setup.ts` header comment and `e2e/tests/board.spec.ts`: remove the "OpenChamber not connected" badge assertion and reword comments/assertions to the always-same-origin OpenCode deep link. Verify: TypeScript checks or `e2e` build/lint if available; otherwise inspect diff.
- [x] 3.2 Update `openspec/config.yaml` context to drop OpenChamber from the integrations, v0 scope, and same-origin deep-link description. Verify: grep finds no OpenChamber reference in active config/context.
- [x] 3.3 Update active specs via archive sync: `session-linkage` Purpose and requirement/scenarios become OpenCode-only; `factory-configuration` endpoint-validation requirement drops OpenChamber. Verify: `openspec validate --all` and grep finds no OpenChamber reference under `openspec/specs/` and `openspec/config.yaml`.

## 4. Validation and lifecycle

- [x] 4.1 Run `cargo fmt --check`, `cargo clippy --workspace --all-targets`, and `cargo test --workspace` with the removed config/server/code/e2e changes applied. Verify: all gates green (or unreachable-infra skips documented).
- [x] 4.2 Run `openspec validate remove-openchamber-support`, then `openspec archive remove-openchamber-support` to sync delta specs into `openspec/specs/` and archive the change. Verify: active specs have no OpenChamber mention; archive contains the completed change.
- [x] 4.3 Commit the change on branch `change/remove-openchamber-support` (never `main`), push, and open a reviewed PR against `main`. Verify: PR is open with the change archived in the diff.
