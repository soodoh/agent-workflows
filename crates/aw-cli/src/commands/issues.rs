use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use aw_core::tracker::{CommentId, IssuePriority, IssueRef, LifecycleCategory, WorkflowRole};
use aw_daemon::api::{
    AddBlockerRequest, CommentResponse, CreateCommentRequest, CreateIssueRequest,
    EditCommentRequest, IssueDetailResponse, IssueListResponse, TriageIssueRequest,
    UpdateIssueRequest,
};
use clap::{Args, Subcommand};

use crate::commands::{
    DaemonConnArgs, edit_in_editor, ensure_success, parse_editor_issue_buffer, percent_encode,
};

#[derive(Debug, Args)]
pub struct IssuesArgs {
    #[command(subcommand)]
    pub command: IssuesCommand,
}

#[derive(Debug, Subcommand)]
pub enum IssuesCommand {
    /// Create a new issue via the Daemon API (supports --editor / $EDITOR).
    Create(CreateArgs),
    /// List issues in a Project with optional two-axis and blocker filters.
    List(ListArgs),
    /// View an issue and its comment thread.
    View(ViewArgs),
    /// Edit an existing issue (supports --editor / $EDITOR).
    Edit(EditArgs),
    /// Post or edit a comment on an issue (supports --editor / $EDITOR).
    Comment(CommentArgs),
    /// Add or remove a directed `blocks` dependency edge between issues.
    Block(BlockArgs),
    /// Update orthogonal Workflow Roles and/or Lifecycle Category on an issue.
    Triage(TriageArgs),
    /// Full-text search issues in a Project (FTS5 on Local SQLite Tracker).
    Search(SearchArgs),
}

#[derive(Debug, Args)]
pub struct CreateArgs {
    /// Registered Project identifier.
    #[arg(long)]
    pub project: String,
    /// Issue title (if omitted, launches $EDITOR).
    #[arg(long)]
    pub title: Option<String>,
    /// Issue description in Markdown.
    #[arg(long)]
    pub body: Option<String>,
    /// Read issue description from a Markdown file.
    #[arg(long)]
    pub body_file: Option<PathBuf>,
    /// Open $EDITOR to author title and Markdown description.
    #[arg(long)]
    pub editor: bool,
    /// Initial status key (defaults to `todo`).
    #[arg(long)]
    pub status: Option<String>,
    /// Priority (`none`, `low`, `medium`, `high`, `urgent`).
    #[arg(long, default_value = "none")]
    pub priority: IssuePriority,
    /// Initial Workflow Role(s) (repeatable).
    #[arg(long = "role")]
    pub roles: Vec<WorkflowRole>,
    /// Labels to attach (repeatable).
    #[arg(long = "label")]
    pub labels: Vec<String>,
    /// Parent issue key for sub-issue hierarchy.
    #[arg(long)]
    pub parent: Option<String>,
    /// Optional assignee handle.
    #[arg(long)]
    pub assignee: Option<String>,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub conn: DaemonConnArgs,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Registered Project identifier.
    #[arg(long)]
    pub project: String,
    /// Filter by Lifecycle Category (`unstarted`, `started`, `done`, `canceled`).
    #[arg(long)]
    pub lifecycle: Option<LifecycleCategory>,
    /// Filter by concrete status key.
    #[arg(long)]
    pub status: Option<String>,
    /// Filter by Workflow Role.
    #[arg(long)]
    pub role: Option<WorkflowRole>,
    /// Filter by label.
    #[arg(long)]
    pub label: Option<String>,
    /// Filter by parent issue key.
    #[arg(long)]
    pub parent: Option<String>,
    /// Show only issues with zero open blockers.
    #[arg(long)]
    pub unblocked: bool,
    /// Maximum number of issues to return.
    #[arg(long)]
    pub limit: Option<usize>,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub conn: DaemonConnArgs,
}

#[derive(Debug, Args)]
pub struct ViewArgs {
    /// Issue key (e.g. `PROJ-1`).
    pub key: String,
    /// Registered Project identifier.
    #[arg(long)]
    pub project: String,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub conn: DaemonConnArgs,
}

#[derive(Debug, Args)]
pub struct EditArgs {
    /// Issue key (e.g. `PROJ-1`).
    pub key: String,
    /// Registered Project identifier.
    #[arg(long)]
    pub project: String,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long)]
    pub body: Option<String>,
    #[arg(long)]
    pub body_file: Option<PathBuf>,
    /// Open $EDITOR pre-populated with current title and body.
    #[arg(long)]
    pub editor: bool,
    #[arg(long)]
    pub status: Option<String>,
    #[arg(long)]
    pub lifecycle: Option<LifecycleCategory>,
    #[arg(long)]
    pub priority: Option<IssuePriority>,
    #[arg(long = "add-label")]
    pub add_labels: Vec<String>,
    #[arg(long = "remove-label")]
    pub remove_labels: Vec<String>,
    #[arg(long)]
    pub parent: Option<String>,
    #[arg(long)]
    pub clear_parent: bool,
    #[arg(long)]
    pub assignee: Option<String>,
    #[arg(long)]
    pub clear_assignee: bool,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub conn: DaemonConnArgs,
}

#[derive(Debug, Args)]
pub struct CommentArgs {
    /// Issue key (e.g. `PROJ-1`).
    pub key: String,
    /// Registered Project identifier.
    #[arg(long)]
    pub project: String,
    /// Comment Markdown body.
    #[arg(long)]
    pub body: Option<String>,
    /// Read comment Markdown from a file.
    #[arg(long)]
    pub body_file: Option<PathBuf>,
    /// Open $EDITOR to author the comment body.
    #[arg(long)]
    pub editor: bool,
    /// Optional parent comment ID for threaded reply.
    #[arg(long)]
    pub parent_comment: Option<String>,
    /// Edit an existing comment by ID instead of creating a new one.
    #[arg(long)]
    pub edit: Option<String>,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub conn: DaemonConnArgs,
}

#[derive(Debug, Args)]
pub struct BlockArgs {
    /// Issue key being blocked (e.g. `PROJ-2`).
    pub key: String,
    /// Blocker issue key (positional alternative to `--by`).
    pub blocker_pos: Option<String>,
    /// Blocker issue key (`<key>` is blocked by `<by>`).
    #[arg(long = "by")]
    pub by: Option<String>,
    /// Remove the blocker edge instead of adding it.
    #[arg(long)]
    pub remove: bool,
    /// Registered Project identifier.
    #[arg(long)]
    pub project: String,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub conn: DaemonConnArgs,
}

#[derive(Debug, Args)]
pub struct TriageArgs {
    /// Issue key (e.g. `PROJ-1`).
    pub key: String,
    /// Registered Project identifier.
    #[arg(long)]
    pub project: String,
    /// Workflow Role(s) to add (repeatable).
    #[arg(long = "add-role")]
    pub add_roles: Vec<WorkflowRole>,
    /// Workflow Role(s) to remove (repeatable).
    #[arg(long = "remove-role")]
    pub remove_roles: Vec<WorkflowRole>,
    /// Optional target Lifecycle Category.
    #[arg(long)]
    pub lifecycle: Option<LifecycleCategory>,
    /// Optional concrete target status key.
    #[arg(long)]
    pub status: Option<String>,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub conn: DaemonConnArgs,
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Full-text search query.
    pub query: String,
    /// Registered Project identifier.
    #[arg(long)]
    pub project: String,
    /// Maximum number of results to return.
    #[arg(long)]
    pub limit: Option<usize>,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub conn: DaemonConnArgs,
}

pub async fn run(args: IssuesArgs) -> Result<()> {
    match args.command {
        IssuesCommand::Create(a) => run_create(a).await,
        IssuesCommand::List(a) => run_list(a).await,
        IssuesCommand::View(a) => run_view(a).await,
        IssuesCommand::Edit(a) => run_edit(a).await,
        IssuesCommand::Comment(a) => run_comment(a).await,
        IssuesCommand::Block(a) => run_block(a).await,
        IssuesCommand::Triage(a) => run_triage(a).await,
        IssuesCommand::Search(a) => run_search(a).await,
    }
}

fn read_body_opt(body: Option<String>, body_file: Option<PathBuf>) -> Result<Option<String>> {
    match (body, body_file) {
        (Some(_), Some(_)) => bail!("specify either --body or --body-file, not both"),
        (Some(text), None) => Ok(Some(text)),
        (None, Some(path)) => {
            let text = fs::read_to_string(&path)
                .with_context(|| format!("failed reading body file {}", path.display()))?;
            Ok(Some(text))
        }
        (None, None) => Ok(None),
    }
}

async fn run_create(args: CreateArgs) -> Result<()> {
    let initial_body = read_body_opt(args.body, args.body_file)?;
    let (title, description_md) = match (args.editor, args.title) {
        (false, Some(title)) => (title, initial_body.unwrap_or_default()),
        (_, maybe_title) => {
            let seed_title = maybe_title.as_deref().unwrap_or("");
            let seed_body = initial_body.as_deref().unwrap_or("");
            let template = format!(
                "# {seed_title}\n\n{seed_body}\n<!-- First non-empty line is the issue title; lines below form the Markdown description. -->\n"
            );
            let edited = edit_in_editor(&template)?;
            parse_editor_issue_buffer(&edited)?
        }
    };

    let client = args.conn.build_client();
    let req = CreateIssueRequest {
        title,
        description_md,
        status_key: args.status,
        priority: args.priority,
        roles: args.roles,
        labels: args.labels,
        parent_key: args.parent.map(IssueRef::new),
        assignee_handle: args.assignee,
    };

    let path = format!("/api/v1/projects/{}/issues", percent_encode(&args.project));
    let resp = ensure_success(
        client
            .post_json(&path, &req)
            .await
            .context("failed connecting to Daemon to create issue")?,
        "create issue",
    )?;
    let detail: IssueDetailResponse = resp.json()?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&detail)?);
    } else {
        println!(
            "Created {} [{} / {}]: {}",
            detail.issue.key, detail.issue.status_key, detail.issue.lifecycle, detail.issue.title
        );
    }
    Ok(())
}

async fn run_list(args: ListArgs) -> Result<()> {
    let mut query_parts = Vec::new();
    if let Some(lc) = args.lifecycle {
        query_parts.push(format!("lifecycle={}", lc.as_str()));
    }
    if let Some(ref st) = args.status {
        query_parts.push(format!("status={}", percent_encode(st)));
    }
    if let Some(role) = args.role {
        query_parts.push(format!("role={}", role.as_str()));
    }
    if let Some(ref lbl) = args.label {
        query_parts.push(format!("label={}", percent_encode(lbl)));
    }
    if let Some(ref parent) = args.parent {
        query_parts.push(format!("parent={}", percent_encode(parent)));
    }
    if args.unblocked {
        query_parts.push("unblocked=true".to_string());
    }
    if let Some(limit) = args.limit {
        query_parts.push(format!("limit={limit}"));
    }

    let mut path = format!("/api/v1/projects/{}/issues", percent_encode(&args.project));
    if !query_parts.is_empty() {
        path.push('?');
        path.push_str(&query_parts.join("&"));
    }

    let client = args.conn.build_client();
    let resp = ensure_success(
        client
            .get(&path)
            .await
            .context("failed connecting to Daemon to list issues")?,
        "list issues",
    )?;
    let list: IssueListResponse = resp.json()?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&list)?);
    } else if list.issues.is_empty() {
        println!("No issues found.");
    } else {
        for issue in &list.issues {
            let roles = if issue.roles.is_empty() {
                String::new()
            } else {
                let rs: Vec<&str> = issue.roles.iter().map(|r| r.as_str()).collect();
                format!(" [{}]", rs.join(", "))
            };
            println!(
                "{:<10} {:<12} {:<10} {}{}",
                issue.key, issue.status_key, issue.priority, issue.title, roles
            );
        }
    }
    Ok(())
}

async fn run_view(args: ViewArgs) -> Result<()> {
    let client = args.conn.build_client();
    let path = format!(
        "/api/v1/projects/{}/issues/{}",
        percent_encode(&args.project),
        percent_encode(&args.key)
    );
    let resp = ensure_success(
        client
            .get(&path)
            .await
            .context("failed connecting to Daemon to view issue")?,
        "view issue",
    )?;
    let detail: IssueDetailResponse = resp.json()?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&detail)?);
    } else {
        print_issue_detail(&detail);
    }
    Ok(())
}

async fn run_edit(args: EditArgs) -> Result<()> {
    let client = args.conn.build_client();
    let path = format!(
        "/api/v1/projects/{}/issues/{}",
        percent_encode(&args.project),
        percent_encode(&args.key)
    );

    let mut title = args.title;
    let mut description_md = read_body_opt(args.body, args.body_file)?;
    let mut expected_revision = None;

    if args.editor {
        let current_resp = ensure_success(
            client
                .get(&path)
                .await
                .context("failed fetching issue before opening $EDITOR")?,
            "fetch issue",
        )?;
        let current: IssueDetailResponse = current_resp.json()?;
        expected_revision = Some(current.issue.revision);
        let template = format!(
            "# {}\n\n{}\n",
            title.as_deref().unwrap_or(&current.issue.title),
            description_md
                .as_deref()
                .unwrap_or(&current.issue.description_md)
        );
        let edited = edit_in_editor(&template)?;
        let (edited_title, edited_body) = parse_editor_issue_buffer(&edited)?;
        title = Some(edited_title);
        description_md = Some(edited_body);
    }

    let parent_key = if args.clear_parent {
        Some(None)
    } else {
        args.parent.map(|p| Some(IssueRef::new(p)))
    };
    let assignee_handle = if args.clear_assignee {
        Some(None)
    } else {
        args.assignee.map(Some)
    };

    let req = UpdateIssueRequest {
        title,
        description_md,
        status_key: args.status,
        lifecycle: args.lifecycle,
        priority: args.priority,
        add_labels: args.add_labels,
        remove_labels: args.remove_labels,
        parent_key,
        assignee_handle,
        expected_revision,
    };

    let resp = ensure_success(
        client
            .patch_json(&path, &req, None)
            .await
            .context("failed connecting to Daemon to edit issue")?,
        "edit issue",
    )?;
    let detail: IssueDetailResponse = resp.json()?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&detail)?);
    } else {
        println!(
            "Updated {} (rev {}) [{} / {}]: {}",
            detail.issue.key,
            detail.issue.revision,
            detail.issue.status_key,
            detail.issue.lifecycle,
            detail.issue.title
        );
    }
    Ok(())
}

async fn run_comment(args: CommentArgs) -> Result<()> {
    let body_opt = read_body_opt(args.body, args.body_file)?;
    let body_md = match (args.editor, body_opt) {
        (false, Some(body)) => body,
        (_, maybe_body) => {
            let seed = maybe_body.as_deref().unwrap_or("");
            let edited = edit_in_editor(seed)?;
            let trimmed = edited.trim().to_string();
            if trimmed.is_empty() {
                bail!("aborted: comment body is empty");
            }
            trimmed
        }
    };

    let client = args.conn.build_client();
    let resp = if let Some(comment_id) = args.edit {
        let path = format!(
            "/api/v1/projects/{}/issues/{}/comments/{}",
            percent_encode(&args.project),
            percent_encode(&args.key),
            percent_encode(&comment_id)
        );
        ensure_success(
            client
                .patch_json(&path, &EditCommentRequest { body_md }, None)
                .await
                .context("failed connecting to Daemon to edit comment")?,
            "edit comment",
        )?
    } else {
        let path = format!(
            "/api/v1/projects/{}/issues/{}/comments",
            percent_encode(&args.project),
            percent_encode(&args.key)
        );
        ensure_success(
            client
                .post_json(
                    &path,
                    &CreateCommentRequest {
                        body_md,
                        parent_id: args.parent_comment.map(CommentId::new),
                    },
                )
                .await
                .context("failed connecting to Daemon to post comment")?,
            "post comment",
        )?
    };

    let comment: CommentResponse = resp.json()?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&comment)?);
    } else {
        println!(
            "Comment {} on {} by {}{}",
            comment.comment.id,
            comment.comment.issue_key,
            comment.comment.author_handle,
            if comment.comment.edited_by_other {
                " (edited by another actor)"
            } else {
                ""
            }
        );
    }
    Ok(())
}

async fn run_block(args: BlockArgs) -> Result<()> {
    let blocker = args
        .by
        .or(args.blocker_pos)
        .ok_or_else(|| anyhow::anyhow!("specify blocker issue key via --by <KEY> or positional <KEY>"))?;

    let client = args.conn.build_client();
    let resp = if args.remove {
        let path = format!(
            "/api/v1/projects/{}/issues/{}/blockers/{}",
            percent_encode(&args.project),
            percent_encode(&args.key),
            percent_encode(&blocker)
        );
        ensure_success(
            client
                .delete(&path)
                .await
                .context("failed connecting to Daemon to remove blocker")?,
            "remove blocker",
        )?
    } else {
        let path = format!(
            "/api/v1/projects/{}/issues/{}/blockers",
            percent_encode(&args.project),
            percent_encode(&args.key)
        );
        ensure_success(
            client
                .post_json(
                    &path,
                    &AddBlockerRequest {
                        blocked_by: IssueRef::new(&blocker),
                    },
                )
                .await
                .context("failed connecting to Daemon to add blocker")?,
            "add blocker",
        )?
    };

    let detail: IssueDetailResponse = resp.json()?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&detail)?);
    } else if args.remove {
        println!("Removed blocker {} from {}", blocker, detail.issue.key);
    } else {
        println!("Marked {} as blocked by {}", detail.issue.key, blocker);
    }
    Ok(())
}

async fn run_triage(args: TriageArgs) -> Result<()> {
    if args.add_roles.is_empty()
        && args.remove_roles.is_empty()
        && args.lifecycle.is_none()
        && args.status.is_none()
    {
        bail!("specify at least one of --add-role, --remove-role, --lifecycle, or --status");
    }

    let client = args.conn.build_client();
    let path = format!(
        "/api/v1/projects/{}/issues/{}/triage",
        percent_encode(&args.project),
        percent_encode(&args.key)
    );
    let req = TriageIssueRequest {
        add_roles: args.add_roles,
        remove_roles: args.remove_roles,
        lifecycle: args.lifecycle,
        status_key: args.status,
    };
    let resp = ensure_success(
        client
            .post_json(&path, &req)
            .await
            .context("failed connecting to Daemon to triage issue")?,
        "triage issue",
    )?;
    let detail: IssueDetailResponse = resp.json()?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&detail)?);
    } else {
        let roles: Vec<&str> = detail.issue.roles.iter().map(|r| r.as_str()).collect();
        println!(
            "Triaged {} -> {} ({}) roles=[{}]",
            detail.issue.key,
            detail.issue.status_key,
            detail.issue.lifecycle,
            roles.join(", ")
        );
    }
    Ok(())
}

async fn run_search(args: SearchArgs) -> Result<()> {
    let client = args.conn.build_client();
    let mut path = format!(
        "/api/v1/projects/{}/issues/search?q={}",
        percent_encode(&args.project),
        percent_encode(&args.query)
    );
    if let Some(limit) = args.limit {
        path.push_str(&format!("&limit={limit}"));
    }

    let resp = ensure_success(
        client
            .get(&path)
            .await
            .context("failed connecting to Daemon to search issues")?,
        "search issues",
    )?;
    let list: IssueListResponse = resp.json()?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&list)?);
    } else if list.issues.is_empty() {
        println!("No matching issues found.");
    } else {
        for issue in &list.issues {
            println!("{:<10} {:<12} {}", issue.key, issue.status_key, issue.title);
        }
    }
    Ok(())
}

fn print_issue_detail(detail: &IssueDetailResponse) {
    let i = &detail.issue;
    println!("{}  {}", i.key, i.title);
    println!(
        "  status:    {} ({})",
        i.status_key, i.lifecycle
    );
    println!("  priority:  {}", i.priority);
    println!("  author:    {} ({})", i.author_handle, i.author_kind);
    if let Some(ref a) = i.assignee_handle {
        println!("  assignee:  {a}");
    }
    if !i.roles.is_empty() {
        let rs: Vec<&str> = i.roles.iter().map(|r| r.as_str()).collect();
        println!("  roles:     {}", rs.join(", "));
    }
    if !i.labels.is_empty() {
        println!("  labels:    {}", i.labels.join(", "));
    }
    if let Some(ref p) = i.parent_key {
        println!("  parent:    {p}");
    }
    if !i.blocked_by.is_empty() {
        let bs: Vec<&str> = i.blocked_by.iter().map(|k| k.as_str()).collect();
        println!("  blocked:   {}", bs.join(", "));
    }
    if detail.is_spec {
        println!("  kind:      spec");
    }
    if !i.description_md.trim().is_empty() {
        println!("\n{}", i.description_md);
    }
    if !detail.comments.is_empty() {
        println!("\nComments ({}):", detail.comments.len());
        for c in &detail.comments {
            let edited = if c.edited_by_other {
                " [edited by another actor]"
            } else {
                ""
            };
            println!(
                "  - {} ({}, {}){}: {}",
                c.author_handle,
                c.author_kind,
                c.created_at.to_rfc3339(),
                edited,
                c.body_md
            );
        }
    }
}
