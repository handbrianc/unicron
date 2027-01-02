//! Router construction, bind resolution, and the serve loop.
//!
//! The server binds loopback by default (spec: the dashboard is reachable
//! only from the local machine) and warns loudly — with the fact that it is
//! unauthenticated — for any explicitly configured non-loopback bind.

use std::net::{IpAddr, SocketAddr};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{delete, get, post};
use leptos_axum::{LeptosRoutes, generate_route_list};
use tower::Layer;
use unicron_config::{Config, OpenCodeProvisioned};

use crate::app::shell;
use crate::state::AppServices;

/// Router-level state: the Leptos options (served static files) plus the
/// application services (also provided to server functions via context).
#[derive(Clone)]
pub struct AppState {
    pub leptos_options: leptos::config::LeptosOptions,
    pub services: AppServices,
}

impl axum::extract::FromRef<AppState> for leptos::config::LeptosOptions {
    fn from_ref(state: &AppState) -> Self {
        state.leptos_options.clone()
    }
}

impl axum::extract::FromRef<AppState> for AppServices {
    fn from_ref(state: &AppState) -> Self {
        state.services.clone()
    }
}

/// The Leptos static-file layout, matching trunk's build output
/// (`dist/pkg/board_hydrate.js` + `board_hydrate_bg.wasm`). The trunk output
/// lives in the workspace root while the server may be started from any
/// directory (e.g. the factory project), so the root is resolved by walking
/// up from the current directory.
pub fn leptos_options() -> leptos::config::LeptosOptions {
    let site_root = dist_root().unwrap_or_else(|| std::path::PathBuf::from("dist"));
    leptos::config::LeptosOptions::builder()
        .output_name("board_hydrate")
        .site_root(site_root.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build()
}

/// The trunk output directory (`dist/`), found by walking up from the current
/// directory until one contains `dist/pkg`; `None` falls back to the plain
/// relative `dist` (the deployment layout, with the binary run from the
/// directory that contains the built assets).
fn dist_root() -> Option<std::path::PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        if dir.join("dist/pkg").is_dir() {
            return Some(dir.join("dist"));
        }
        dir = dir.parent()?.to_owned();
    }
}

fn is_loopback(addr: &SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

/// The startup warning for a non-loopback bind, if the bind needs one. The
/// dashboard has no authentication in v0, so this says so.
pub fn non_loopback_warning(addr: &SocketAddr) -> Option<String> {
    (!is_loopback(addr)).then(|| {
        format!(
            "binding to non-loopback address {addr}: the dashboard is unauthenticated \
             (no authentication in v0); do not expose it to untrusted networks"
        )
    })
}

/// The startup warning when the host terminal can be enabled alongside a
/// non-loopback bind: anyone who can reach the address can execute arbitrary
/// commands as the Unicron process user. The terminal is enabled by default,
/// so an unset/blank environment override still warns; only an explicit
/// disabling `UNICRON_TERMINAL` value suppresses the warning. A persisted UI
/// opt-out does not suppress it because the dashboard can re-enable the
/// terminal at runtime. Loopback binds need no extra warning.
pub fn terminal_exposure_warning(
    addr: &SocketAddr,
    terminal_env_override: Option<bool>,
) -> Option<String> {
    let exposure_enabled = terminal_env_override.unwrap_or(true);
    (exposure_enabled && !is_loopback(addr)).then(|| {
        format!(
            "host terminal is enabled (UNICRON_TERMINAL, enabled by default) while binding to \
             non-loopback address {addr}: anyone who can reach {addr} can run arbitrary commands \
             as the Unicron process user; set UNICRON_TERMINAL=0 or opt out in persisted settings"
        )
    })
}

/// Build a static terminal asset response with an explicit Content-Type.
fn asset_response(body: &'static str, content_type: &'static str) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .expect("static terminal asset response builds")
}

fn javascript_asset(body: &'static str) -> Response {
    asset_response(body, "application/javascript; charset=utf-8")
}

fn css_asset(body: &'static str) -> Response {
    asset_response(body, "text/css; charset=utf-8")
}

async fn terminal_xterm_js() -> Response {
    javascript_asset(include_str!("../assets/terminal/xterm.js"))
}

async fn terminal_addon_fit_js() -> Response {
    javascript_asset(include_str!("../assets/terminal/addon-fit.js"))
}

async fn terminal_xterm_css() -> Response {
    css_asset(include_str!("../assets/terminal/xterm.css"))
}

async fn terminal_js() -> Response {
    javascript_asset(include_str!("../assets/terminal/terminal.js"))
}

async fn terminal_css() -> Response {
    css_asset(include_str!("../assets/terminal/terminal.css"))
}

/// Build the full application router, state applied (exported for
/// integration tests).
pub fn build_router(services: AppServices) -> Router {
    let state = AppState {
        leptos_options: leptos_options(),
        services: services.clone(),
    };
    let app: Router<AppState> = Router::new()
        .route("/api/health", get(crate::api::health))
        .route("/api/board", get(crate::api::board))
        .route("/api/metrics", get(crate::api::metrics))
        .route(
            "/api/settings",
            get(crate::api::get_settings).post(crate::api::set_settings),
        )
        .route("/api/tickets", post(crate::api::create_ticket))
        .route(
            "/api/projects",
            get(crate::api::list_projects).post(crate::api::create_project),
        )
        .route(
            "/api/projects/{name}/activate",
            post(crate::api::activate_project),
        )
        .route(
            "/api/prd/discovery",
            post(crate::api::prd_discovery)
                // Bounds are enforced while streaming the multipart fields so
                // an oversized upload refuses with the named bounded-input
                // reason instead of axum's generic body-limit response.
                .layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/api/prd/discovery/{id}",
            get(crate::api::prd_discovery_detail),
        )
        .route(
            "/api/prd/discovery/{id}/promote",
            post(crate::api::prd_discovery_promote),
        )
        .route(
            "/api/prd/discovery/{id}/ideas/{idea_id}",
            delete(crate::api::prd_discovery_delete_idea),
        )
        .route("/api/tickets/{id}", get(crate::api::ticket_detail))
        .route("/api/tickets/{id}/changes", get(crate::api::ticket_changes))
        .route(
            "/api/tickets/{id}/changes/{*path}",
            get(crate::api::ticket_file_diff),
        )
        .route("/api/tickets/{id}/advance", post(crate::api::advance))
        .route("/api/tickets/{id}/approve", post(crate::api::approve))
        .route(
            "/api/tickets/{id}/browser-verification",
            post(crate::api::record_browser_verification),
        )
        .route(
            "/api/tickets/{id}/host-tool/approve",
            post(crate::api::approve_host_tool),
        )
        .route("/api/tickets/{id}/escalate", post(crate::api::escalate))
        .route("/api/tickets/{id}/resume", post(crate::api::resume))
        .route("/api/tickets/{id}/stop", post(crate::api::stop_sessions))
        .route("/api/tickets/{id}/sessions", post(crate::api::open_session))
        .route(
            "/api/tickets/{id}/sessions/{session_id}/transcript",
            get(crate::api::transcript),
        )
        .route(
            "/api/files/openspec/{*path}",
            get(crate::files::openspec_file),
        )
        .route("/api/terminal", get(crate::terminal::terminal_socket))
        // Vendored terminal assets: explicit allowlisted routes compiled into
        // the binary, claimed before the proxy fallback (no traversal/arbitrary
        // path surface).
        .route("/assets/terminal/xterm.js", get(terminal_xterm_js))
        .route("/assets/terminal/addon-fit.js", get(terminal_addon_fit_js))
        .route("/assets/terminal/xterm.css", get(terminal_xterm_css))
        .route("/assets/terminal/terminal.js", get(terminal_js))
        .route("/assets/terminal/terminal.css", get(terminal_css))
        .route(crate::EVENTS_PATH, get(crate::sse::events))
        // The WASM islands bundle: stable filenames (trunk `filehash = false`,
        // required by Leptos's server-side script injection), so every use
        // must revalidate — a bundle cached from an older build exports island
        // hashes the current SSR HTML no longer names ("could not find WASM
        // function for the island …"). `no-cache` revalidates through the
        // ETag/Last-Modified ServeDir already sends (cheap 304s). Claiming the
        // route (instead of header-wrapping the fallback chain) keeps proxied
        // OpenCode responses' own caching headers untouched.
        .route_service(
            "/pkg/{*path}",
            tower_http::set_header::SetResponseHeaderLayer::overriding(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-cache"),
            )
            .layer(leptos_axum::site_pkg_dir_service(&state.leptos_options)),
        )
        .leptos_routes_with_context(
            &state,
            generate_route_list(crate::app::App),
            {
                let services = services.clone();
                move || {
                    leptos::prelude::provide_context(services.clone());
                    // Resolve the initial board data before the shell renders so
                    // the island is server-rendered inline (the page stays
                    // readable without JavaScript). `block_in_place` is legal
                    // here: `serve` runs on tokio's multi-thread runtime.
                    let initial = tokio::task::block_in_place(|| {
                        tokio::runtime::Handle::current().block_on(services.board())
                    })
                    .unwrap_or_default();
                    leptos::prelude::provide_context(initial);
                }
            },
            {
                let options = state.leptos_options.clone();
                move || shell(options.clone())
            },
        )
        // The fallback chain: static files first (the trunk bundle under
        // `dist/`, the same site-root serving the leptos file handler did),
        // then the OpenCode reverse proxy — every path the dashboard does
        // not claim reaches OpenCode with its path preserved, so the board's
        // deep links are same-origin URLs on this server (spec:
        // service-proxy).
        .fallback_service(
            leptos_axum::site_pkg_dir_service(&state.leptos_options)
                // POSTs and other non-GET requests must reach the proxy too
                // (the OpenCode UI posts prompts); without this ServeDir
                // answers 405 before the fallback runs.
                .call_fallback_on_method_not_allowed(true)
                .fallback(crate::proxy::OpenCodeProxy::new(services.clone())),
        );
    app.with_state(state)
}

/// Run the dashboard until the process is stopped.
pub async fn serve(config: Config) -> anyhow::Result<()> {
    // Establish the OS-enforced credential boundary before any OpenCode child,
    // agent process, or host command can be spawned: on Linux this denies
    // same-UID reads of the server's `/proc/<pid>/environ` for the human-only
    // credentials loaded below by `real::start`. Environment reads from the
    // process's own memory keep working after hardening.
    crate::credential_boundary::harden_process_dumpability()
        .map_err(|error| anyhow::anyhow!(error))?;
    let bind: SocketAddr = config
        .bind_addr()
        .parse()
        .map_err(|e| anyhow::anyhow!("invalid bind address `{}`: {e}", config.bind_addr()))?;

    if let Some(warning) = non_loopback_warning(&bind) {
        tracing::warn!("{warning}");
        println!("{warning}");
    }

    // Resolve the explicit terminal environment override early (the config
    // load already validated malformed values before startup) and warn loudly
    // when the terminal can be enabled on a reachable non-loopback address:
    // it is enabled by default, so only an explicit disabling override avoids
    // the warning (a persisted UI opt-out can be reversed from the dashboard).
    let terminal_env_override = config.terminal_env_override()?;
    if let Some(warning) = terminal_exposure_warning(&bind, terminal_env_override) {
        tracing::warn!("{warning}");
        println!("{warning}");
    }

    // The persisted stack cannot run without its backing services, so the
    // endpoints are validated before anything is started — most importantly
    // before OpenCode provisioning: a start that is about to fail on
    // configuration must not spawn a server. Missing endpoints fail here;
    // unreachable ones fail in `real::start`, whose error handling below
    // still stops the spawned child.
    crate::real::require_endpoints(&config)?;

    // OpenCode must be up before the stack starts: the real runners
    // subscribe to it immediately, and agent sessions need it. Provisioning
    // is blocking by design (std Command + ureq), so it runs off the async
    // runtime. A server that cannot be brought up never refuses startup —
    // the factory degrades gracefully without OpenCode.
    let base_url = config.opencode_base_url().to_string();
    let probe_url = base_url.clone();
    let provisioned =
        tokio::task::spawn_blocking(move || unicron_config::ensure_opencode(&probe_url))
            .await
            .map_err(|error| {
                // A panicked probe task is a startup failure, not a process abort
                // (design D2): report it through the normal error path so the
                // spawned child (if any) is still cleaned up below.
                anyhow::anyhow!("the OpenCode provisioning probe panicked: {error}")
            })?;
    match &provisioned.outcome {
        OpenCodeProvisioned::AlreadyRunning => {
            println!("opencode: {base_url} — already running");
        }
        OpenCodeProvisioned::Spawned {
            pid,
            base_url,
            password,
            generated,
        } => {
            println!("opencode: {base_url} — started (pid {pid})");
            // A generated password exists only so unicron can reach the
            // server it started; the operator needs it to authenticate a
            // browser to the web UI (the board's deep links). Printed once,
            // here — never logged. A password the environment chose belongs
            // to the operator already and is not echoed.
            if *generated {
                println!(
                    "opencode web UI password: {password} (shown once — set OPENCODE_PASSWORD to choose your own)"
                );
            }
        }
        OpenCodeProvisioned::Disabled => {}
        OpenCodeProvisioned::Unavailable { reason } => {
            tracing::warn!("opencode autostart unavailable: {reason}");
            println!(
                "opencode: NOT available ({reason}); agent sessions will fail until an OpenCode server is reachable"
            );
        }
    }

    // Both stacks talk to the same OpenCode server, so both get the same
    // credentials: the spawned instance's password when unicron started it,
    // the environment's when an already-running server is reused. A
    // generated password is echoed once (above), never logged.
    let opencode_password: Option<String> = match &provisioned.outcome {
        OpenCodeProvisioned::Spawned { password, .. } => Some(password.clone()),
        OpenCodeProvisioned::AlreadyRunning => std::env::var(unicron_config::ENV_OPENCODE_PASSWORD)
            .or_else(|_| std::env::var(unicron_config::ENV_OPENCODE_SERVER_PASSWORD))
            .ok()
            .filter(|value| !value.is_empty()),
        _ => None,
    };
    let started = crate::real::start(&config, opencode_password.as_deref()).await;

    // The spawned OpenCode child is unicron's to clean up: when the stack
    // never comes up (Postgres or NATS down, a bad endpoint), stop it — an
    // orphan would keep the port bound with a generated password nobody can
    // retrieve, and the next `serve` would find it "already running" but
    // impossible to authenticate to.
    let services = match started {
        Ok(services) => services,
        Err(error) => {
            if let Some(mut child) = provisioned.child {
                let _ = child.kill();
                let _ = child.wait();
            }
            return Err(error);
        }
    };

    let listener = tokio::net::TcpListener::bind(bind).await?;
    let local = listener.local_addr()?;
    println!("unicron dashboard listening on http://{local}");

    axum::serve(listener, build_router(services).into_make_service()).await?;
    Ok(())
}
