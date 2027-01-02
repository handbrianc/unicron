//! Host shell terminal UI: the accessible topbar control and the panel markup.
//!
//! Server-rendered when the server reports `terminal_enabled`; the actual
//! session is driven by `/assets/terminal/terminal.js`, which lazy-loads the
//! vendored xterm.js assets only when the operator opens the panel. When the
//! capability is disabled this component renders nothing at all.

use leptos::prelude::*;

fn host_terminal_markup() -> impl IntoView {
    view! {
        <div
            class="host-terminal"
            data-testid="host-terminal"
            data-terminal-enabled="true"
        >
            <button
                type="button"
                class="button terminal-toggle"
                data-testid="terminal-toggle"
                aria-haspopup="dialog"
                aria-expanded="false"
                aria-controls="host-terminal-panel"
                title="Open the host shell (bash in the Unicron server environment)"
            >
                <span class="terminal-toggle-icon" aria-hidden="true">">_"</span>
                <span>"Host shell"</span>
            </button>

            <div
                id="host-terminal-panel"
                class="terminal-panel"
                data-testid="terminal-panel"
                data-state="closed"
                role="dialog"
                aria-modal="false"
                aria-labelledby="host-terminal-title"
                hidden=true
            >
                <div class="terminal-head">
                    <div class="terminal-heading">
                        <h2 id="host-terminal-title" class="terminal-title">"Host shell"</h2>
                        <span class="terminal-subtitle muted">
                            "bash · Unicron server environment"
                        </span>
                    </div>
                    <span
                        class="terminal-status"
                        data-testid="terminal-status"
                        data-state="closed"
                        role="status"
                        aria-live="polite"
                        aria-atomic="true"
                    >"Closed"</span>
                    <button
                        type="button"
                        class="button close terminal-close"
                        data-testid="terminal-close"
                        aria-label="Close host shell"
                        title="Close host shell"
                    >"×"</button>
                </div>

                <div class="terminal-body">
                    <div
                        class="terminal-mount"
                        data-testid="terminal-mount"
                        role="region"
                        aria-label="Host shell terminal"
                        aria-describedby="host-terminal-hint"
                        tabindex="-1"
                    ></div>
                    <p id="host-terminal-hint" class="terminal-hint muted">
                        "bash runs as the Unicron server user in its working environment. \
                         Closing this panel terminates the shell."
                    </p>
                </div>
            </div>
        </div>
    }
}

/// The host terminal toggle and panel, rendered only when the capability is
/// enabled on the server. Both nodes are inert until `terminal.js` wires the
/// toggle, dialog, status live region, and terminal mount.
#[component]
pub fn HostTerminal(enabled: bool) -> impl IntoView {
    if !enabled {
        return None;
    }

    Some(host_terminal_markup().into_any())
}

/// Inert template of the host terminal markup used by the hydrated board to
/// insert the launcher when a persisted opt-out is reverted without a reload.
/// Browsers keep `<template>` content outside the live DOM until cloned, so
/// the disabled dashboard still renders no terminal control.
#[component]
pub fn HostTerminalTemplate() -> impl IntoView {
    view! {
        <template id="host-terminal-template">
            {host_terminal_markup()}
        </template>
    }
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    fn render(enabled: bool) -> String {
        Owner::new().with(|| view! { <HostTerminal enabled=enabled /> }.to_html())
    }

    #[test]
    fn enabled_markup_renders_toggle_and_panel_with_accessibility_wiring() {
        let html = render(true);

        assert!(html.contains("data-testid=\"host-terminal\""));
        assert!(html.contains("data-testid=\"terminal-toggle\""));
        assert!(html.contains("class=\"button terminal-toggle\""));
        assert!(html.contains("aria-expanded=\"false\""));
        assert!(html.contains("aria-controls=\"host-terminal-panel\""));
        assert!(html.contains("aria-haspopup=\"dialog\""));
        assert!(html.contains("Host shell"));

        assert!(html.contains("data-testid=\"terminal-panel\""));
        assert!(html.contains("id=\"host-terminal-panel\""));
        assert!(html.contains("role=\"dialog\""));
        assert!(html.contains("aria-modal=\"false\""));
        assert!(html.contains("aria-labelledby=\"host-terminal-title\""));
        assert!(html.contains("id=\"host-terminal-title\""));
        // The panel starts hidden and closed until terminal.js opens it.
        assert!(html.contains("hidden"));
        assert!(html.contains("data-state=\"closed\""));

        // Status/error live region and close button are labeled.
        assert!(html.contains("data-testid=\"terminal-status\""));
        assert!(html.contains("role=\"status\""));
        assert!(html.contains("aria-live=\"polite\""));
        assert!(html.contains("data-testid=\"terminal-close\""));
        assert!(html.contains("aria-label=\"Close host shell\""));

        // Terminal mount is present and accessible.
        assert!(html.contains("data-testid=\"terminal-mount\""));
        assert!(html.contains("aria-label=\"Host shell terminal\""));
        assert!(html.contains("aria-describedby=\"host-terminal-hint\""));
    }

    #[test]
    fn disabled_renders_no_terminal_control_or_panel() {
        let html = render(false);

        for forbidden in [
            "terminal",
            "host-terminal",
            "Host shell",
            "terminal-toggle",
            "terminal-panel",
            "terminal-status",
            "terminal-mount",
        ] {
            assert!(
                !html.contains(forbidden),
                "disabled terminal markup must not contain {forbidden:?}: {html}"
            );
        }
    }

    #[test]
    fn template_holds_the_launcher_markup_for_immediate_re_enable() {
        let html = Owner::new().with(|| view! { <HostTerminalTemplate /> }.to_html());

        assert!(html.contains("id=\"host-terminal-template\""), "{html}");
        assert!(html.contains("<template"), "{html}");
        assert!(html.contains("data-testid=\"host-terminal\""), "{html}");
        assert!(html.contains("data-testid=\"terminal-toggle\""), "{html}");
        assert!(html.contains("data-testid=\"terminal-panel\""), "{html}");
        assert!(html.contains("hidden"), "{html}");
    }
}
