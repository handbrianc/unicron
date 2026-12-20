# Tasks: fix-opencode-ui-deep-link

## 1. OpenSpec planning

- [x] 1.1 Create change branch `fix/opencode-ui-deep-link` and OpenSpec change
  `2026-12-19-fix-opencode-ui-deep-link`
- [x] 1.2 Write proposal, capability spec deltas, design, and these tasks;
  validate with `openspec validate 2026-12-19-fix-opencode-ui-deep-link --strict`

## 2. Implementation

- [x] 2.1 Add `OPENCODE_MOUNT` constant in `crates/server/src/lib.rs` and use
  it in the board's `opencode_session_link` (`/opencode/?session=<id>`);
  remove obsolete base64url origin-key encoding
- [x] 2.2 Update `crates/server/src/proxy.rs` to strip the `/opencode` mount
  prefix (exact `/opencode` and `/opencode/...`) while preserving query,
  method, headers, body, credentials, and streaming
- [x] 2.3 Update `crates/server/examples/stub_opencode.rs` to serve the session
  page at `/` keyed by the `session` query parameter
- [x] 2.4 Update `crates/server/tests/proxy.rs`, board unit tests, and
  `e2e/tests/board.spec.ts` for the new link and mount behavior
- [x] 2.5 Update `README.md` and specs for the `/opencode/` UI mount

## 3. Verification and archive

- [x] 3.1 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets`,
  hydrate clippy, and `cargo test --workspace`
- [x] 3.2 Sync specs into `openspec/specs/`, archive the change, commit, push,
  open a PR, and deploy the rebuilt stack
