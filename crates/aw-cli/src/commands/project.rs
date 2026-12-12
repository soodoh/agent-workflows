use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use aw_core::config::{
    AppPaths, ConfigMutationScope, ConfigPatch, apply_daemon_config_patch, write_atomic,
};
use aw_daemon::DaemonClient;
use clap::{Args, Subcommand};

#[derive(Debug, Args)]
pub struct ProjectArgs {
    #[command(subcommand)]
    pub command: ProjectCommand,
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Register a local repository as a Project managed by the Daemon.
    Add(ProjectAddArgs),
}

#[derive(Debug, Args)]
pub struct ProjectAddArgs {
    /// Path to the local project repository.
    pub path: PathBuf,
    /// Optional project identifier (defaults to sanitized directory name).
    #[arg(long)]
    pub id: Option<String>,
    /// Daemon TOML config path when updating offline.
    #[arg(long)]
    pub daemon_config: Option<PathBuf>,
    /// Running Daemon UDS socket path (routes update through ETag-guarded Daemon API).
    #[arg(long)]
    pub socket: Option<PathBuf>,
}

fn derive_project_id(path: &Path) -> Result<String> {
    let raw = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow::anyhow!("cannot derive project id from {}", path.display()))?;
    let slug: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        bail!("derived project id is empty; specify --id explicitly");
    }
    Ok(trimmed)
}

fn validate_project_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.contains('.')
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        bail!("invalid project id '{id}': use only ASCII letters, digits, '-' or '_'");
    }
    Ok(())
}

pub async fn run(args: ProjectArgs) -> Result<()> {
    match args.command {
        ProjectCommand::Add(add_args) => run_add(add_args).await,
    }
}

async fn run_add(args: ProjectAddArgs) -> Result<()> {
    if !args.path.exists() {
        bail!("project path does not exist: {}", args.path.display());
    }
    let canonical = fs::canonicalize(&args.path)
        .with_context(|| format!("failed canonicalizing {}", args.path.display()))?;

    let project_id = match args.id {
        Some(id) => id,
        None => derive_project_id(&canonical)?,
    };
    validate_project_id(&project_id)?;

    let mut set = BTreeMap::new();
    set.insert(
        format!("projects.{project_id}.path"),
        serde_json::Value::String(canonical.display().to_string()),
    );
    let patch = ConfigPatch { set, unset: vec![] };

    if let Some(socket) = args.socket {
        let client = DaemonClient::unix(&socket);
        let current = client
            .get("/api/v1/config")
            .await
            .context("failed fetching current config from Daemon")?;
        if !current.status.is_success() {
            bail!(
                "Daemon GET /api/v1/config returned {}: {}",
                current.status,
                current.body_text()
            );
        }
        let etag = current
            .etag()
            .ok_or_else(|| anyhow::anyhow!("Daemon response missing ETag header"))?
            .to_string();

        let resp = client
            .patch_json("/api/v1/config", &patch, Some(&etag))
            .await
            .context("failed patching Daemon config")?;
        if !resp.status.is_success() {
            bail!(
                "Daemon PATCH /api/v1/config returned {}: {}",
                resp.status,
                resp.body_text()
            );
        }
        println!(
            "Registered project '{}' -> {} via Daemon ({})",
            project_id,
            canonical.display(),
            socket.display()
        );
        return Ok(());
    }

    let paths = AppPaths::discover();
    let daemon_cfg_path = args
        .daemon_config
        .unwrap_or_else(|| paths.daemon_config_path());
    let raw = fs::read_to_string(&daemon_cfg_path)
        .with_context(|| format!("failed reading {}", daemon_cfg_path.display()))?;
    let applied = apply_daemon_config_patch(&raw, &patch, ConfigMutationScope::HostLocal)
        .context("failed applying project registration patch")?;
    write_atomic(&daemon_cfg_path, applied.rendered_toml.as_bytes())
        .with_context(|| format!("failed writing {}", daemon_cfg_path.display()))?;

    println!(
        "Registered project '{}' -> {} in {}",
        project_id,
        canonical.display(),
        daemon_cfg_path.display()
    );
    Ok(())
}
