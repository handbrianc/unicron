//! The WASM islands entry, built by trunk (`trunk build`) for
//! `wasm32-unknown-unknown` into `dist/pkg/`. The Leptos islands script
//! imports this module and calls the exported `hydrate()`, which hydrates
//! each island present on the server-rendered page.

#[cfg(feature = "hydrate")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn hydrate() {
    unicron_server::hydrate_islands_entry();
}

#[cfg(not(feature = "hydrate"))]
fn main() {}

#[cfg(feature = "hydrate")]
fn main() {}
