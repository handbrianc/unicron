//! The board E2E's test-only dashboard: the in-memory services behind the
//! same router `unicron serve` uses.
//!
//! `serve` runs the persisted stack and requires Postgres + NATS; the board
//! suite (tasks 7.2–7.5) runs without infrastructure, so its harness starts
//! this instead — everything the board shows comes from
//! [`AppServices::in_memory`], the workspace's test harness. Not an operator
//! surface: nothing persists, nothing survives a restart.
//!
//! Run it the way the suite does (ephemeral port, project = cwd, OpenCode
//! endpoint from the environment):
//!
//! ```sh
//! UNICRON_BIND=127.0.0.1:0 cargo run -p unicron-server --example test_server
//! ```

use std::net::SocketAddr;
use std::path::PathBuf;

use unicron_config::Config;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The same config path as serve: the file when present, the
    // cwd-as-project fallback otherwise; the environment still wins.
    let config = match Config::load() {
        Ok(config) => config,
        Err(unicron_config::ConfigError::NotFound { path }) => {
            tracing::warn!(
                "`{}` not found — the current directory is the factory project",
                path.display()
            );
            Config::fallback(&std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))?
        }
        Err(error) => return Err(error.into()),
    };
    let bind: SocketAddr = config
        .bind_addr()
        .parse()
        .map_err(|e| anyhow::anyhow!("invalid bind address `{}`: {e}", config.bind_addr()))?;

    let services = unicron_server::state::AppServices::in_memory(&config, None)
        .map_err(|e| anyhow::anyhow!("invalid OpenCode endpoint: {e}"))?;
    unicron_server::relay::spawn(services.clone());

    let listener = tokio::net::TcpListener::bind(bind).await?;
    let local = listener.local_addr()?;
    println!("unicron dashboard listening on http://{local}");
    axum::serve(listener, unicron_server::serve::build_router(services)).await?;
    Ok(())
}
