use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use aw_core::config::{AppPaths, DaemonConfig, REPO_CONFIG_REL_PATH, RepoConfig};
use aw_core::routing::{CheckStatus, ModelTier, SmokeReport};
use aw_core::secrets::{
    FileSecretStore, KeychainWithFallbackStore, SecretResolver, SecretStore,
};
use aw_core::SystemClock;
use aw_daemon::api::SmokeRequest;
use aw_daemon::{DaemonClient, run_standalone_smoke};
use clap::Args;

#[derive(Debug, Args)]
pub struct SmokeArgs {
    /// Filter diagnostics to a specific Route ID (e.g. `claude:anthropic`).
    #[arg(long)]
    pub route: Option<String>,
    /// Filter diagnostics to a specific Model Tier (`standard` or `strong`).
    #[arg(long)]
    pub tier: Option<ModelTier>,
    /// Apply narrowing-only Project `routes.enabled` allowlist.
    #[arg(long)]
    pub project: Option<String>,
    /// Path to `daemon.toml` (used when not querying a live Daemon socket).
    #[arg(long)]
    pub daemon_config: Option<PathBuf>,
    /// Optional repo policy TOML path (`.agent-workflows/config.toml`).
    #[arg(long)]
    pub repo_config: Option<PathBuf>,
    /// Optional headless `0600` secrets file path (for `keychain:` resolution in standalone mode).
    #[arg(long)]
    pub secrets_file: Option<PathBuf>,
    /// Query a running Daemon over its local UDS socket.
    #[arg(long)]
    pub socket: Option<PathBuf>,
    /// Emit machine-readable JSON `SmokeReport`.
    #[arg(long)]
    pub json: bool,
}

pub async fn run(args: SmokeArgs) -> Result<()> {
    let req = SmokeRequest {
        route: args.route.clone(),
        tier: args.tier,
        project_id: args.project.clone(),
    };

    let report: SmokeReport = if let Some(socket) = &args.socket {
        let client = DaemonClient::unix(socket);
        let resp = client
            .post_json("/api/v1/smoke", &req)
            .await
            .context("failed calling Daemon POST /api/v1/smoke")?;
        if !resp.status.is_success() {
            bail!(
                "Daemon POST /api/v1/smoke returned {}: {}",
                resp.status,
                resp.body_text()
            );
        }
        resp.json().context("invalid JSON response from /api/v1/smoke")?
    } else {
        let paths = AppPaths::discover();
        let daemon_path = args
            .daemon_config
            .clone()
            .unwrap_or_else(|| paths.daemon_config_path());
        let daemon_cfg = DaemonConfig::from_file(&daemon_path)
            .with_context(|| format!("failed reading {}", daemon_path.display()))?;

        let repo_cfg = load_repo_config(
            &daemon_cfg,
            args.project.as_deref(),
            args.repo_config.as_deref(),
        )?;

        let store: Arc<dyn SecretStore> = if let Some(sf) = &args.secrets_file {
            Arc::new(KeychainWithFallbackStore::headless_only(
                FileSecretStore::new(sf.clone()),
            ))
        } else {
            let fallback = daemon_cfg
                .secrets
                .fallback_file
                .clone()
                .unwrap_or_else(|| paths.data_dir.join("secrets.toml"));
            let file_store = FileSecretStore::new(fallback);
            if daemon_cfg.secrets.disable_os_keychain.unwrap_or(false) {
                Arc::new(KeychainWithFallbackStore::headless_only(file_store))
            } else {
                Arc::new(KeychainWithFallbackStore::new(file_store))
            }
        };

        let secret_resolver = Arc::new(SecretResolver::new(store));
        run_standalone_smoke(
            &daemon_cfg,
            &req,
            repo_cfg.as_ref(),
            Arc::new(SystemClock),
            secret_resolver,
        )
        .await
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_human_report(&report);
    }

    if !report.ok {
        bail!("smoke diagnostics failed");
    }

    Ok(())
}

fn load_repo_config(
    daemon: &DaemonConfig,
    project_id: Option<&str>,
    explicit_repo: Option<&std::path::Path>,
) -> Result<Option<RepoConfig>> {
    if let Some(p) = explicit_repo {
        return Ok(Some(RepoConfig::from_file(p).with_context(|| {
            format!("invalid repo config {}", p.display())
        })?));
    }
    if let Some(id) = project_id
        && let Some(proj) = daemon.projects.get(id)
    {
        let candidate = proj.path.join(REPO_CONFIG_REL_PATH);
        if candidate.exists() {
            return Ok(Some(RepoConfig::from_file(&candidate).with_context(
                || format!("invalid repo config {}", candidate.display()),
            )?));
        }
    }
    Ok(None)
}

fn format_status(status: &CheckStatus) -> String {
    match status {
        CheckStatus::Pass { detail } => format!("PASS ({detail})"),
        CheckStatus::Skipped { detail } => format!("SKIP ({detail})"),
        CheckStatus::Fail { reason } => format!("FAIL ({reason})"),
    }
}

fn print_human_report(report: &SmokeReport) {
    for err in &report.errors {
        println!("ERROR: {err}");
    }
    for r in &report.routes {
        let verdict = if r.eligible { "OK" } else { "FAIL" };
        println!(
            "[{verdict}] route={} harness={} provider={} gateway={} ({:?})",
            r.route_id, r.harness, r.provider, r.gateway, r.gateway_mode
        );
        println!("  secrets: {}", format_status(&r.secrets));
        println!("  usage:   {}", format_status(&r.usage));
        println!("  gateway: {}", format_status(&r.gateway_reachability));
    }
}
