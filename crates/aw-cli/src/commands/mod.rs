pub mod config;
pub mod daemon;
pub mod init;
pub mod issues;
pub mod project;
pub mod smoke;
pub mod tracker;

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};
use aw_core::config::AppPaths;
use aw_daemon::{DaemonClient, DaemonHttpResponse};
use clap::Args;

/// Shared Daemon API connection flags for CLI subcommands (ADR-0005: never open SQLite directly).
#[derive(Debug, Clone, Args)]
pub struct DaemonConnArgs {
    /// Local Daemon `0600` Unix Domain Socket path.
    #[arg(long)]
    pub socket: Option<PathBuf>,
    /// Remote Daemon HTTP(S) base URL (e.g. `https://daemon.example.com`).
    #[arg(long)]
    pub url: Option<String>,
    /// Operator Bearer token for remote Daemon authentication.
    #[arg(long, env = "AW_OPERATOR_TOKEN")]
    pub token: Option<String>,
    /// Optional local Operator handle (honored strictly on local UDS connections).
    #[arg(long)]
    pub operator: Option<String>,
}

impl DaemonConnArgs {
    pub fn build_client(&self) -> DaemonClient {
        let mut client = if let Some(ref url) = self.url {
            DaemonClient::http(url.clone())
        } else {
            let paths = AppPaths::discover();
            let sock = self
                .socket
                .clone()
                .unwrap_or_else(|| paths.default_socket_path());
            DaemonClient::unix(sock)
        };
        if let Some(ref token) = self.token {
            client = client.with_bearer_token(token.clone());
        }
        if let Some(ref op) = self.operator {
            client = client.with_operator_handle(op.clone());
        }
        client
    }
}

pub fn ensure_success(resp: DaemonHttpResponse, context_label: &str) -> Result<DaemonHttpResponse> {
    if resp.status.is_success() {
        return Ok(resp);
    }
    if let Ok(err_body) = resp.json::<aw_daemon::api::ApiErrorBody>() {
        bail!(
            "{context_label} failed ({} {}): {}",
            resp.status.as_u16(),
            err_body.code,
            err_body.error
        );
    }
    bail!(
        "{context_label} failed ({}): {}",
        resp.status,
        resp.body_text()
    );
}

pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}

/// Opens `initial_content` in `$VISUAL` / `$EDITOR` (falling back to `vi`) using a temporary
/// `.md` file and returns the edited contents.
pub fn edit_in_editor(initial_content: &str) -> Result<String> {
    let editor = std::env::var("VISUAL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("EDITOR").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "vi".to_string());

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_name = format!("aw-edit-{}-{nanos}.md", std::process::id());
    let tmp_path = std::env::temp_dir().join(tmp_name);
    fs::write(&tmp_path, initial_content)
        .with_context(|| format!("failed creating temporary editor file {}", tmp_path.display()))?;

    let status = if editor.contains(char::is_whitespace) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(format!("{editor} \"$1\""))
            .arg("aw-editor")
            .arg(&tmp_path);
        cmd.status()
    } else {
        Command::new(&editor).arg(&tmp_path).status()
    }
    .with_context(|| format!("failed launching editor '{editor}'"))?;

    let result = if status.success() {
        fs::read_to_string(&tmp_path)
            .with_context(|| format!("failed reading edited file {}", tmp_path.display()))
    } else {
        Err(anyhow::anyhow!(
            "editor '{editor}' exited with status {status}"
        ))
    };

    let _ = fs::remove_file(&tmp_path);
    result
}

/// Parses an `$EDITOR` issue buffer where the first non-empty non-comment line (with optional
/// leading `# `) is the title and remaining lines are the Markdown description.
pub fn parse_editor_issue_buffer(raw: &str) -> Result<(String, String)> {
    let mut title: Option<String> = None;
    let mut body_lines: Vec<&str> = Vec::new();

    for line in raw.lines() {
        if title.is_none() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("<!--") {
                continue;
            }
            let cleaned = trimmed.strip_prefix("# ").unwrap_or(trimmed).trim();
            if cleaned.is_empty() {
                continue;
            }
            title = Some(cleaned.to_string());
        } else {
            body_lines.push(line);
        }
    }

    let title = title.ok_or_else(|| anyhow::anyhow!("aborted: issue title is empty"))?;
    let body = body_lines.join("\n").trim().to_string();
    Ok((title, body))
}
