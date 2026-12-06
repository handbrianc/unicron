//! The Leptos app: the SSR shell and the page (the sea around the island).

pub mod board;
pub mod fns;

use leptos::prelude::*;

use crate::dto::BoardData;

/// The HTML document shell. `HydrationScripts` with `islands=true` loads the
/// WASM islands runtime (built by trunk into `dist/pkg/`); everything else is
/// plain server-rendered HTML. Server-side only: the client hydrates islands,
/// never the shell.
#[cfg(feature = "ssr")]
pub fn shell(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8" />
                <meta name="viewport" content="width=device-width, initial-scale=1" />
                <title>"unicron — factory board"</title>
                <HydrationScripts options islands=true />
                <style>{include_str!("../../assets/board.css")}</style>
            </head>
            <body>
                <App />
            </body>
        </html>
    }
}

/// The board page. The initial board data is resolved by the route handler
/// before the shell renders and provided via context, so the island is
/// server-rendered INLINE (no suspense fallback, no deferred template): the
/// page is fully readable without JavaScript, and the island hydrates in
/// place once the WASM module loads.
#[component]
pub fn App() -> impl IntoView {
    let initial = use_context::<BoardData>().unwrap_or_default();

    view! {
        <div class="page">
            <header class="topbar">
                <h1 class="brand">"unicron"</h1>
                <span class="muted">
                    "factory board — tickets flow left to right; blocked work needs a human"
                </span>
            </header>
            <board::BoardIsland initial=initial />
        </div>
    }
}
