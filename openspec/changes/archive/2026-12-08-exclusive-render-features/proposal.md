# Proposal

## Why

`cargo test -p unicron-server --all-features` compiles Leptos with **both**
`ssr` and `hydrate` enabled and then panics in every API test at runtime
(`spawn_local` called outside a `task::LocalSet`): with `hydrate` on, the
Leptos client runtime is active during SSR rendering. Leptos 0.8 defines
`ssr` and `hydrate` as two separate build configurations — the Axum server
(default features) and the Trunk WASM islands build
(`Trunk.toml`: `no_default_features = true, features = ["hydrate"]`) — and
does not guard the combination itself, so the misconfiguration currently
surfaces only as a confusing panic twelve tests deep.

## What Changes

- `unicron-server` refuses to compile when `ssr` and `hydrate` are enabled
  together: a `compile_error!` guard names the two real build
  configurations and how to build each.
- The README's dev-loop section documents the two configurations and the
  WASM-shape check command (`cargo clippy -p unicron-server
  --no-default-features --features hydrate --lib`), so `--all-features`
  is no longer an attractive way to run "everything".
- The port-4096 test skip in `unicron-config` probes the URL the test
  uses (`check_opencode`) instead of binding `127.0.0.1` — a bind check
  misses an IPv6-only listener, which an orphaned `opencode serve` (left
  behind by a killed `unicron serve` boot check) exposed while validating
  this change.

## Capabilities

### New Capabilities

- (none) — build/test hygiene, no behavior change; `.openspec.yaml` sets
  `skip_specs: true`.

### Modified Capabilities

- (none)

## Impact

- `crates/server/src/lib.rs` — the feature guard.
- `README.md` — one paragraph in the development section.
- Supersedes the `cargo clippy --workspace --all-features --all-targets`
  invocations recorded during the current change stack's validation: the
  canonical commands become plain `cargo clippy` / `cargo test` (default
  features = `ssr`) plus the WASM-shape clippy above. The four applied
  sibling changes' `tasks.md` entries keep their historical commands; this
  change's verification commands are the ones to use going forward.
- No dependency changes; Trunk's hydrate build is unaffected (it never
  enables `ssr`).
