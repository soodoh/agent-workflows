use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::json;
use uuid::Uuid;

use crate::config::TrackerKind;
use crate::sqlite::{SqliteError, open_and_migrate_daemon_db};
use crate::tracker::{
    ActorKind, ActorRef, Comment, CommentId, CreateCommentInput, CreateIssueInput,
    EditCommentInput, ExportedIssue, Issue, IssueFilter, IssuePriority, IssueRef, IssueStatus,
    LifecycleCategory, MAX_AGENT_HIERARCHY_DEPTH, RoleProvenance, SyncCursor, Tracker,
    TrackerCapabilities, TrackerError, TrackerEvent, TrackerEventKind, TrackerExportBundle,
    TrackerFuture, UpdateIssueInput, WorkflowRole, same_handle,
};
use crate::Clock;

const EXPORT_SCHEMA_VERSION: u32 = 1;
const MD_EMBED_START: &str = "<!-- aw-tracker-export:v1\n";
const MD_EMBED_END: &str = "\n-->";

/// Shared SQLite WAL store backing the built-in Local Tracker across all registered Projects.
#[derive(Clone)]
pub struct LocalTrackerStore {
    conn: Arc<Mutex<Connection>>,
    clock: Arc<dyn Clock>,
}

impl LocalTrackerStore {
    /// Opens and migrates the Daemon SQLite WAL database (writing a `VACUUM INTO` backup
    /// on schema bumps and refusing newer DB schemas).
    pub fn open(
        db_path: &Path,
        backup_dir: &Path,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, SqliteError> {
        let conn = open_and_migrate_daemon_db(db_path, backup_dir, clock.as_ref())?;
        Ok(Self::from_connection(conn, clock))
    }

    pub fn from_connection(conn: Connection, clock: Arc<dyn Clock>) -> Self {
        Self {
            conn: Arc::new(Mutex::new(conn)),
            clock,
        }
    }

    /// Ensures the Project has an initialized monotonic key prefix in SQLite and returns
    /// a Project-scoped [`LocalSqliteTracker`] implementing [`Tracker`].
    pub fn project_tracker(
        &self,
        project_id: &str,
        preferred_prefix: Option<&str>,
    ) -> Result<LocalSqliteTracker, TrackerError> {
        if project_id.trim().is_empty() {
            return Err(TrackerError::Validation(
                "project_id must not be empty".to_string(),
            ));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_err)?;

        let existing: Option<String> = tx
            .query_row(
                "SELECT prefix FROM local_tracker_projects WHERE project_id = ?1",
                [project_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_err)?;

        if existing.is_none() {
            let prefix = if let Some(raw) = preferred_prefix {
                let normalized = normalize_explicit_prefix(raw)?;
                let in_use: Option<String> = tx
                    .query_row(
                        "SELECT project_id FROM local_tracker_projects WHERE prefix = ?1",
                        [&normalized],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(storage_err)?;
                if let Some(owner) = in_use {
                    return Err(TrackerError::Validation(format!(
                        "issue key prefix '{normalized}' is already in use by project '{owner}'"
                    )));
                }
                normalized
            } else {
                allocate_derived_prefix(&tx, project_id)?
            };

            let now = self.clock.now().to_rfc3339();
            tx.execute(
                "INSERT INTO local_tracker_projects (project_id, prefix, issue_counter, created_at)
                 VALUES (?1, ?2, 0, ?3)",
                params![project_id, prefix, now],
            )
            .map_err(storage_err)?;
        }

        tx.commit().map_err(storage_err)?;

        Ok(LocalSqliteTracker {
            store: self.clone(),
            project_id: project_id.to_string(),
        })
    }

    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, TrackerError> {
        self.conn
            .lock()
            .map_err(|e| TrackerError::Storage(format!("sqlite mutex poisoned: {e}")))
    }
}

/// Built-in Local SQLite WAL [`Tracker`] scoped to a single registered [`Project`].
#[derive(Clone)]
pub struct LocalSqliteTracker {
    store: LocalTrackerStore,
    project_id: String,
}

impl LocalSqliteTracker {
    pub fn export_json(&self) -> Result<TrackerExportBundle, TrackerError> {
        let conn = self.store.lock_conn()?;
        let prefix: String = conn
            .query_row(
                "SELECT prefix FROM local_tracker_projects WHERE project_id = ?1",
                [&self.project_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_err)?
            .ok_or_else(|| TrackerError::NotFound(format!("project '{}'", self.project_id)))?;

        let mut stmt = conn
            .prepare(
                "SELECT id FROM issues WHERE project_id = ?1 ORDER BY number ASC",
            )
            .map_err(storage_err)?;
        let ids: Vec<String> = stmt
            .query_map([&self.project_id], |row| row.get(0))
            .map_err(storage_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage_err)?;

        let mut exported = Vec::with_capacity(ids.len());
        for id in ids {
            let issue = load_issue_by_id(&conn, &id)?;
            let comments = load_comments_for_issue(&conn, &id, &issue.key)?;
            exported.push(ExportedIssue {
                key: issue.key,
                number: issue.number,
                title: issue.title,
                description_md: issue.description_md,
                status_key: issue.status_key,
                priority: issue.priority,
                roles: issue.roles,
                role_provenance: issue.role_provenance,
                labels: issue.labels,
                author_kind: issue.author_kind,
                author_handle: issue.author_handle,
                assignee_kind: issue.assignee_kind,
                assignee_handle: issue.assignee_handle,
                parent_key: issue.parent_key,
                blocked_by: issue.blocked_by,
                comments,
                created_at: issue.created_at,
                updated_at: issue.updated_at,
            });
        }

        Ok(TrackerExportBundle {
            schema_version: EXPORT_SCHEMA_VERSION,
            project_id: self.project_id.clone(),
            prefix,
            exported_at: self.store.clock.now(),
            issues: exported,
        })
    }

    pub fn import_json(&self, bundle: &TrackerExportBundle) -> Result<usize, TrackerError> {
        if bundle.schema_version != EXPORT_SCHEMA_VERSION {
            return Err(TrackerError::Validation(format!(
                "unsupported export schema_version {}; expected {}",
                bundle.schema_version, EXPORT_SCHEMA_VERSION
            )));
        }

        let mut conn = self.store.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_err)?;

        let (target_prefix, current_counter): (String, i64) = tx
            .query_row(
                "SELECT prefix, issue_counter FROM local_tracker_projects WHERE project_id = ?1",
                [&self.project_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(storage_err)?
            .ok_or_else(|| TrackerError::NotFound(format!("project '{}'", self.project_id)))?;

        let mut next_counter = current_counter as u64;
        // Maps original bundle IssueRef -> newly persisted (issue_id, new_issue_key)
        let mut key_map: BTreeMap<String, (String, IssueRef)> = BTreeMap::new();

        // Pass 1: insert issues, roles, labels, and comments (deferring parent_id & blockers).
        for item in &bundle.issues {
            validate_status_exists(&tx, &item.status_key)?;
            if item.title.trim().is_empty() {
                return Err(TrackerError::Validation(format!(
                    "imported issue '{}' has an empty title",
                    item.key
                )));
            }

            let desired_number = if item.number > 0 {
                item.number
            } else {
                next_counter + 1
            };
            let desired_key = format!("{target_prefix}-{desired_number}");

            let conflict: Option<String> = tx
                .query_row(
                    "SELECT id FROM issues WHERE issue_key = ?1 OR (project_id = ?2 AND number = ?3)",
                    params![desired_key, self.project_id, desired_number as i64],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage_err)?;

            let (assigned_number, assigned_key) = if conflict.is_none() {
                next_counter = next_counter.max(desired_number);
                (desired_number, desired_key)
            } else {
                next_counter += 1;
                (next_counter, format!("{target_prefix}-{next_counter}"))
            };

            let issue_id = Uuid::now_v7().to_string();
            let category = fetch_status_category(&tx, &item.status_key)?;
            let started_at = matches!(category, LifecycleCategory::Started | LifecycleCategory::Done)
                .then(|| item.updated_at.to_rfc3339());
            let completed_at = (category == LifecycleCategory::Done)
                .then(|| item.updated_at.to_rfc3339());
            let canceled_at = (category == LifecycleCategory::Canceled)
                .then(|| item.updated_at.to_rfc3339());

            tx.execute(
                "INSERT INTO issues (
                    id, project_id, number, issue_key, title, description_md, status_key,
                    priority, author_kind, author_handle, assignee_kind, assignee_handle,
                    parent_id, revision, started_at, completed_at, canceled_at, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, 1, ?13, ?14, ?15, ?16, ?17)",
                params![
                    issue_id,
                    self.project_id,
                    assigned_number as i64,
                    assigned_key,
                    item.title,
                    item.description_md,
                    item.status_key,
                    item.priority.as_str(),
                    item.author_kind.as_str(),
                    item.author_handle,
                    item.assignee_kind.map(ActorKind::as_str),
                    item.assignee_handle,
                    started_at,
                    completed_at,
                    canceled_at,
                    item.created_at.to_rfc3339(),
                    item.updated_at.to_rfc3339(),
                ],
            )
            .map_err(storage_err)?;

            for role in &item.roles {
                let (set_by_kind, set_by_handle, set_at) =
                    if let Some(prov) = item.role_provenance.get(role) {
                        (
                            prov.set_by_kind.as_str(),
                            prov.set_by_handle.as_str(),
                            prov.set_at.to_rfc3339(),
                        )
                    } else {
                        (
                            item.author_kind.as_str(),
                            item.author_handle.as_str(),
                            item.created_at.to_rfc3339(),
                        )
                    };
                tx.execute(
                    "INSERT OR REPLACE INTO issue_workflow_roles
                        (issue_id, role, set_by_kind, set_by_handle, set_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![issue_id, role.as_str(), set_by_kind, set_by_handle, set_at],
                )
                .map_err(storage_err)?;
            }

            for label in &item.labels {
                let trimmed = label.trim();
                if !trimmed.is_empty() {
                    tx.execute(
                        "INSERT OR IGNORE INTO issue_labels (issue_id, label) VALUES (?1, ?2)",
                        params![issue_id, trimmed],
                    )
                    .map_err(storage_err)?;
                }
            }

            // Insert comments, remapping parent_comment_id inside this issue.
            let mut comment_id_map: BTreeMap<String, String> = BTreeMap::new();
            for c in &item.comments {
                let new_cid = Uuid::now_v7().to_string();
                let parent_cid = c
                    .parent_id
                    .as_ref()
                    .and_then(|pid| comment_id_map.get(pid.as_str()).cloned());
                tx.execute(
                    "INSERT INTO issue_comments (
                        id, issue_id, parent_comment_id, author_kind, author_handle,
                        edited_by_handle, edited_by_other, body_md, created_at, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        new_cid,
                        issue_id,
                        parent_cid,
                        c.author_kind.as_str(),
                        c.author_handle,
                        c.edited_by_handle,
                        i64::from(c.edited_by_other),
                        c.body_md,
                        c.created_at.to_rfc3339(),
                        c.updated_at.to_rfc3339(),
                    ],
                )
                .map_err(storage_err)?;
                comment_id_map.insert(c.id.0.clone(), new_cid);
            }

            key_map.insert(item.key.0.clone(), (issue_id, IssueRef::new(assigned_key)));
        }

        // Update project counter atomically.
        tx.execute(
            "UPDATE local_tracker_projects SET issue_counter = ?1 WHERE project_id = ?2",
            params![next_counter as i64, self.project_id],
        )
        .map_err(storage_err)?;

        // Pass 2: link parent_id (validating hierarchy acyclicity).
        for item in &bundle.issues {
            if let Some(orig_parent) = &item.parent_key {
                let (child_id, child_key) = key_map
                    .get(item.key.as_str())
                    .expect("inserted in pass 1")
                    .clone();
                let (parent_id, _parent_key) = key_map.get(orig_parent.as_str()).cloned().ok_or_else(
                    || {
                        TrackerError::Validation(format!(
                            "imported issue '{}' references missing parent '{}'",
                            item.key, orig_parent
                        ))
                    },
                )?;
                if child_id == parent_id {
                    return Err(TrackerError::Validation(format!(
                        "issue '{child_key}' cannot be its own parent"
                    )));
                }
                if is_ancestor_of(&tx, &child_id, &parent_id)? {
                    return Err(TrackerError::Validation(format!(
                        "setting parent '{orig_parent}' on '{}' would create a parent cycle",
                        item.key
                    )));
                }
                tx.execute(
                    "UPDATE issues SET parent_id = ?1 WHERE id = ?2",
                    params![parent_id, child_id],
                )
                .map_err(storage_err)?;
            }
        }

        // Pass 3: link blockers (enforcing self, ancestor/descendant, and cycle freedom!).
        let now = self.store.clock.now().to_rfc3339();
        for item in &bundle.issues {
            let (issue_id, issue_key) = key_map
                .get(item.key.as_str())
                .expect("inserted in pass 1")
                .clone();
            for orig_blocker in &item.blocked_by {
                let (blocker_id, blocker_key) =
                    key_map.get(orig_blocker.as_str()).cloned().ok_or_else(|| {
                        TrackerError::Validation(format!(
                            "imported issue '{}' references missing blocker '{}'",
                            item.key, orig_blocker
                        ))
                    })?;
                validate_blocker_edge(&tx, &issue_id, &issue_key, &blocker_id, &blocker_key)?;
                tx.execute(
                    "INSERT OR IGNORE INTO issue_blockers (issue_id, blocker_issue_id, created_at)
                     VALUES (?1, ?2, ?3)",
                    params![issue_id, blocker_id, now],
                )
                .map_err(storage_err)?;
            }
        }

        tx.commit().map_err(storage_err)?;
        Ok(bundle.issues.len())
    }

    /// Exports the project's issues to human-readable Markdown (with an embedded lossless
    /// v1 metadata footer so `import_markdown` round-trips all fields cleanly).
    pub fn export_markdown(&self) -> Result<String, TrackerError> {
        let bundle = self.export_json()?;
        let mut out = String::new();
        out.push_str(&format!(
            "# Project {} ({})\n\n",
            bundle.project_id, bundle.prefix
        ));
        out.push_str(&format!(
            "_Exported at {} — {} issue(s)_\n\n",
            bundle.exported_at.to_rfc3339(),
            bundle.issues.len()
        ));

        for issue in &bundle.issues {
            out.push_str(&format!("## {}: {}\n\n", issue.key, issue.title));
            out.push_str(&format!("- Status: `{}`\n", issue.status_key));
            out.push_str(&format!("- Priority: `{}`\n", issue.priority));
            out.push_str(&format!(
                "- Author: `{}` ({})\n",
                issue.author_handle, issue.author_kind
            ));
            if !issue.roles.is_empty() {
                let roles: Vec<&str> = issue.roles.iter().map(|r| r.as_str()).collect();
                out.push_str(&format!("- Roles: {}\n", roles.join(", ")));
            }
            if !issue.labels.is_empty() {
                out.push_str(&format!("- Labels: {}\n", issue.labels.join(", ")));
            }
            if let Some(parent) = &issue.parent_key {
                out.push_str(&format!("- Parent: `{}`\n", parent));
            }
            if !issue.blocked_by.is_empty() {
                let blockers: Vec<&str> = issue.blocked_by.iter().map(|b| b.as_str()).collect();
                out.push_str(&format!("- Blocked-by: {}\n", blockers.join(", ")));
            }
            out.push('\n');
            if !issue.description_md.trim().is_empty() {
                out.push_str(&issue.description_md);
                if !issue.description_md.ends_with('\n') {
                    out.push('\n');
                }
                out.push('\n');
            }
            if !issue.comments.is_empty() {
                out.push_str("### Comments\n\n");
                for c in &issue.comments {
                    let edited_note = if c.edited_by_other {
                        " *(edited by another actor)*"
                    } else {
                        ""
                    };
                    out.push_str(&format!(
                        "#### {} ({}) at {}{}\n\n{}\n\n",
                        c.author_handle,
                        c.author_kind,
                        c.created_at.to_rfc3339(),
                        edited_note,
                        c.body_md
                    ));
                }
            }
            out.push_str("---\n\n");
        }

        let json_payload = serde_json::to_string_pretty(&bundle)
            .map_err(|e| TrackerError::Storage(format!("failed serializing export bundle: {e}")))?;
        // Escape any `-->` sequence inside JSON so the HTML comment stays well-formed.
        let safe_payload = json_payload.replace("-->", "--\\u003e");
        out.push_str(MD_EMBED_START);
        out.push_str(&safe_payload);
        out.push_str(MD_EMBED_END);
        out.push('\n');
        Ok(out)
    }

    /// Imports issues from Markdown produced by [`Self::export_markdown`] or simple
    /// hand-authored Markdown headings (`## KEY: Title`).
    pub fn import_markdown(&self, markdown: &str) -> Result<usize, TrackerError> {
        if let Some(start_idx) = markdown.rfind(MD_EMBED_START) {
            let after_start = &markdown[start_idx + MD_EMBED_START.len()..];
            if let Some(end_idx) = after_start.find(MD_EMBED_END) {
                let raw_json = &after_start[..end_idx];
                let bundle: TrackerExportBundle = serde_json::from_str(raw_json).map_err(|e| {
                    TrackerError::Validation(format!(
                        "invalid embedded export metadata in Markdown: {e}"
                    ))
                })?;
                return self.import_json(&bundle);
            }
        }

        // Fallback parser for simple hand-authored Markdown (`## KEY: Title` sections).
        let now = self.store.clock.now();
        let mut issues = Vec::new();
        let mut current: Option<ExportedIssue> = None;
        let mut body_lines: Vec<String> = Vec::new();
        let mut seq: u64 = 0;

        let flush = |current: &mut Option<ExportedIssue>,
                     body_lines: &mut Vec<String>,
                     out: &mut Vec<ExportedIssue>| {
            if let Some(mut issue) = current.take() {
                issue.description_md = body_lines.join("\n").trim().to_string();
                body_lines.clear();
                out.push(issue);
            }
        };

        for line in markdown.lines() {
            if let Some(heading) = line.strip_prefix("## ") {
                flush(&mut current, &mut body_lines, &mut issues);
                seq += 1;
                let (key_str, title) = match heading.split_once(':') {
                    Some((k, t)) if !k.trim().is_empty() && !t.trim().is_empty() => {
                        (k.trim().to_string(), t.trim().to_string())
                    }
                    _ => (format!("IMP-{seq}"), heading.trim().to_string()),
                };
                let number = key_str
                    .rsplit_once('-')
                    .and_then(|(_, n)| n.parse::<u64>().ok())
                    .unwrap_or(seq);
                current = Some(ExportedIssue {
                    key: IssueRef::new(key_str),
                    number,
                    title,
                    description_md: String::new(),
                    status_key: "todo".to_string(),
                    priority: IssuePriority::None,
                    roles: vec![],
                    role_provenance: BTreeMap::new(),
                    labels: vec![],
                    author_kind: ActorKind::Human,
                    author_handle: "import".to_string(),
                    assignee_kind: None,
                    assignee_handle: None,
                    parent_key: None,
                    blocked_by: vec![],
                    comments: vec![],
                    created_at: now,
                    updated_at: now,
                });
            } else if let Some(ref mut issue) = current {
                if let Some(val) = line.strip_prefix("- Status:") {
                    issue.status_key = val.trim().trim_matches('`').to_string();
                } else if let Some(val) = line.strip_prefix("- Priority:") {
                    if let Ok(p) = val.trim().trim_matches('`').parse::<IssuePriority>() {
                        issue.priority = p;
                    }
                } else if let Some(val) = line.strip_prefix("- Roles:") {
                    for part in val.split(',') {
                        if let Ok(r) = part.trim().trim_matches('`').parse::<WorkflowRole>() {
                            issue.roles.push(r);
                        }
                    }
                } else if let Some(val) = line.strip_prefix("- Labels:") {
                    for part in val.split(',') {
                        let t = part.trim().trim_matches('`');
                        if !t.is_empty() {
                            issue.labels.push(t.to_string());
                        }
                    }
                } else if let Some(val) = line.strip_prefix("- Parent:") {
                    let t = val.trim().trim_matches('`');
                    if !t.is_empty() {
                        issue.parent_key = Some(IssueRef::new(t));
                    }
                } else if let Some(val) = line.strip_prefix("- Blocked-by:") {
                    for part in val.split(',') {
                        let t = part.trim().trim_matches('`');
                        if !t.is_empty() {
                            issue.blocked_by.push(IssueRef::new(t));
                        }
                    }
                } else if line.trim() != "---" {
                    body_lines.push(line.to_string());
                }
            }
        }
        flush(&mut current, &mut body_lines, &mut issues);

        if issues.is_empty() {
            return Err(TrackerError::Validation(
                "no issues found in Markdown input".to_string(),
            ));
        }

        let bundle = TrackerExportBundle {
            schema_version: EXPORT_SCHEMA_VERSION,
            project_id: self.project_id.clone(),
            prefix: "IMP".to_string(),
            exported_at: now,
            issues,
        };
        self.import_json(&bundle)
    }
}

impl Tracker for LocalSqliteTracker {
    fn kind(&self) -> TrackerKind {
        TrackerKind::Local
    }

    fn project_id(&self) -> &str {
        &self.project_id
    }

    fn capabilities(&self) -> TrackerCapabilities {
        TrackerCapabilities {
            native_sub_issues: true,
            native_blocking_edges: true,
            threaded_comments: true,
            custom_status_catalog: true,
            supports_webhooks: false,
            full_text_search: true,
        }
    }

    fn list_statuses(&self) -> TrackerFuture<'_, Vec<IssueStatus>> {
        Box::pin(async move {
            let conn = self.store.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT key, name, category, color, position, is_system
                     FROM issue_statuses
                     ORDER BY position ASC, key ASC",
                )
                .map_err(storage_err)?;
            let rows = stmt
                .query_map([], |row| {
                    let cat_str: String = row.get(2)?;
                    let is_sys: i64 = row.get(5)?;
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        cat_str,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i32>(4)?,
                        is_sys != 0,
                    ))
                })
                .map_err(storage_err)?;

            let mut out = Vec::new();
            for r in rows {
                let (key, name, cat_str, color, position, is_system) = r.map_err(storage_err)?;
                let category = LifecycleCategory::from_str(&cat_str)
                    .map_err(TrackerError::Storage)?;
                out.push(IssueStatus {
                    key,
                    name,
                    category,
                    color,
                    position,
                    is_system,
                });
            }
            Ok(out)
        })
    }

    fn create_issue(&self, input: CreateIssueInput) -> TrackerFuture<'_, Issue> {
        Box::pin(async move {
            if input.title.trim().is_empty() {
                return Err(TrackerError::Validation(
                    "issue title must not be empty".to_string(),
                ));
            }
            let status_key = input
                .status_key
                .unwrap_or_else(|| LifecycleCategory::Unstarted.default_status_key().to_string());

            let mut conn = self.store.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_err)?;

            let lifecycle = fetch_status_category(&tx, &status_key)?;

            let parent_id = if let Some(ref pkey) = input.parent_key {
                let pid = resolve_issue_id(&tx, &self.project_id, pkey)?;
                let parent_depth = hierarchy_depth(&tx, &pid)?;
                let attempted_depth = parent_depth + 1;
                if input.actor.kind == ActorKind::Agent
                    && attempted_depth > MAX_AGENT_HIERARCHY_DEPTH
                {
                    return Err(TrackerError::HierarchyDepthExceeded {
                        attempted_depth,
                        max_depth: MAX_AGENT_HIERARCHY_DEPTH,
                    });
                }
                Some(pid)
            } else {
                None
            };

            let (prefix, number): (String, i64) = tx
                .query_row(
                    "UPDATE local_tracker_projects
                     SET issue_counter = issue_counter + 1
                     WHERE project_id = ?1
                     RETURNING prefix, issue_counter",
                    [&self.project_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(storage_err)?
                .ok_or_else(|| TrackerError::NotFound(format!("project '{}'", self.project_id)))?;

            let issue_key = format!("{prefix}-{number}");
            let issue_id = Uuid::now_v7().to_string();
            let now = self.store.clock.now();
            let now_str = now.to_rfc3339();

            let started_at = (lifecycle == LifecycleCategory::Started).then(|| now_str.clone());
            let completed_at = (lifecycle == LifecycleCategory::Done).then(|| now_str.clone());
            let canceled_at = (lifecycle == LifecycleCategory::Canceled).then(|| now_str.clone());

            tx.execute(
                "INSERT INTO issues (
                    id, project_id, number, issue_key, title, description_md, status_key,
                    priority, author_kind, author_handle, assignee_kind, assignee_handle,
                    parent_id, revision, started_at, completed_at, canceled_at, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 1, ?14, ?15, ?16, ?17, ?17)",
                params![
                    issue_id,
                    self.project_id,
                    number,
                    issue_key,
                    input.title.trim(),
                    input.description_md,
                    status_key,
                    input.priority.as_str(),
                    input.actor.kind.as_str(),
                    input.actor.handle,
                    input.assignee.as_ref().map(|a| a.kind.as_str()),
                    input.assignee.as_ref().map(|a| a.handle.as_str()),
                    parent_id,
                    started_at,
                    completed_at,
                    canceled_at,
                    now_str,
                ],
            )
            .map_err(storage_err)?;

            for role in &input.roles {
                tx.execute(
                    "INSERT OR REPLACE INTO issue_workflow_roles
                        (issue_id, role, set_by_kind, set_by_handle, set_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        issue_id,
                        role.as_str(),
                        input.actor.kind.as_str(),
                        input.actor.handle,
                        now_str
                    ],
                )
                .map_err(storage_err)?;
            }

            for label in &input.labels {
                let trimmed = label.trim();
                if !trimmed.is_empty() {
                    tx.execute(
                        "INSERT OR IGNORE INTO issue_labels (issue_id, label) VALUES (?1, ?2)",
                        params![issue_id, trimmed],
                    )
                    .map_err(storage_err)?;
                }
            }

            emit_event(
                &tx,
                &self.project_id,
                TrackerEventKind::IssueCreated,
                &issue_key,
                json!({
                    "actor_kind": input.actor.kind,
                    "actor_handle": input.actor.handle,
                    "status_key": status_key,
                    "lifecycle": lifecycle,
                }),
                &now_str,
            )?;

            let issue = load_issue_by_id(&tx, &issue_id)?;
            tx.commit().map_err(storage_err)?;
            Ok(issue)
        })
    }

    fn get_issue(&self, key: &IssueRef) -> TrackerFuture<'_, Issue> {
        let key = key.clone();
        Box::pin(async move {
            let conn = self.store.lock_conn()?;
            let id = resolve_issue_id(&conn, &self.project_id, &key)?;
            load_issue_by_id(&conn, &id)
        })
    }

    fn list_issues(&self, filter: IssueFilter) -> TrackerFuture<'_, Vec<Issue>> {
        Box::pin(async move {
            let conn = self.store.lock_conn()?;
            let mut sql = String::from(
                "SELECT i.id
                 FROM issues i
                 JOIN issue_statuses s ON s.key = i.status_key
                 WHERE i.project_id = ?1",
            );
            let mut params_vec: Vec<rusqlite::types::Value> =
                vec![rusqlite::types::Value::Text(self.project_id.clone())];

            if let Some(lifecycle) = filter.lifecycle {
                params_vec.push(rusqlite::types::Value::Text(
                    lifecycle.as_str().to_string(),
                ));
                sql.push_str(&format!(" AND s.category = ?{}", params_vec.len()));
            }
            if let Some(status_key) = filter.status_key {
                params_vec.push(rusqlite::types::Value::Text(status_key));
                sql.push_str(&format!(" AND i.status_key = ?{}", params_vec.len()));
            }
            if let Some(role) = filter.role {
                params_vec.push(rusqlite::types::Value::Text(role.as_str().to_string()));
                sql.push_str(&format!(
                    " AND EXISTS (SELECT 1 FROM issue_workflow_roles r WHERE r.issue_id = i.id AND r.role = ?{})",
                    params_vec.len()
                ));
            }
            if let Some(label) = filter.label {
                params_vec.push(rusqlite::types::Value::Text(label));
                sql.push_str(&format!(
                    " AND EXISTS (SELECT 1 FROM issue_labels l WHERE l.issue_id = i.id AND l.label = ?{})",
                    params_vec.len()
                ));
            }
            if let Some(parent_key) = filter.parent_key {
                params_vec.push(rusqlite::types::Value::Text(parent_key.0));
                sql.push_str(&format!(
                    " AND i.parent_id = (SELECT p.id FROM issues p WHERE p.project_id = i.project_id AND p.issue_key = ?{})",
                    params_vec.len()
                ));
            }
            if filter.only_unblocked {
                sql.push_str(
                    " AND NOT EXISTS (
                        SELECT 1
                        FROM issue_blockers b
                        JOIN issues bi ON bi.id = b.blocker_issue_id
                        JOIN issue_statuses bs ON bs.key = bi.status_key
                        WHERE b.issue_id = i.id
                          AND bs.category IN ('unstarted', 'started')
                    )",
                );
            }
            if let Some(q) = filter.search_query {
                let fts_q = build_safe_fts_query(&q);
                if !fts_q.is_empty() {
                    params_vec.push(rusqlite::types::Value::Text(fts_q));
                    sql.push_str(&format!(
                        " AND i.rowid IN (SELECT rowid FROM issues_fts WHERE issues_fts MATCH ?{})",
                        params_vec.len()
                    ));
                }
            }

            sql.push_str(" ORDER BY i.number ASC");
            if let Some(limit) = filter.limit {
                params_vec.push(rusqlite::types::Value::Integer(limit as i64));
                sql.push_str(&format!(" LIMIT ?{}", params_vec.len()));
            }

            let mut stmt = conn.prepare(&sql).map_err(storage_err)?;
            let ids: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(params_vec.iter()), |row| {
                    row.get(0)
                })
                .map_err(storage_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage_err)?;

            let mut issues = Vec::with_capacity(ids.len());
            for id in ids {
                issues.push(load_issue_by_id(&conn, &id)?);
            }
            Ok(issues)
        })
    }

    fn update_issue(&self, key: &IssueRef, patch: UpdateIssueInput) -> TrackerFuture<'_, Issue> {
        let key = key.clone();
        Box::pin(async move {
            let mut conn = self.store.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_err)?;

            let issue_id = resolve_issue_id(&tx, &self.project_id, &key)?;
            let current = load_issue_by_id(&tx, &issue_id)?;

            if let Some(expected) = patch.expected_revision
                && current.revision != expected
            {
                return Err(TrackerError::Conflict(format!(
                    "issue '{}' revision mismatch: expected {}, found {}",
                    key, expected, current.revision
                )));
            }

            let new_title = match patch.title {
                Some(t) => {
                    let trimmed = t.trim().to_string();
                    if trimmed.is_empty() {
                        return Err(TrackerError::Validation(
                            "issue title must not be empty".to_string(),
                        ));
                    }
                    trimmed
                }
                None => current.title.clone(),
            };
            let new_desc = patch
                .description_md
                .unwrap_or_else(|| current.description_md.clone());
            let new_priority = patch.priority.unwrap_or(current.priority);

            let new_status_key = if let Some(sk) = patch.status_key {
                validate_status_exists(&tx, &sk)?;
                sk
            } else if let Some(target_lifecycle) = patch.lifecycle {
                target_lifecycle.default_status_key().to_string()
            } else {
                current.status_key.clone()
            };
            let new_lifecycle = fetch_status_category(&tx, &new_status_key)?;

            let (new_assignee_kind, new_assignee_handle) = match patch.assignee {
                None => (current.assignee_kind, current.assignee_handle.clone()),
                Some(None) => (None, None),
                Some(Some(actor)) => (Some(actor.kind), Some(actor.handle)),
            };

            let actor_kind = patch
                .actor
                .as_ref()
                .map(|a| a.kind)
                .unwrap_or(ActorKind::Human);

            // Handle reparenting with cycle, depth-cap, and blocks-DAG invariant checks.
            let new_parent_id: Option<String> = match patch.parent_key {
                None => tx
                    .query_row("SELECT parent_id FROM issues WHERE id = ?1", [&issue_id], |r| {
                        r.get(0)
                    })
                    .map_err(storage_err)?,
                Some(None) => None,
                Some(Some(ref new_pkey)) => {
                    let pid = resolve_issue_id(&tx, &self.project_id, new_pkey)?;
                    if pid == issue_id {
                        return Err(TrackerError::Validation(format!(
                            "issue '{key}' cannot be its own parent"
                        )));
                    }
                    if is_ancestor_of(&tx, &issue_id, &pid)? {
                        return Err(TrackerError::Validation(format!(
                            "setting parent '{new_pkey}' on '{key}' would create a parent cycle"
                        )));
                    }
                    let parent_depth = hierarchy_depth(&tx, &pid)?;
                    let subtree_height = max_subtree_height(&tx, &issue_id)?;
                    let attempted_depth = parent_depth + subtree_height;
                    if actor_kind == ActorKind::Agent
                        && attempted_depth > MAX_AGENT_HIERARCHY_DEPTH
                    {
                        return Err(TrackerError::HierarchyDepthExceeded {
                            attempted_depth,
                            max_depth: MAX_AGENT_HIERARCHY_DEPTH,
                        });
                    }
                    // Ensure no existing blocks edge violates ancestor/descendant rule under new parent.
                    validate_reparent_against_blockers(&tx, &issue_id, &pid, &key, new_pkey)?;
                    Some(pid)
                }
            };

            let now_str = self.store.clock.now().to_rfc3339();
            let (started_at, completed_at, canceled_at) = compute_lifecycle_timestamps(
                &current,
                new_lifecycle,
                &now_str,
            );

            tx.execute(
                "UPDATE issues
                 SET title = ?1,
                     description_md = ?2,
                     status_key = ?3,
                     priority = ?4,
                     assignee_kind = ?5,
                     assignee_handle = ?6,
                     parent_id = ?7,
                     revision = revision + 1,
                     started_at = ?8,
                     completed_at = ?9,
                     canceled_at = ?10,
                     updated_at = ?11
                 WHERE id = ?12",
                params![
                    new_title,
                    new_desc,
                    new_status_key,
                    new_priority.as_str(),
                    new_assignee_kind.map(ActorKind::as_str),
                    new_assignee_handle,
                    new_parent_id,
                    started_at,
                    completed_at,
                    canceled_at,
                    now_str,
                    issue_id,
                ],
            )
            .map_err(storage_err)?;

            for label in &patch.add_labels {
                let trimmed = label.trim();
                if !trimmed.is_empty() {
                    tx.execute(
                        "INSERT OR IGNORE INTO issue_labels (issue_id, label) VALUES (?1, ?2)",
                        params![issue_id, trimmed],
                    )
                    .map_err(storage_err)?;
                }
            }
            for label in &patch.remove_labels {
                tx.execute(
                    "DELETE FROM issue_labels WHERE issue_id = ?1 AND label = ?2",
                    params![issue_id, label.trim()],
                )
                .map_err(storage_err)?;
            }

            emit_event(
                &tx,
                &self.project_id,
                TrackerEventKind::IssueUpdated,
                &key.0,
                json!({
                    "status_key": new_status_key,
                    "lifecycle": new_lifecycle,
                }),
                &now_str,
            )?;

            if current.lifecycle != new_lifecycle {
                emit_event(
                    &tx,
                    &self.project_id,
                    TrackerEventKind::LifecycleChanged,
                    &key.0,
                    json!({
                        "from": current.lifecycle,
                        "to": new_lifecycle,
                        "status_key": new_status_key,
                    }),
                    &now_str,
                )?;
                if new_lifecycle.is_terminal() {
                    emit_blocker_resolved_events(&tx, &self.project_id, &issue_id, &key.0, &now_str)?;
                }
            }

            let updated = load_issue_by_id(&tx, &issue_id)?;
            tx.commit().map_err(storage_err)?;
            Ok(updated)
        })
    }

    fn set_workflow_roles(
        &self,
        key: &IssueRef,
        add: &[WorkflowRole],
        remove: &[WorkflowRole],
        actor: &ActorRef,
    ) -> TrackerFuture<'_, Issue> {
        let key = key.clone();
        let add = add.to_vec();
        let remove = remove.to_vec();
        let actor = actor.clone();
        Box::pin(async move {
            let mut conn = self.store.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_err)?;

            let issue_id = resolve_issue_id(&tx, &self.project_id, &key)?;
            let now_str = self.store.clock.now().to_rfc3339();

            for role in &remove {
                tx.execute(
                    "DELETE FROM issue_workflow_roles WHERE issue_id = ?1 AND role = ?2",
                    params![issue_id, role.as_str()],
                )
                .map_err(storage_err)?;
            }

            for role in &add {
                tx.execute(
                    "INSERT OR REPLACE INTO issue_workflow_roles
                        (issue_id, role, set_by_kind, set_by_handle, set_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        issue_id,
                        role.as_str(),
                        actor.kind.as_str(),
                        actor.handle,
                        now_str
                    ],
                )
                .map_err(storage_err)?;
            }

            tx.execute(
                "UPDATE issues SET revision = revision + 1, updated_at = ?1 WHERE id = ?2",
                params![now_str, issue_id],
            )
            .map_err(storage_err)?;

            emit_event(
                &tx,
                &self.project_id,
                TrackerEventKind::WorkflowRolesChanged,
                &key.0,
                json!({
                    "added": add,
                    "removed": remove,
                    "actor_kind": actor.kind,
                    "actor_handle": actor.handle,
                }),
                &now_str,
            )?;

            let updated = load_issue_by_id(&tx, &issue_id)?;
            tx.commit().map_err(storage_err)?;
            Ok(updated)
        })
    }

    fn transition_lifecycle(
        &self,
        key: &IssueRef,
        target: LifecycleCategory,
        actor: &ActorRef,
    ) -> TrackerFuture<'_, Issue> {
        let key = key.clone();
        let actor = actor.clone();
        Box::pin(async move {
            self.update_issue(
                &key,
                UpdateIssueInput {
                    lifecycle: Some(target),
                    actor: Some(actor),
                    ..Default::default()
                },
            )
            .await
        })
    }

    fn list_comments(&self, key: &IssueRef) -> TrackerFuture<'_, Vec<Comment>> {
        let key = key.clone();
        Box::pin(async move {
            let conn = self.store.lock_conn()?;
            let issue_id = resolve_issue_id(&conn, &self.project_id, &key)?;
            load_comments_for_issue(&conn, &issue_id, &key)
        })
    }

    fn post_comment(
        &self,
        key: &IssueRef,
        input: CreateCommentInput,
    ) -> TrackerFuture<'_, Comment> {
        let key = key.clone();
        Box::pin(async move {
            if input.body_md.trim().is_empty() {
                return Err(TrackerError::Validation(
                    "comment body must not be empty".to_string(),
                ));
            }
            let mut conn = self.store.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_err)?;

            let issue_id = resolve_issue_id(&tx, &self.project_id, &key)?;

            if let Some(ref pid) = input.parent_id {
                let exists: Option<String> = tx
                    .query_row(
                        "SELECT id FROM issue_comments WHERE id = ?1 AND issue_id = ?2",
                        params![pid.0, issue_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(storage_err)?;
                if exists.is_none() {
                    return Err(TrackerError::NotFound(format!(
                        "parent comment '{}' not found on issue '{}'",
                        pid, key
                    )));
                }
            }

            let comment_id = Uuid::now_v7().to_string();
            let now = self.store.clock.now();
            let now_str = now.to_rfc3339();

            tx.execute(
                "INSERT INTO issue_comments (
                    id, issue_id, parent_comment_id, author_kind, author_handle,
                    edited_by_handle, edited_by_other, body_md, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, 0, ?6, ?7, ?7)",
                params![
                    comment_id,
                    issue_id,
                    input.parent_id.as_ref().map(|p| p.0.as_str()),
                    input.actor.kind.as_str(),
                    input.actor.handle,
                    input.body_md,
                    now_str,
                ],
            )
            .map_err(storage_err)?;

            tx.execute(
                "UPDATE issues SET updated_at = ?1 WHERE id = ?2",
                params![now_str, issue_id],
            )
            .map_err(storage_err)?;

            emit_event(
                &tx,
                &self.project_id,
                TrackerEventKind::CommentCreated,
                &key.0,
                json!({
                    "comment_id": comment_id,
                    "author_kind": input.actor.kind,
                    "author_handle": input.actor.handle,
                }),
                &now_str,
            )?;

            tx.commit().map_err(storage_err)?;

            Ok(Comment {
                id: CommentId::new(comment_id),
                issue_key: key,
                parent_id: input.parent_id,
                author_kind: input.actor.kind,
                author_handle: input.actor.handle,
                edited_by_handle: None,
                edited_by_other: false,
                body_md: input.body_md,
                created_at: now,
                updated_at: now,
            })
        })
    }

    fn edit_comment(
        &self,
        comment_id: &CommentId,
        input: EditCommentInput,
    ) -> TrackerFuture<'_, Comment> {
        let comment_id = comment_id.clone();
        Box::pin(async move {
            if input.body_md.trim().is_empty() {
                return Err(TrackerError::Validation(
                    "comment body must not be empty".to_string(),
                ));
            }
            let mut conn = self.store.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_err)?;

            struct ExistingCommentRow {
                issue_id: String,
                issue_key: String,
                parent_id: Option<String>,
                author_kind_str: String,
                author_handle: String,
                prev_edited: i64,
                created_str: String,
            }

            let row_opt: Option<ExistingCommentRow> = tx
                .query_row(
                    "SELECT c.issue_id, i.issue_key, c.parent_comment_id, c.author_kind,
                            c.author_handle, c.edited_by_other, c.created_at
                     FROM issue_comments c
                     JOIN issues i ON i.id = c.issue_id
                     WHERE c.id = ?1 AND i.project_id = ?2",
                    params![comment_id.0, self.project_id],
                    |row| {
                        Ok(ExistingCommentRow {
                            issue_id: row.get(0)?,
                            issue_key: row.get(1)?,
                            parent_id: row.get(2)?,
                            author_kind_str: row.get(3)?,
                            author_handle: row.get(4)?,
                            prev_edited: row.get(5)?,
                            created_str: row.get(6)?,
                        })
                    },
                )
                .optional()
                .map_err(storage_err)?;

            let ExistingCommentRow {
                issue_id,
                issue_key,
                parent_id,
                author_kind_str,
                author_handle,
                prev_edited,
                created_str,
            } = row_opt.ok_or_else(|| {
                TrackerError::NotFound(format!("comment '{}'", comment_id))
            })?;

            let author_kind = ActorKind::from_str(&author_kind_str)
                .map_err(TrackerError::Storage)?;
            let edited_by_other =
                (prev_edited != 0) || !same_handle(&author_handle, &input.editor.handle);
            let now = self.store.clock.now();
            let now_str = now.to_rfc3339();

            tx.execute(
                "UPDATE issue_comments
                 SET body_md = ?1,
                     edited_by_handle = ?2,
                     edited_by_other = ?3,
                     updated_at = ?4
                 WHERE id = ?5",
                params![
                    input.body_md,
                    input.editor.handle,
                    i64::from(edited_by_other),
                    now_str,
                    comment_id.0,
                ],
            )
            .map_err(storage_err)?;

            tx.execute(
                "UPDATE issues SET updated_at = ?1 WHERE id = ?2",
                params![now_str, issue_id],
            )
            .map_err(storage_err)?;

            emit_event(
                &tx,
                &self.project_id,
                TrackerEventKind::CommentEdited,
                &issue_key,
                json!({
                    "comment_id": comment_id.0,
                    "editor_handle": input.editor.handle,
                    "edited_by_other": edited_by_other,
                }),
                &now_str,
            )?;

            tx.commit().map_err(storage_err)?;

            Ok(Comment {
                id: comment_id,
                issue_key: IssueRef::new(issue_key),
                parent_id: parent_id.map(CommentId::new),
                author_kind,
                author_handle,
                edited_by_handle: Some(input.editor.handle),
                edited_by_other,
                body_md: input.body_md,
                created_at: parse_ts(&created_str)?,
                updated_at: now,
            })
        })
    }

    fn add_blocker(
        &self,
        issue: &IssueRef,
        blocked_by: &IssueRef,
        actor: &ActorRef,
    ) -> TrackerFuture<'_, ()> {
        let issue = issue.clone();
        let blocked_by = blocked_by.clone();
        let actor = actor.clone();
        Box::pin(async move {
            let mut conn = self.store.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_err)?;

            let issue_id = resolve_issue_id(&tx, &self.project_id, &issue)?;
            let blocker_id = resolve_issue_id(&tx, &self.project_id, &blocked_by)?;

            validate_blocker_edge(&tx, &issue_id, &issue, &blocker_id, &blocked_by)?;

            let now_str = self.store.clock.now().to_rfc3339();
            tx.execute(
                "INSERT OR IGNORE INTO issue_blockers (issue_id, blocker_issue_id, created_at)
                 VALUES (?1, ?2, ?3)",
                params![issue_id, blocker_id, now_str],
            )
            .map_err(storage_err)?;

            tx.execute(
                "UPDATE issues SET revision = revision + 1, updated_at = ?1 WHERE id = ?2",
                params![now_str, issue_id],
            )
            .map_err(storage_err)?;

            emit_event(
                &tx,
                &self.project_id,
                TrackerEventKind::BlockerAdded,
                &issue.0,
                json!({
                    "blocked_by": blocked_by.0,
                    "actor_kind": actor.kind,
                    "actor_handle": actor.handle,
                }),
                &now_str,
            )?;

            tx.commit().map_err(storage_err)?;
            Ok(())
        })
    }

    fn remove_blocker(
        &self,
        issue: &IssueRef,
        blocked_by: &IssueRef,
        actor: &ActorRef,
    ) -> TrackerFuture<'_, ()> {
        let issue = issue.clone();
        let blocked_by = blocked_by.clone();
        let actor = actor.clone();
        Box::pin(async move {
            let mut conn = self.store.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_err)?;

            let issue_id = resolve_issue_id(&tx, &self.project_id, &issue)?;
            let blocker_id = resolve_issue_id(&tx, &self.project_id, &blocked_by)?;
            let now_str = self.store.clock.now().to_rfc3339();

            tx.execute(
                "DELETE FROM issue_blockers WHERE issue_id = ?1 AND blocker_issue_id = ?2",
                params![issue_id, blocker_id],
            )
            .map_err(storage_err)?;

            tx.execute(
                "UPDATE issues SET revision = revision + 1, updated_at = ?1 WHERE id = ?2",
                params![now_str, issue_id],
            )
            .map_err(storage_err)?;

            emit_event(
                &tx,
                &self.project_id,
                TrackerEventKind::BlockerRemoved,
                &issue.0,
                json!({
                    "blocked_by": blocked_by.0,
                    "actor_kind": actor.kind,
                    "actor_handle": actor.handle,
                }),
                &now_str,
            )?;

            tx.commit().map_err(storage_err)?;
            Ok(())
        })
    }

    fn count_open_blockers(&self, issue: &IssueRef) -> TrackerFuture<'_, usize> {
        let issue = issue.clone();
        Box::pin(async move {
            let conn = self.store.lock_conn()?;
            let issue_id = resolve_issue_id(&conn, &self.project_id, &issue)?;
            let count: i64 = conn
                .query_row(
                    "SELECT count(*)
                     FROM issue_blockers b
                     JOIN issues bi ON bi.id = b.blocker_issue_id
                     JOIN issue_statuses bs ON bs.key = bi.status_key
                     WHERE b.issue_id = ?1
                       AND bs.category IN ('unstarted', 'started')",
                    [&issue_id],
                    |row| row.get(0),
                )
                .map_err(storage_err)?;
            Ok(count as usize)
        })
    }

    fn search_issues(&self, query: &str, limit: Option<usize>) -> TrackerFuture<'_, Vec<Issue>> {
        let query = query.to_string();
        Box::pin(async move {
            let fts_query = build_safe_fts_query(&query);
            if fts_query.is_empty() {
                return Ok(Vec::new());
            }
            let conn = self.store.lock_conn()?;
            let cap = limit.unwrap_or(50) as i64;
            let mut stmt = conn
                .prepare(
                    "SELECT i.id
                     FROM issues_fts
                     JOIN issues i ON i.rowid = issues_fts.rowid
                     WHERE i.project_id = ?1
                       AND issues_fts MATCH ?2
                     ORDER BY bm25(issues_fts), i.number DESC
                     LIMIT ?3",
                )
                .map_err(storage_err)?;
            let ids: Vec<String> = stmt
                .query_map(params![self.project_id, fts_query, cap], |row| row.get(0))
                .map_err(storage_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage_err)?;

            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                out.push(load_issue_by_id(&conn, &id)?);
            }
            Ok(out)
        })
    }

    fn poll_events(
        &self,
        cursor: Option<&SyncCursor>,
    ) -> TrackerFuture<'_, (Vec<TrackerEvent>, SyncCursor)> {
        let after_seq: i64 = cursor
            .and_then(|c| c.as_str().parse::<i64>().ok())
            .unwrap_or(0);
        Box::pin(async move {
            let conn = self.store.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT seq, project_id, event_type, issue_key, payload_json, created_at
                     FROM tracker_events
                     WHERE project_id = ?1 AND seq > ?2
                     ORDER BY seq ASC",
                )
                .map_err(storage_err)?;
            let rows = stmt
                .query_map(params![self.project_id, after_seq], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })
                .map_err(storage_err)?;

            let mut events = Vec::new();
            let mut latest_seq = after_seq;
            for r in rows {
                let (seq, project_id, event_type, issue_key, payload_json, created_str) =
                    r.map_err(storage_err)?;
                latest_seq = latest_seq.max(seq);
                let kind: TrackerEventKind =
                    serde_json::from_str(&format!("\"{event_type}\"")).map_err(|e| {
                        TrackerError::Storage(format!("invalid event_type '{event_type}': {e}"))
                    })?;
                let payload: serde_json::Value = serde_json::from_str(&payload_json)
                    .map_err(|e| TrackerError::Storage(format!("invalid event payload: {e}")))?;
                events.push(TrackerEvent {
                    seq: seq as u64,
                    project_id,
                    kind,
                    issue_key: IssueRef::new(issue_key),
                    payload,
                    created_at: parse_ts(&created_str)?,
                });
            }

            Ok((events, SyncCursor::new(latest_seq.to_string())))
        })
    }
}

// ============================================================================
// Internal SQLite Helpers
// ============================================================================

fn storage_err(err: rusqlite::Error) -> TrackerError {
    TrackerError::Storage(err.to_string())
}

fn parse_ts(raw: &str) -> Result<DateTime<Utc>, TrackerError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| TrackerError::Storage(format!("invalid RFC3339 timestamp '{raw}': {e}")))
}

fn normalize_explicit_prefix(raw: &str) -> Result<String, TrackerError> {
    let upper = raw.trim().to_ascii_uppercase();
    if upper.is_empty()
        || upper.len() > 10
        || !upper.as_bytes()[0].is_ascii_alphabetic()
        || !upper.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(TrackerError::Validation(format!(
            "invalid issue prefix '{raw}': must start with an ASCII letter and contain 1-10 ASCII letters/digits"
        )));
    }
    Ok(upper)
}

fn allocate_derived_prefix(tx: &Transaction<'_>, project_id: &str) -> Result<String, TrackerError> {
    let mut base: String = project_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .take(6)
        .collect();
    if base.is_empty() || !base.as_bytes()[0].is_ascii_alphabetic() {
        base = format!("P{base}");
    }
    if base.len() > 6 {
        base.truncate(6);
    }

    for suffix in 0..1000u32 {
        let candidate = if suffix == 0 {
            base.clone()
        } else {
            format!("{base}{suffix}")
        };
        let exists: Option<String> = tx
            .query_row(
                "SELECT project_id FROM local_tracker_projects WHERE prefix = ?1",
                [&candidate],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_err)?;
        if exists.is_none() {
            return Ok(candidate);
        }
    }
    Err(TrackerError::Storage(format!(
        "exhausted derived prefixes for project '{project_id}'"
    )))
}

fn validate_status_exists(conn: &Connection, status_key: &str) -> Result<(), TrackerError> {
    let exists: Option<String> = conn
        .query_row(
            "SELECT key FROM issue_statuses WHERE key = ?1",
            [status_key],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_err)?;
    if exists.is_none() {
        return Err(TrackerError::Validation(format!(
            "unknown issue status '{status_key}'"
        )));
    }
    Ok(())
}

fn fetch_status_category(
    conn: &Connection,
    status_key: &str,
) -> Result<LifecycleCategory, TrackerError> {
    let cat_str: String = conn
        .query_row(
            "SELECT category FROM issue_statuses WHERE key = ?1",
            [status_key],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_err)?
        .ok_or_else(|| TrackerError::Validation(format!("unknown issue status '{status_key}'")))?;
    LifecycleCategory::from_str(&cat_str).map_err(TrackerError::Storage)
}

fn resolve_issue_id(
    conn: &Connection,
    project_id: &str,
    key: &IssueRef,
) -> Result<String, TrackerError> {
    conn.query_row(
        "SELECT id FROM issues WHERE project_id = ?1 AND issue_key = ?2",
        params![project_id, key.as_str()],
        |row| row.get(0),
    )
    .optional()
    .map_err(storage_err)?
    .ok_or_else(|| {
        TrackerError::NotFound(format!("issue '{}' in project '{}'", key, project_id))
    })
}

/// Returns 1-based depth of `issue_id` (root = 1, child = 2, grandchild = 3, ...).
fn hierarchy_depth(conn: &Connection, issue_id: &str) -> Result<usize, TrackerError> {
    let depth: i64 = conn
        .query_row(
            "WITH RECURSIVE anc(id, parent_id, depth) AS (
                SELECT id, parent_id, 1 FROM issues WHERE id = ?1
                UNION ALL
                SELECT p.id, p.parent_id, anc.depth + 1
                FROM issues p
                JOIN anc ON anc.parent_id = p.id
            )
            SELECT MAX(depth) FROM anc",
            [issue_id],
            |row| row.get(0),
        )
        .map_err(storage_err)?;
    Ok(depth as usize)
}

/// Returns 1-based height of the subtree rooted at `issue_id` (leaf = 1, parent of leaf = 2, ...).
fn max_subtree_height(conn: &Connection, issue_id: &str) -> Result<usize, TrackerError> {
    let height: i64 = conn
        .query_row(
            "WITH RECURSIVE sub(id, height) AS (
                SELECT id, 1 FROM issues WHERE id = ?1
                UNION ALL
                SELECT c.id, sub.height + 1
                FROM issues c
                JOIN sub ON c.parent_id = sub.id
            )
            SELECT MAX(height) FROM sub",
            [issue_id],
            |row| row.get(0),
        )
        .map_err(storage_err)?;
    Ok(height as usize)
}

/// Returns true iff `candidate_ancestor_id` is a strict ancestor of `node_id`.
fn is_ancestor_of(
    conn: &Connection,
    candidate_ancestor_id: &str,
    node_id: &str,
) -> Result<bool, TrackerError> {
    let found: i64 = conn
        .query_row(
            "WITH RECURSIVE anc(id) AS (
                SELECT parent_id FROM issues WHERE id = ?1 AND parent_id IS NOT NULL
                UNION ALL
                SELECT p.parent_id FROM issues p JOIN anc ON p.id = anc.id WHERE p.parent_id IS NOT NULL
            )
            SELECT EXISTS(SELECT 1 FROM anc WHERE id = ?2)",
            params![node_id, candidate_ancestor_id],
            |row| row.get(0),
        )
        .map_err(storage_err)?;
    Ok(found != 0)
}

/// Validates that adding `issue_id blocked_by blocker_id` preserves all DAG invariants:
/// no self-edges, no ancestor/descendant edges, and no cycles.
fn validate_blocker_edge(
    conn: &Connection,
    issue_id: &str,
    issue_key: &IssueRef,
    blocker_id: &str,
    blocker_key: &IssueRef,
) -> Result<(), TrackerError> {
    if issue_id == blocker_id {
        return Err(TrackerError::SelfBlock(issue_key.to_string()));
    }

    if is_ancestor_of(conn, issue_id, blocker_id)? || is_ancestor_of(conn, blocker_id, issue_id)? {
        return Err(TrackerError::AncestorDescendantBlock {
            issue: issue_key.to_string(),
            blocker: blocker_key.to_string(),
        });
    }

    // Cycle check: if `issue_id` is already a transitive blocker of `blocker_id`,
    // then making `blocker_id` block `issue_id` closes a directed cycle!
    let creates_cycle: i64 = conn
        .query_row(
            "WITH RECURSIVE reach(id) AS (
                SELECT blocker_issue_id FROM issue_blockers WHERE issue_id = ?1
                UNION
                SELECT b.blocker_issue_id FROM issue_blockers b JOIN reach ON b.issue_id = reach.id
            )
            SELECT EXISTS(SELECT 1 FROM reach WHERE id = ?2)",
            params![blocker_id, issue_id],
            |row| row.get(0),
        )
        .map_err(storage_err)?;

    if creates_cycle != 0 {
        return Err(TrackerError::CycleDetected {
            issue: issue_key.to_string(),
            blocker: blocker_key.to_string(),
        });
    }

    Ok(())
}

fn validate_reparent_against_blockers(
    conn: &Connection,
    subtree_root_id: &str,
    new_parent_id: &str,
    issue_key: &IssueRef,
    parent_key: &IssueRef,
) -> Result<(), TrackerError> {
    let conflict: i64 = conn
        .query_row(
            "WITH RECURSIVE
                sub(id) AS (
                    SELECT id FROM issues WHERE id = ?1
                    UNION ALL
                    SELECT c.id FROM issues c JOIN sub ON c.parent_id = sub.id
                ),
                anc(id) AS (
                    SELECT id FROM issues WHERE id = ?2
                    UNION ALL
                    SELECT p.parent_id FROM issues p JOIN anc ON p.id = anc.id WHERE p.parent_id IS NOT NULL
                )
             SELECT EXISTS(
                 SELECT 1 FROM issue_blockers b
                 WHERE (b.issue_id IN (SELECT id FROM sub) AND b.blocker_issue_id IN (SELECT id FROM anc))
                    OR (b.issue_id IN (SELECT id FROM anc) AND b.blocker_issue_id IN (SELECT id FROM sub))
             )",
            params![subtree_root_id, new_parent_id],
            |row| row.get(0),
        )
        .map_err(storage_err)?;
    if conflict != 0 {
        return Err(TrackerError::AncestorDescendantBlock {
            issue: issue_key.to_string(),
            blocker: parent_key.to_string(),
        });
    }
    Ok(())
}

fn compute_lifecycle_timestamps(
    current: &Issue,
    new_lifecycle: LifecycleCategory,
    now_str: &str,
) -> (Option<String>, Option<String>, Option<String>) {
    let mut started_at = current.started_at.map(|t| t.to_rfc3339());
    let mut completed_at = current.completed_at.map(|t| t.to_rfc3339());
    let mut canceled_at = current.canceled_at.map(|t| t.to_rfc3339());

    match new_lifecycle {
        LifecycleCategory::Unstarted => {
            completed_at = None;
            canceled_at = None;
        }
        LifecycleCategory::Started => {
            if started_at.is_none() {
                started_at = Some(now_str.to_string());
            }
            completed_at = None;
            canceled_at = None;
        }
        LifecycleCategory::Done => {
            if completed_at.is_none() || current.lifecycle != LifecycleCategory::Done {
                completed_at = Some(now_str.to_string());
            }
            canceled_at = None;
        }
        LifecycleCategory::Canceled => {
            if canceled_at.is_none() || current.lifecycle != LifecycleCategory::Canceled {
                canceled_at = Some(now_str.to_string());
            }
            completed_at = None;
        }
    }

    (started_at, completed_at, canceled_at)
}

fn load_issue_by_id(conn: &Connection, issue_id: &str) -> Result<Issue, TrackerError> {
    let row = conn
        .query_row(
            "SELECT i.id, i.project_id, i.number, i.issue_key, i.title, i.description_md,
                    i.status_key, s.category, i.priority, i.author_kind, i.author_handle,
                    i.assignee_kind, i.assignee_handle,
                    (SELECT p.issue_key FROM issues p WHERE p.id = i.parent_id),
                    (SELECT count(*) FROM issues c WHERE c.parent_id = i.id),
                    i.revision, i.started_at, i.completed_at, i.canceled_at,
                    i.created_at, i.updated_at
             FROM issues i
             JOIN issue_statuses s ON s.key = i.status_key
             WHERE i.id = ?1",
            [issue_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, Option<String>>(11)?,
                    r.get::<_, Option<String>>(12)?,
                    r.get::<_, Option<String>>(13)?,
                    r.get::<_, i64>(14)?,
                    r.get::<_, i64>(15)?,
                    r.get::<_, Option<String>>(16)?,
                    r.get::<_, Option<String>>(17)?,
                    r.get::<_, Option<String>>(18)?,
                    r.get::<_, String>(19)?,
                    r.get::<_, String>(20)?,
                ))
            },
        )
        .optional()
        .map_err(storage_err)?
        .ok_or_else(|| TrackerError::NotFound(format!("issue id '{issue_id}'")))?;

    let (
        id,
        project_id,
        number,
        issue_key,
        title,
        description_md,
        status_key,
        cat_str,
        prio_str,
        author_kind_str,
        author_handle,
        assignee_kind_str,
        assignee_handle,
        parent_key,
        sub_issue_count,
        revision,
        started_at,
        completed_at,
        canceled_at,
        created_at,
        updated_at,
    ) = row;

    // Load workflow roles + provenance
    let mut role_stmt = conn
        .prepare(
            "SELECT role, set_by_kind, set_by_handle, set_at
             FROM issue_workflow_roles
             WHERE issue_id = ?1
             ORDER BY role ASC",
        )
        .map_err(storage_err)?;
    let role_rows = role_stmt
        .query_map([&id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(storage_err)?;

    let mut role_set = BTreeSet::new();
    let mut role_provenance = BTreeMap::new();
    for rr in role_rows {
        let (r_str, kind_str, handle, at_str) = rr.map_err(storage_err)?;
        let role = WorkflowRole::from_str(&r_str).map_err(TrackerError::Storage)?;
        let set_by_kind = ActorKind::from_str(&kind_str).map_err(TrackerError::Storage)?;
        role_set.insert(role);
        role_provenance.insert(
            role,
            RoleProvenance {
                role,
                set_by_kind,
                set_by_handle: handle,
                set_at: parse_ts(&at_str)?,
            },
        );
    }

    // Load labels
    let mut label_stmt = conn
        .prepare("SELECT label FROM issue_labels WHERE issue_id = ?1 ORDER BY label ASC")
        .map_err(storage_err)?;
    let labels: Vec<String> = label_stmt
        .query_map([&id], |r| r.get(0))
        .map_err(storage_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_err)?;

    // Load blocked_by & blocks
    let mut blocked_by_stmt = conn
        .prepare(
            "SELECT bi.issue_key
             FROM issue_blockers b
             JOIN issues bi ON bi.id = b.blocker_issue_id
             WHERE b.issue_id = ?1
             ORDER BY bi.number ASC",
        )
        .map_err(storage_err)?;
    let blocked_by: Vec<IssueRef> = blocked_by_stmt
        .query_map([&id], |r| Ok(IssueRef::new(r.get::<_, String>(0)?)))
        .map_err(storage_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_err)?;

    let mut blocks_stmt = conn
        .prepare(
            "SELECT di.issue_key
             FROM issue_blockers b
             JOIN issues di ON di.id = b.issue_id
             WHERE b.blocker_issue_id = ?1
             ORDER BY di.number ASC",
        )
        .map_err(storage_err)?;
    let blocks: Vec<IssueRef> = blocks_stmt
        .query_map([&id], |r| Ok(IssueRef::new(r.get::<_, String>(0)?)))
        .map_err(storage_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_err)?;

    Ok(Issue {
        id,
        project_id,
        key: IssueRef::new(issue_key),
        number: number as u64,
        title,
        description_md,
        status_key,
        lifecycle: LifecycleCategory::from_str(&cat_str).map_err(TrackerError::Storage)?,
        roles: role_set.into_iter().collect(),
        role_provenance,
        labels,
        priority: IssuePriority::from_str(&prio_str).map_err(TrackerError::Storage)?,
        author_kind: ActorKind::from_str(&author_kind_str).map_err(TrackerError::Storage)?,
        author_handle,
        assignee_kind: assignee_kind_str
            .as_deref()
            .map(ActorKind::from_str)
            .transpose()
            .map_err(TrackerError::Storage)?,
        assignee_handle,
        parent_key: parent_key.map(IssueRef::new),
        blocked_by,
        blocks,
        sub_issue_count: sub_issue_count as usize,
        revision: revision as u64,
        started_at: started_at.as_deref().map(parse_ts).transpose()?,
        completed_at: completed_at.as_deref().map(parse_ts).transpose()?,
        canceled_at: canceled_at.as_deref().map(parse_ts).transpose()?,
        created_at: parse_ts(&created_at)?,
        updated_at: parse_ts(&updated_at)?,
    })
}

fn load_comments_for_issue(
    conn: &Connection,
    issue_id: &str,
    issue_key: &IssueRef,
) -> Result<Vec<Comment>, TrackerError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, parent_comment_id, author_kind, author_handle,
                    edited_by_handle, edited_by_other, body_md, created_at, updated_at
             FROM issue_comments
             WHERE issue_id = ?1
             ORDER BY created_at ASC, id ASC",
        )
        .map_err(storage_err)?;
    let rows = stmt
        .query_map([issue_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
            ))
        })
        .map_err(storage_err)?;

    let mut out = Vec::new();
    for row in rows {
        let (
            id,
            parent_id,
            author_kind_str,
            author_handle,
            edited_by_handle,
            edited_by_other,
            body_md,
            created_at,
            updated_at,
        ) = row.map_err(storage_err)?;
        out.push(Comment {
            id: CommentId::new(id),
            issue_key: issue_key.clone(),
            parent_id: parent_id.map(CommentId::new),
            author_kind: ActorKind::from_str(&author_kind_str).map_err(TrackerError::Storage)?,
            author_handle,
            edited_by_handle,
            edited_by_other: edited_by_other != 0,
            body_md,
            created_at: parse_ts(&created_at)?,
            updated_at: parse_ts(&updated_at)?,
        });
    }
    Ok(out)
}

fn emit_event(
    tx: &Transaction<'_>,
    project_id: &str,
    kind: TrackerEventKind,
    issue_key: &str,
    payload: serde_json::Value,
    now_str: &str,
) -> Result<(), TrackerError> {
    let event_type = serde_json::to_string(&kind)
        .map_err(|e| TrackerError::Storage(e.to_string()))?;
    let event_type = event_type.trim_matches('"');
    let payload_str =
        serde_json::to_string(&payload).map_err(|e| TrackerError::Storage(e.to_string()))?;
    tx.execute(
        "INSERT INTO tracker_events (project_id, event_type, issue_key, payload_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![project_id, event_type, issue_key, payload_str, now_str],
    )
    .map_err(storage_err)?;
    Ok(())
}

fn emit_blocker_resolved_events(
    tx: &Transaction<'_>,
    project_id: &str,
    blocker_id: &str,
    blocker_key: &str,
    now_str: &str,
) -> Result<(), TrackerError> {
    let mut stmt = tx
        .prepare(
            "SELECT i.issue_key
             FROM issue_blockers b
             JOIN issues i ON i.id = b.issue_id
             WHERE b.blocker_issue_id = ?1",
        )
        .map_err(storage_err)?;
    let dependents: Vec<String> = stmt
        .query_map([blocker_id], |row| row.get(0))
        .map_err(storage_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_err)?;

    for dependent_key in dependents {
        emit_event(
            tx,
            project_id,
            TrackerEventKind::BlockerResolved,
            &dependent_key,
            json!({ "resolved_blocker": blocker_key }),
            now_str,
        )?;
    }
    Ok(())
}

fn build_safe_fts_query(raw: &str) -> String {
    raw.split_whitespace()
        .filter(|tok| !tok.is_empty())
        .map(|tok| format!("\"{}\"", tok.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}
