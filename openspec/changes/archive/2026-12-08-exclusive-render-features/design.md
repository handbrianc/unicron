# Design

## Context

`unicron-server` is the only crate with Leptos; its features mirror the
official Leptos layout (`default = ["ssr"]`, `hydrate = ["leptos/hydrate",
… ]`), and `Trunk.toml` builds the WASM side with
`no_default_features = true, features = ["hydrate"]`. Both real
configurations work; only `--all-features` (both on) is broken, and
Leptos 0.8 compiles it happily and panics at runtime.

## Goals / Non-Goals

**Goals:**

- The impossible configuration fails at compile time with a message that
  names both real configurations.
- The two real configurations are covered by validation commands and
  documented.

**Non-Goals:**

- No attempt to make `ssr` + `hydrate` coexist (that is Leptos's domain,
  not ours).
- No CI wiring (none exists yet); the commands land in the README for the
  next person and for future CI.

## Decisions

### D1 — `compile_error!` guard, not silent test-gating

`#[cfg(all(feature = "ssr", feature = "hydrate"))] compile_error!(…)` at
the top of `crates/server/src/lib.rs`. Alternative — `#![cfg(all(feature =
"ssr", not(feature = "hydrate")))]` on the test crates — rejected: it
silently runs zero tests under `--all-features`, which is worse than a
panic for discoverability. Docs-only was rejected for the same reason: the
footgun must not compile.

### D2 — WASM-shape validation targets the lib

Trunk builds the library only; the test binaries are not part of the WASM
build. So the hydrate-side check is
`cargo clippy -p unicron-server --no-default-features --features hydrate --lib`,
and the test suite runs once with default features (`ssr`), matching what
the Leptos book documents for SSR projects (server: default/`ssr` build;
client: `--no-default-features --features=hydrate`).

## Risks / Trade-offs

- [`cargo clippy --workspace --all-features` (used informally during this
  stack's validation) now fails] → intended; the README documents the
  replacement, and the sibling changes' tasks.md keep their historical
  record with the supersession noted in this proposal's Impact.
- [A future crate adding Leptos would need its own guard] → the guard
  lives where the features live; if the app moves, the guard moves with
  it.

## Migration Plan

None — one attribute and a README paragraph. Rollback is revert.

## Open Questions

- None.
