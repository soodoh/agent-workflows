use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use aw_core::config::{
    AppPaths, ClientConfig, ConfigExplainEntry, ConfigLayerKind, DaemonConfig, MergePolicy,
    PolicyLayer, REPO_CONFIG_REL_PATH, RepoConfig, config_schema_json, explain_config,
};
use aw_daemon::DaemonClient;
use aw_daemon::api::{ConfigGetResponse, ProjectConfigGetResponse};
use clap::{Args, Subcommand, ValueEnum};

#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigCommand,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Strictly validate TOML configuration layers (`schema = 1`, `deny_unknown_fields`, zero plaintext secrets).
    Validate(ConfigValidateArgs),
    /// Emit JSON Schema for a TOML configuration layer.
    Schema(ConfigSchemaArgs),
    /// Show effective merged configuration with per-key provenance and redacted secrets.
    Explain(ConfigExplainArgs),
}

#[derive(Debug, Args)]
pub struct ConfigValidateArgs {
    #[arg(long)]
    pub daemon_config: Option<PathBuf>,
    #[arg(long)]
    pub client_config: Option<PathBuf>,
    #[arg(long)]
    pub repo_config: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SchemaLayerArg {
    Daemon,
    Client,
    Repo,
}

#[derive(Debug, Args)]
pub struct ConfigSchemaArgs {
    #[arg(long, value_enum, default_value_t = SchemaLayerArg::Daemon)]
    pub layer: SchemaLayerArg,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum MergePolicyArg {
    Auto,
    Manual,
}

#[derive(Debug, Args)]
pub struct ConfigExplainArgs {
    /// Optional registered Project ID to explain.
    #[arg(long)]
    pub project: Option<String>,
    /// Daemon TOML config path (used when not querying a live Daemon socket).
    #[arg(long)]
    pub daemon_config: Option<PathBuf>,
    /// Optional repo policy TOML path (`.agent-workflows/config.toml`).
    #[arg(long)]
    pub repo_config: Option<PathBuf>,
    /// Optional running Daemon UDS socket path.
    #[arg(long)]
    pub socket: Option<PathBuf>,
    /// Optional CLI-level merge_policy override (highest precedence).
    #[arg(long, value_enum)]
    pub merge_policy: Option<MergePolicyArg>,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

pub async fn run(args: ConfigArgs) -> Result<()> {
    match args.command {
        ConfigCommand::Validate(v) => run_validate(v),
        ConfigCommand::Schema(s) => run_schema(s),
        ConfigCommand::Explain(e) => run_explain(e).await,
    }
}

fn run_validate(args: ConfigValidateArgs) -> Result<()> {
    let any_explicit =
        args.daemon_config.is_some() || args.client_config.is_some() || args.repo_config.is_some();

    if any_explicit {
        if let Some(p) = &args.daemon_config {
            DaemonConfig::from_file(p)
                .with_context(|| format!("invalid daemon config {}", p.display()))?;
            println!("OK daemon: {}", p.display());
        }
        if let Some(p) = &args.client_config {
            ClientConfig::from_file(p)
                .with_context(|| format!("invalid client config {}", p.display()))?;
            println!("OK client: {}", p.display());
        }
        if let Some(p) = &args.repo_config {
            RepoConfig::from_file(p)
                .with_context(|| format!("invalid repo config {}", p.display()))?;
            println!("OK repo:   {}", p.display());
        }
    } else {
        let mut validated = 0usize;
        let paths = AppPaths::discover();
        let d = paths.daemon_config_path();
        if d.exists() {
            DaemonConfig::from_file(&d)
                .with_context(|| format!("invalid daemon config {}", d.display()))?;
            println!("OK daemon: {}", d.display());
            validated += 1;
        }
        let c = paths.client_config_path();
        if c.exists() {
            ClientConfig::from_file(&c)
                .with_context(|| format!("invalid client config {}", c.display()))?;
            println!("OK client: {}", c.display());
            validated += 1;
        }
        let r = PathBuf::from(REPO_CONFIG_REL_PATH);
        if r.exists() {
            RepoConfig::from_file(&r)
                .with_context(|| format!("invalid repo config {}", r.display()))?;
            println!("OK repo:   {}", r.display());
            validated += 1;
        }
        if validated == 0 {
            bail!(
                "no configuration files found; pass --daemon-config, --client-config, or --repo-config, or run `agent-workflows init`"
            );
        }
    }

    Ok(())
}

fn run_schema(args: ConfigSchemaArgs) -> Result<()> {
    let layer = match args.layer {
        SchemaLayerArg::Daemon => ConfigLayerKind::Daemon,
        SchemaLayerArg::Client => ConfigLayerKind::Client,
        SchemaLayerArg::Repo => ConfigLayerKind::Repo,
    };
    let json = config_schema_json(layer)?;
    println!("{json}");
    Ok(())
}

fn env_policy_override() -> Result<Option<PolicyLayer>> {
    let Ok(val) = std::env::var("AW_MERGE_POLICY") else {
        return Ok(None);
    };
    let mp = match val.to_ascii_lowercase().as_str() {
        "auto" => MergePolicy::Auto,
        "manual" => MergePolicy::Manual,
        other => bail!("invalid AW_MERGE_POLICY='{other}'; expected 'auto' or 'manual'"),
    };
    Ok(Some(PolicyLayer {
        merge_policy: Some(mp),
        ..Default::default()
    }))
}

fn cli_policy_override(arg: Option<MergePolicyArg>) -> Option<PolicyLayer> {
    arg.map(|mp| PolicyLayer {
        merge_policy: Some(match mp {
            MergePolicyArg::Auto => MergePolicy::Auto,
            MergePolicyArg::Manual => MergePolicy::Manual,
        }),
        ..Default::default()
    })
}

async fn run_explain(args: ConfigExplainArgs) -> Result<()> {
    let env_override = env_policy_override()?;
    let cli_override = cli_policy_override(args.merge_policy);

    let entries: Vec<ConfigExplainEntry> = if let Some(socket) = &args.socket {
        let client = DaemonClient::unix(socket);
        if let Some(proj_id) = &args.project
            && env_override.is_none()
            && cli_override.is_none()
            && args.repo_config.is_none()
        {
            let resp = client
                .get(&format!("/api/v1/config/projects/{proj_id}"))
                .await
                .context("failed querying Daemon project config")?;
            if !resp.status.is_success() {
                bail!(
                    "Daemon GET /api/v1/config/projects/{proj_id} returned {}: {}",
                    resp.status,
                    resp.body_text()
                );
            }
            let body: ProjectConfigGetResponse = resp.json()?;
            body.explain
        } else {
            let resp = client
                .get("/api/v1/config")
                .await
                .context("failed querying Daemon config")?;
            if !resp.status.is_success() {
                bail!(
                    "Daemon GET /api/v1/config returned {}: {}",
                    resp.status,
                    resp.body_text()
                );
            }
            let body: ConfigGetResponse = resp.json()?;
            let repo_cfg = load_repo_config(
                &body.config,
                args.project.as_deref(),
                args.repo_config.as_deref(),
            )?;
            explain_config(
                &body.config,
                args.project.as_deref(),
                repo_cfg.as_ref(),
                env_override.as_ref(),
                cli_override.as_ref(),
            )?
        }
    } else {
        let paths = AppPaths::discover();
        let daemon_path = args
            .daemon_config
            .unwrap_or_else(|| paths.daemon_config_path());
        let daemon_cfg = DaemonConfig::from_file(&daemon_path)
            .with_context(|| format!("failed reading {}", daemon_path.display()))?;
        let repo_cfg = load_repo_config(
            &daemon_cfg,
            args.project.as_deref(),
            args.repo_config.as_deref(),
        )?;
        explain_config(
            &daemon_cfg,
            args.project.as_deref(),
            repo_cfg.as_ref(),
            env_override.as_ref(),
            cli_override.as_ref(),
        )?
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else {
        for entry in &entries {
            println!("{:<36} {:<24} ({})", entry.key, entry.value, entry.source);
        }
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
