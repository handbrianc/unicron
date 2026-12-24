# Tasks: fix-opencode-terminal-access

## 1. OpenSpec planning

- [x] 1.1 Create change branch and OpenSpec change `fix-opencode-terminal-access`
- [x] 1.2 Write proposal, spec deltas, design, and these tasks

## 2. Implementation

- [x] 2.1 In `crates/server/src/proxy.rs`, derive the configured upstream origin and rewrite a same-origin browser `Origin` to that origin on proxied HTTP requests and WebSocket upgrades; leave cross-origin or absent origins unchanged
- [x] 2.2 In `crates/server/src/app/board.rs`, render the OpenCode deep link only for non-closed sessions while keeping closed state and transcript controls
- [x] 2.3 Extend proxy integration tests (`crates/server/tests/proxy.rs`) to record and cover same-origin Origin translation, cross-origin preservation for HTTP and WebSocket, and terminal tunneling
- [x] 2.4 Extend dashboard E2E tests (`e2e/tests/board.spec.ts`) to assert closed session rows omit the OpenCode deep link while live rows keep it

## 3. Documentation, verification, and archive

- [x] 3.1 Update `README.md` and sync the `service-proxy`, `session-linkage`, and `kanban-board` specs
- [x] 3.2 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets`, hydrate clippy, `cargo test --workspace`, and relevant Playwright board specs
- [x] 3.3 Validate the OpenSpec change with `openspec validate fix-opencode-terminal-access --strict`, archive it, commit, push the branch, and open a PR
