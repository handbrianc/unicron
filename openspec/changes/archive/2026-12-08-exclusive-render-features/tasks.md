# Tasks: exclusive-render-features

## 1. Guard and docs

- [x] 1.1 `crates/server/src/lib.rs`: `#[cfg(all(feature = "ssr",
  feature = "hydrate"))] compile_error!(…)` naming both build
  configurations (default features = the Axum server; `--no-default-features
  --features hydrate` = the Trunk WASM islands build) and referencing
  `Trunk.toml`
- [x] 1.2 `README.md` development section: one paragraph on the two
  render configurations and the validation commands (plain
  `cargo clippy`/`cargo test` for the server shape; the hydrate-shape
  clippy for the WASM build; no `--all-features`)
- [x] 1.3 `crates/config/src/opencode.rs`: `port_4096_available` probes
  `check_opencode("http://localhost:4096")` instead of binding
  `127.0.0.1` (the bind check misses an IPv6-only listener — see the
  proposal)

## 2. Verification

- [x] 2.1 `cargo clippy --workspace --all-targets` and
  `cargo clippy -p unicron-server --no-default-features --features hydrate
  --lib` both clean; `cargo test --workspace` green (default features)
- [x] 2.2 `cargo test -p unicron-server --all-features` fails to compile
  with the guard message (the intended loud failure)
