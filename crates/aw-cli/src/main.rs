mod commands;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "agent-workflows",
    version,
    about = "Standalone, runtime- and tracker-agnostic automated coding workflow Daemon & CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Detect installed Harnesses and scaffold initial daemon.toml + client.toml.
    Init(commands::init::InitArgs),
    /// Manage registered Projects.
    Project(commands::project::ProjectArgs),
    /// Validate, inspect schema, or explain layered TOML configuration.
    Config(commands::config::ConfigArgs),
    /// Run or inspect the local headless Daemon.
    Daemon(commands::daemon::DaemonArgs),
    /// Author, triage, search, and manage issues via the Daemon API.
    Issues(commands::issues::IssuesArgs),
    /// Export or import Local Tracker issues via the Daemon API.
    Tracker(commands::tracker::TrackerArgs),
    /// Verify SecretRefs, ai-usage freshness/caps, and Gateway reachability for Routes.
    Smoke(commands::smoke::SmokeArgs),
}

#[tokio::main]
async fn main() -> Result<()> {
    aw_core::init_tls_provider();
    let _ = aw_tui::tui_crate_version();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    match cli.command {
        TopCommand::Init(args) => commands::init::run(args),
        TopCommand::Project(args) => commands::project::run(args).await,
        TopCommand::Config(args) => commands::config::run(args).await,
        TopCommand::Daemon(args) => commands::daemon::run(args).await,
        TopCommand::Issues(args) => commands::issues::run(args).await,
        TopCommand::Tracker(args) => commands::tracker::run(args).await,
        TopCommand::Smoke(args) => commands::smoke::run(args).await,
    }
}
