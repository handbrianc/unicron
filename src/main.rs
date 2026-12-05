use clap::{Parser, Subcommand};

/// Dark Factory AI harness: agent-driven software factory control plane.
#[derive(Parser)]
#[command(name = "unicron", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Initialize unicron configuration for the factory project
    Init,
    /// Run the unicron server (dashboard + API + orchestrator)
    Serve,
    /// Manage tickets
    Ticket {
        #[command(subcommand)]
        command: TicketCommand,
    },
    /// Print a factory status summary
    Status,
    /// Validate configuration
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
}

#[derive(Subcommand)]
enum TicketCommand {
    /// Create a ticket from an OpenSpec change or a raw idea
    Create,
    /// List tickets
    List,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Validate the current configuration
    Check,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Command::Init => {
            anyhow::bail!("unicron init: not yet implemented (task 2.2 of establish-factory-baseline)")
        }
        Command::Serve => serve().await,
        Command::Ticket { command } => match command {
            TicketCommand::Create => {
                anyhow::bail!("unicron ticket create: not yet implemented (task 7.1)")
            }
            TicketCommand::List => {
                anyhow::bail!("unicron ticket list: not yet implemented (task 7.1)")
            }
        },
        Command::Status => anyhow::bail!("unicron status: not yet implemented (task 7.2)"),
        Command::Config { command } => match command {
            ConfigCommand::Check => {
                anyhow::bail!("unicron config check: not yet implemented (task 2.3)")
            }
        },
    }
}

/// Placeholder server loop; replaced by the Axum + Leptos server in task 7.1.
async fn serve() -> anyhow::Result<()> {
    let bind = std::env::var("UNICRON_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_string());
    if !(bind.starts_with("127.0.0.1")
        || bind.starts_with("[::1]")
        || bind.starts_with("localhost"))
    {
        tracing::warn!(
            "binding to non-loopback address {bind}: the dashboard has no authentication in v0"
        );
    }
    let _listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!("unicron server (baseline stub) listening on http://{bind}");
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
}
