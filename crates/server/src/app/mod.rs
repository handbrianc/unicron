//! The Leptos app: the SSR shell and the page (the sea around the island).

pub mod board;
pub mod fns;
pub mod terminal;

use leptos::prelude::*;

use crate::dto::BoardData;

/// The localStorage key used by the hydrated theme toggle (the pre-paint head
/// bootstrap below spells the same key in its inline JavaScript).
#[cfg(feature = "hydrate")]
pub(crate) const THEME_STORAGE_KEY: &str = "unicron-board-theme";

/// Pre-paint theme bootstrap: applies a stored explicit `"light"`/`"dark"`
/// choice to the document root before the stylesheet and hydration scripts
/// load. Storage access is guarded with `try/catch`; no valid choice leaves
/// `data-theme` unset so the CSS `prefers-color-scheme` rules apply.
#[cfg(feature = "ssr")]
pub(crate) const THEME_BOOTSTRAP_JS: &str = r#"(function(){try{var t=window.localStorage.getItem("unicron-board-theme");if(t==="light"||t==="dark"){document.documentElement.dataset.theme=t;}}catch(e){}})();"#;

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
                <script>{THEME_BOOTSTRAP_JS}</script>
                <HydrationScripts options islands=true />
                <style>{include_str!("../../assets/board.css")}</style>
                <link rel="stylesheet" href="/assets/terminal/terminal.css" />
                <script defer src="/assets/terminal/terminal.js"></script>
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
                <div class="topbar-actions">
                    <div id="host-terminal-slot" class="host-terminal-slot">
                        <terminal::HostTerminal enabled=initial.terminal_enabled />
                        <terminal::HostTerminalTemplate />
                    </div>
                    <div class="topbar-theme">
                        <board::ThemeToggle />
                    </div>
                </div>
            </header>
            <board::BoardIsland initial=initial />
        </div>
    }
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    fn rendered_shell() -> String {
        let options = LeptosOptions::builder()
            .output_name("board_hydrate")
            .site_root("/tmp/unicron-test-site")
            .site_pkg_dir("pkg")
            .build();
        Owner::new().with(|| shell(options).to_html())
    }

    #[test]
    fn shell_bootstraps_theme_before_styles_and_hydration() {
        let html = rendered_shell();
        let bootstrap = html
            .find(THEME_BOOTSTRAP_JS)
            .expect("shell must render the raw theme bootstrap script");
        let style = html.find("<style>").expect("shell must inline the CSS");
        let hydration = html
            .find("rel=\"modulepreload\"")
            .expect("shell must load the islands module");
        let module_script = html
            .find("type=\"module\"")
            .expect("shell must include the hydration module script");

        assert!(bootstrap < style, "bootstrap must precede the stylesheet");
        assert!(
            bootstrap < hydration,
            "bootstrap must precede hydration assets"
        );
        assert!(
            bootstrap < module_script,
            "bootstrap must precede the hydration script"
        );
        // The script is rendered as raw JavaScript, not HTML-escaped text.
        assert!(html[bootstrap..style].contains("localStorage.getItem"));
        assert!(html[bootstrap..style].contains("\"unicron-board-theme\""));
        assert!(!html[bootstrap..style].contains("&quot;unicron-board-theme&quot;"));
        assert!(html[..style].contains("try{"));
        assert!(html[..style].contains("catch"));
        // The root is not pre-marked: no stored choice follows the system
        // preference through CSS until the bootstrap runs.
        assert!(html.contains("<html lang=\"en\">"));
    }

    #[test]
    fn shell_loads_terminal_glue_deferred_and_terminal_styles() {
        let html = rendered_shell();
        assert!(
            html.contains("<link rel=\"stylesheet\" href=\"/assets/terminal/terminal.css\""),
            "shell must link the local terminal stylesheet"
        );
        assert!(
            html.contains("<script defer src=\"/assets/terminal/terminal.js\"></script>"),
            "shell must load the terminal glue script with defer"
        );
    }

    #[test]
    fn stylesheet_defines_both_appearances_and_semantic_tokens() {
        let css = include_str!("../../assets/board.css");
        assert!(css.contains("color-scheme: light"));
        assert!(css.contains("color-scheme: dark"));
        assert!(css.contains("@media (prefers-color-scheme: dark)"));
        assert!(css.contains(":root:not([data-theme=\"light\"])"));
        assert!(css.contains(":root[data-theme=\"dark\"]"));
        assert!(css.contains(":root[data-theme=\"light\"]"));

        let tokens = [
            "--bg:",
            "--surface:",
            "--surface-muted:",
            "--border:",
            "--text:",
            "--muted:",
            "--accent:",
            "--accent-text:",
            "--accent-soft:",
            "--blocked:",
            "--blocked-bg:",
            "--ok:",
            "--active-ring:",
            "--focus-ring:",
            "--shadow:",
        ];
        let light_end = css.find('}').expect("root block ends");
        let light = &css[..light_end];
        for token in tokens {
            assert!(light.contains(token), "light palette is missing {token}");
        }

        let dark_start = css
            .find(":root[data-theme=\"dark\"]")
            .expect("explicit dark selector");
        let dark = &css[dark_start..];
        let dark_end = dark.find('}').expect("dark block ends");
        let dark = &dark[..dark_end];
        for token in tokens {
            assert!(dark.contains(token), "dark palette is missing {token}");
        }

        // Components consume the semantic tokens rather than light-only
        // literals (user-message tint, shadows, active-dot ring).
        assert!(css.contains(".msg-user .msg-text {\n  background: var(--accent-soft);"));
        assert!(css.contains("box-shadow: -8px 0 24px var(--shadow);"));
        assert!(css.contains("box-shadow: 0 0 0 3px var(--active-ring);"));
        assert!(css.contains("outline: 2px solid var(--focus-ring);"));
        // The auto-approve toggle follows the same pressed/accent language and
        // wraps on narrow viewports.
        assert!(css.contains(".auto-approve-toggle[aria-pressed=\"true\"]"));
        assert!(css.contains(".auto-approve-setting"));
        assert!(css.contains("prefers-reduced-motion: reduce"));
    }
}
