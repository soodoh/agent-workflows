use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use aw_core::tracker::TrackerExportBundle;
use aw_daemon::api::{TrackerExportResponse, TrackerImportRequest, TrackerImportResponse};
use clap::{Args, Subcommand, ValueEnum};

use crate::commands::{DaemonConnArgs, ensure_success, percent_encode};

#[derive(Debug, Args)]
pub struct TrackerArgs {
    #[command(subcommand)]
    pub command: TrackerCommand,
}

#[derive(Debug, Subcommand)]
pub enum TrackerCommand {
    /// Export a Project's Local Tracker issues to JSON or Markdown via the Daemon API.
    Export(TrackerExportArgs),
    /// Import issues from JSON or Markdown into a Project via the Daemon API.
    Import(TrackerImportArgs),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum TransferFormat {
    Json,
    Markdown,
}

impl TransferFormat {
    fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Markdown => "markdown",
        }
    }
}

#[derive(Debug, Args)]
pub struct TrackerExportArgs {
    /// Registered Project identifier.
    #[arg(long)]
    pub project: String,
    /// Export format (`json` or `markdown`).
    #[arg(long, value_enum, default_value_t = TransferFormat::Json)]
    pub format: TransferFormat,
    /// Optional output file path (defaults to stdout).
    #[arg(long)]
    pub output: Option<PathBuf>,
    #[command(flatten)]
    pub conn: DaemonConnArgs,
}

#[derive(Debug, Args)]
pub struct TrackerImportArgs {
    /// Target registered Project identifier.
    #[arg(long)]
    pub project: String,
    /// Input format (`json` or `markdown`).
    #[arg(long, value_enum, default_value_t = TransferFormat::Json)]
    pub format: TransferFormat,
    /// Optional input file path (defaults to stdin).
    #[arg(long)]
    pub input: Option<PathBuf>,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub conn: DaemonConnArgs,
}

pub async fn run(args: TrackerArgs) -> Result<()> {
    match args.command {
        TrackerCommand::Export(a) => run_export(a).await,
        TrackerCommand::Import(a) => run_import(a).await,
    }
}

async fn run_export(args: TrackerExportArgs) -> Result<()> {
    let client = args.conn.build_client();
    let path = format!(
        "/api/v1/projects/{}/tracker/export?format={}",
        percent_encode(&args.project),
        args.format.as_str()
    );
    let resp = ensure_success(
        client
            .get(&path)
            .await
            .context("failed connecting to Daemon to export tracker data")?,
        "tracker export",
    )?;
    let exported: TrackerExportResponse = resp.json()?;

    let rendered = match args.format {
        TransferFormat::Json => {
            let bundle = exported
                .json
                .ok_or_else(|| anyhow::anyhow!("Daemon export response missing json payload"))?;
            serde_json::to_string_pretty(&bundle)?
        }
        TransferFormat::Markdown => exported
            .markdown
            .ok_or_else(|| anyhow::anyhow!("Daemon export response missing markdown payload"))?,
    };

    if let Some(output_path) = args.output {
        fs::write(&output_path, rendered)
            .with_context(|| format!("failed writing export file {}", output_path.display()))?;
    } else {
        print!("{rendered}");
        if !rendered.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

async fn run_import(args: TrackerImportArgs) -> Result<()> {
    let raw = if let Some(input_path) = args.input {
        fs::read_to_string(&input_path)
            .with_context(|| format!("failed reading import file {}", input_path.display()))?
    } else {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .context("failed reading import data from stdin")?;
        buf
    };

    if raw.trim().is_empty() {
        bail!("import input is empty");
    }

    let req = match args.format {
        TransferFormat::Json => {
            let bundle: TrackerExportBundle =
                serde_json::from_str(&raw).context("failed parsing JSON export bundle")?;
            TrackerImportRequest {
                format: "json".to_string(),
                json: Some(bundle),
                markdown: None,
            }
        }
        TransferFormat::Markdown => TrackerImportRequest {
            format: "markdown".to_string(),
            json: None,
            markdown: Some(raw),
        },
    };

    let client = args.conn.build_client();
    let path = format!(
        "/api/v1/projects/{}/tracker/import",
        percent_encode(&args.project)
    );
    let resp = ensure_success(
        client
            .post_json(&path, &req)
            .await
            .context("failed connecting to Daemon to import tracker data")?,
        "tracker import",
    )?;
    let imported: TrackerImportResponse = resp.json()?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&imported)?);
    } else {
        println!(
            "Imported {} issue(s) into project '{}'.",
            imported.imported_count, args.project
        );
    }
    Ok(())
}
