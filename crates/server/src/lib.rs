//! The unicron web server: Axum API + Leptos SSR board with islands.
//!
//! Layout:
//! - [`dto`] — wire types shared by SSR and the WASM islands.
//! - [`app`] — the Leptos app: shell, routes, pages, islands, server functions.
//! - [`events`] — board event fan-out (SSE source seam).
//! - [`files`] — the factory project's OpenSpec documents over HTTP.
//! - [`state`] — application state over the core ports + shared domain actions.
//! - [`api`] — the JSON API (`/api/…`).
//! - [`sse`] — `GET /api/events` (SSE live updates).
//! - [`relay`] — OpenCode event relay (session activity, transcript updates).
//! - [`lifecycle`] — post-Done project lifecycle finalizer (cleanup, archive,
//!   guidance refresh, commit).
//! - [`terminal`] — the opt-in host shell WebSocket endpoint (PTY-backed).
//! - [`proxy`] — the OpenCode reverse proxy (the router's fallback).
//! - [`serve`] — router construction, bind resolution, and the serve loop.
//!
//! Feature gates follow the Leptos conventions: `ssr` (default) builds the
//! server, `hydrate` builds the WASM islands entry (`bin/board_hydrate.rs`).

// The two configurations are mutually exclusive (Leptos compiles both
// together without complaint, and the client runtime then panics in SSR
// paths — `spawn_local` outside a `LocalSet`). Trunk.toml builds the WASM
// side with `--no-default-features --features hydrate`; everything else
// (build, test, clippy) runs on default features (`ssr`).
#[cfg(all(feature = "ssr", feature = "hydrate"))]
compile_error!(
    "unicron-server's `ssr` and `hydrate` features are mutually exclusive: \
     default features build the Axum server (`ssr`); the WASM islands build \
     is `cargo clippy/build -p unicron-server --no-default-features \
     --features hydrate --lib` (what Trunk.toml drives). \
     Run tests and clippy with default features."
);

pub mod dto;

/// The SSE endpoint: the route the server registers ([`crate::serve`]) and
/// the board island subscribes to ([`crate::app::board`]) — one spelling for
/// both sides of the wire.
pub const EVENTS_PATH: &str = "/api/events";

/// Same-origin mount for the proxied OpenCode web UI: the board's deep links
/// use `/opencode/?session=<id>`, and the reverse proxy strips this prefix
/// before forwarding so OpenCode's relative UI assets resolve under the mount.
pub const OPENCODE_MOUNT: &str = "/opencode";

/// The Leptos app (shell, islands, server functions). Compiled on both sides:
/// the `ssr` build server-renders the page, the `hydrate` build links the
/// island components into the WASM module (the islands runtime calls their
/// generated `#[wasm_bindgen]` hydrate functions by name).
pub mod app;

/// WASM islands entry, called by the `board_hydrate` bin's exported
/// `hydrate()` (which the Leptos islands script invokes on page load).
/// Kept in the lib so the island components are linked into the wasm module.
#[cfg(feature = "hydrate")]
pub fn hydrate_islands_entry() {
    leptos::mount::hydrate_islands();
}

#[cfg(feature = "ssr")]
pub mod api;
#[cfg(feature = "ssr")]
pub mod bootstrap;
#[cfg(feature = "ssr")]
pub mod changes;
#[cfg(feature = "ssr")]
pub mod credential_boundary;
#[cfg(feature = "ssr")]
pub mod events;
#[cfg(feature = "ssr")]
pub mod files;
#[cfg(feature = "ssr")]
pub mod hosttools;
#[cfg(feature = "ssr")]
pub mod lifecycle;
#[cfg(feature = "ssr")]
pub mod prd;
#[cfg(feature = "ssr")]
pub mod proxy;
#[cfg(feature = "ssr")]
pub mod real;
#[cfg(feature = "ssr")]
pub mod relay;
#[cfg(feature = "ssr")]
pub mod serve;
#[cfg(feature = "ssr")]
pub mod terminal;

/// Run the dashboard (re-exported so callers use `unicron_server::serve`).
#[cfg(feature = "ssr")]
pub use serve::serve;
#[cfg(feature = "ssr")]
pub mod sse;
#[cfg(feature = "ssr")]
pub mod state;
