# Tasks: persistence-default-stack

## 1. Serve runs the persisted stack

- [x] 1.1 `crates/server/src/serve.rs`: call `real::start` unconditionally;
  delete the `UNICRON_STACK` match and `ENV_STACK` use; validate both
  endpoints are configured (config-only check) before OpenCode
  provisioning, with the D2 error messages
- [x] 1.2 `crates/server/src/real.rs`: remove `ENV_STACK`; reword the
  endpoint errors to operator language (name the endpoint and its
  configuration surface: `DATABASE_URL` / `[endpoints] postgres`,
  `NATS_URL` / `[endpoints] nats`); update the module docs
- [x] 1.3 `crates/server/src/state.rs`: resolve the wiring-seam comment;
  mark `AppServices::in_memory` test-only in its docs (body unchanged);
  verify `cargo test -p unicron-server` still passes untouched

## 2. Config, Compose, and docs

- [x] 2.1 `docker-compose.yml`: drop `UNICRON_STACK: real` from `app` and
  `e2e-app`; update the comments that reference the knob
- [x] 2.2 `crates/server/Cargo.toml` comment and `openspec/config.yaml`
  context: replace the stack-selection wording with the default-stack
  description
- [x] 2.3 `README.md`: state that `serve` requires Postgres and the broker
  reachable (endpoints from `unicron init` defaults or env), and drop the
  stack knob from any knob list

## 3. Verification

- [x] 3.1 `cargo fmt && cargo clippy --workspace && cargo test --workspace`
  green; grep confirms no `UNICRON_STACK`/`ENV_STACK` references remain
- [x] 3.2 Live check: `serve` with endpoints unconfigured exits non-zero
  with the actionable message; `serve` against the Compose infra boots,
  and a ticket created before a restart is still on the board after
- [x] 3.3 Compose e2e suite (`e2e/playwright.compose.config.ts`) passes
  without `UNICRON_STACK` in either service
