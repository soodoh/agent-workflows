use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use aw_core::config::{AppPaths, DaemonConfig};
use aw_daemon::api::StatusResponse;
use aw_daemon::{Daemon, DaemonClient, DaemonLaunchOptions};
use clap::{Args, Subcommand};

#[derive(Debug, Args)]
pub struct DaemonArgs {
    #[command(subcommand)]
    pub command: DaemonCommand,
}

#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    /// Run the headless Daemon in the foreground on a `0600` local UDS.
    Run(DaemonRunArgs),
    /// Query status from a running Daemon.
    Status(DaemonStatusArgs),
}

#[derive(Debug, Args)]
pub struct DaemonRunArgs {
    /// Path to daemon.toml.
    #[arg(long)]
    pub config: Option<PathBuf>,
    /// Path to local Unix Domain Socket (`0600`).
    #[arg(long)]
    pub socket: Option<PathBuf>,
    /// Data directory for SQLite WAL database and `0600` fallback secrets file.
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
    /// Optional TCP listen address for remote API access behind external TLS.
    #[arg(long)]
    pub listen_tcp: Option<SocketAddr>,
    /// Disable filesystem watcher (reload still works via SIGHUP and POST /api/v1/config/reload).
    #[arg(long)]
    pub no_file_watch: bool,
    /// Use only the `0600` headless secrets file instead of the OS keychain.
    #[arg(long)]
    pub headless_secrets: bool,
}

#[derive(Debug, Args)]
pub struct DaemonStatusArgs {
    /// Local Unix Domain Socket path.
    #[arg(long)]
    pub socket: Option<PathBuf>,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

pub async fn run(args: DaemonArgs) -> Result<()> {
    match args.command {
        DaemonCommand::Run(run_args) => run_daemon(run_args).await,
        DaemonCommand::Status(status_args) => run_status(status_args).await,
    }
}

async fn run_daemon(args: DaemonRunArgs) -> Result<()> {
    let paths = AppPaths::discover();
    let config_path = args.config.unwrap_or_else(|| paths.daemon_config_path());

    // Pre-read config to honor daemon.socket_path / daemon.data_dir / daemon.listen_tcp when flags omitted
    let initial_cfg = DaemonConfig::from_file(&config_path)
        .with_context(|| format!("failed loading {}", config_path.display()))?;

    let socket_path = args
        .socket
        .or(initial_cfg.daemon.socket_path)
        .unwrap_or_else(|| paths.default_socket_path());
    let data_dir = args
        .data_dir
        .or(initial_cfg.daemon.data_dir)
        .unwrap_or_else(|| paths.data_dir.clone());
    let listen_tcp = match args.listen_tcp {
        Some(addr) => Some(addr),
        None => match initial_cfg.daemon.listen_tcp {
            Some(ref s) => Some(
                s.parse::<SocketAddr>()
                    .with_context(|| format!("invalid daemon.listen_tcp '{s}'"))?,
            ),
            None => None,
        },
    };

    let mut opts = DaemonLaunchOptions::new(config_path.clone(), socket_path.clone(), data_dir);
    opts.listen_tcp = listen_tcp;
    opts.enable_file_watch = !args.no_file_watch;
    opts.headless_secrets_only =
        args.headless_secrets || initial_cfg.secrets.disable_os_keychain.unwrap_or(false);

    let running = Daemon::start(opts)
        .await
        .context("failed starting Daemon")?;

    tracing::info!(
        socket = %running.socket_path().display(),
        config = %config_path.display(),
        tcp = ?running.tcp_addr(),
        "agent-workflows Daemon listening"
    );

    running.wait_for_shutdown().await;
    Ok(())
}

async fn run_status(args: DaemonStatusArgs) -> Result<()> {
    let paths = AppPaths::discover();
    let socket = args.socket.unwrap_or_else(|| paths.default_socket_path());
    let client = DaemonClient::unix(&socket);
    let resp = client
        .get("/api/v1/status")
        .await
        .with_context(|| format!("failed connecting to Daemon at {}", socket.display()))?;
    if !resp.status.is_success() {
        bail!(
            "Daemon GET /api/v1/status returned {}: {}",
            resp.status,
            resp.body_text()
        );
    }
    let status: StatusResponse = resp.json()?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&status)?);
    } else {
        println!(
            "agent-workflows daemon v{} (API {})",
            status.version, status.api_version
        );
        println!("  socket:   {}", status.socket_path);
        println!(
            "  config:   {} (etag {})",
            status.config_status, status.config_etag
        );
        println!("  uptime:   {}s", status.uptime_seconds);
        println!("  projects: {}", status.project_count);
    }
    Ok(())
}
