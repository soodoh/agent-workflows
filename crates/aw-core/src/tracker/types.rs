use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum hierarchy depth permitted for agent-created or agent-reparented sub-issues
/// (root = depth 1, direct child = depth 2; grandchildren at depth >= 3 are rejected for agents).
pub const MAX_AGENT_HIERARCHY_DEPTH: usize = 2;

/// Four canonical lifecycle categories shared across all Tracker backends (ADR-0010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleCategory {
    Unstarted,
    Started,
    Done,
    Canceled,
}

impl LifecycleCategory {
    pub const ALL: [Self; 4] = [Self::Unstarted, Self::Started, Self::Done, Self::Canceled];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unstarted => "unstarted",
            Self::Started => "started",
            Self::Done => "done",
            Self::Canceled => "canceled",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Canceled)
    }

    pub const fn default_status_key(self) -> &'static str {
        match self {
            Self::Unstarted => "todo",
            Self::Started => "in_progress",
            Self::Done => "done",
            Self::Canceled => "canceled",
        }
    }
}

impl fmt::Display for LifecycleCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LifecycleCategory {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "unstarted" => Ok(Self::Unstarted),
            "started" => Ok(Self::Started),
            "done" => Ok(Self::Done),
            "canceled" | "cancelled" => Ok(Self::Canceled),
            other => Err(format!(
                "invalid lifecycle category '{other}'; expected one of: unstarted, started, done, canceled"
            )),
        }
    }
}

/// Seven orthogonal canonical Workflow Roles overlaid on LifecycleCategory (GLOSSARY.md, ADR-0010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowRole {
    NeedsTriage,
    NeedsInfo,
    ReadyForAgent,
    ReadyForHuman,
    AgentWorking,
    AgentWaiting,
    Wontfix,
}

impl WorkflowRole {
    pub const ALL: [Self; 7] = [
        Self::NeedsTriage,
        Self::NeedsInfo,
        Self::ReadyForAgent,
        Self::ReadyForHuman,
        Self::AgentWorking,
        Self::AgentWaiting,
        Self::Wontfix,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NeedsTriage => "needs-triage",
            Self::NeedsInfo => "needs-info",
            Self::ReadyForAgent => "ready-for-agent",
            Self::ReadyForHuman => "ready-for-human",
            Self::AgentWorking => "agent-working",
            Self::AgentWaiting => "agent-waiting",
            Self::Wontfix => "wontfix",
        }
    }
}

impl fmt::Display for WorkflowRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WorkflowRole {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "needs-triage" | "needs_triage" => Ok(Self::NeedsTriage),
            "needs-info" | "needs_info" => Ok(Self::NeedsInfo),
            "ready-for-agent" | "ready_for_agent" => Ok(Self::ReadyForAgent),
            "ready-for-human" | "ready_for_human" => Ok(Self::ReadyForHuman),
            "agent-working" | "agent_working" => Ok(Self::AgentWorking),
            "agent-waiting" | "agent_waiting" => Ok(Self::AgentWaiting),
            "wontfix" => Ok(Self::Wontfix),
            other => Err(format!(
                "invalid workflow role '{other}'; expected one of: needs-triage, needs-info, ready-for-agent, ready-for-human, agent-working, agent-waiting, wontfix"
            )),
        }
    }
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum IssuePriority {
    #[default]
    None,
    Low,
    Medium,
    High,
    Urgent,
}

impl IssuePriority {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }
}

impl fmt::Display for IssuePriority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for IssuePriority {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "urgent" => Ok(Self::Urgent),
            other => Err(format!(
                "invalid priority '{other}'; expected one of: none, low, medium, high, urgent"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    Human,
    Agent,
    System,
}

impl ActorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Agent => "agent",
            Self::System => "system",
        }
    }
}

impl fmt::Display for ActorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ActorKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "human" => Ok(Self::Human),
            "agent" => Ok(Self::Agent),
            "system" => Ok(Self::System),
            other => Err(format!(
                "invalid actor kind '{other}'; expected one of: human, agent, system"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ActorRef {
    pub kind: ActorKind,
    pub handle: String,
}

impl ActorRef {
    pub fn human(handle: impl Into<String>) -> Self {
        Self {
            kind: ActorKind::Human,
            handle: handle.into(),
        }
    }

    pub fn agent(handle: impl Into<String>) -> Self {
        Self {
            kind: ActorKind::Agent,
            handle: handle.into(),
        }
    }

    pub fn system(handle: impl Into<String>) -> Self {
        Self {
            kind: ActorKind::System,
            handle: handle.into(),
        }
    }
}

/// Immutable tracker-specific issue reference (e.g. `PROJ-42`, `#42`, `ENG-42`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct IssueRef(pub String);

impl IssueRef {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for IssueRef {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for IssueRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for IssueRef {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for IssueRef {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct CommentId(pub String);

impl CommentId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct SyncCursor(pub String);

impl SyncCursor {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SyncCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrackerCapabilities {
    pub native_sub_issues: bool,
    pub native_blocking_edges: bool,
    pub threaded_comments: bool,
    pub custom_status_catalog: bool,
    pub supports_webhooks: bool,
    pub full_text_search: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IssueStatus {
    pub key: String,
    pub name: String,
    pub category: LifecycleCategory,
    pub color: Option<String>,
    pub position: i32,
    pub is_system: bool,
}

/// Records which actor last applied a given [`WorkflowRole`] on an issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleProvenance {
    pub role: WorkflowRole,
    pub set_by_kind: ActorKind,
    pub set_by_handle: String,
    pub set_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub id: String,
    pub project_id: String,
    pub key: IssueRef,
    pub number: u64,
    pub title: String,
    pub description_md: String,
    pub status_key: String,
    pub lifecycle: LifecycleCategory,
    pub roles: Vec<WorkflowRole>,
    pub role_provenance: BTreeMap<WorkflowRole, RoleProvenance>,
    pub labels: Vec<String>,
    pub priority: IssuePriority,
    pub author_kind: ActorKind,
    pub author_handle: String,
    pub assignee_kind: Option<ActorKind>,
    pub assignee_handle: Option<String>,
    pub parent_key: Option<IssueRef>,
    pub blocked_by: Vec<IssueRef>,
    pub blocks: Vec<IssueRef>,
    pub sub_issue_count: usize,
    pub revision: u64,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub canceled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Issue {
    pub fn has_role(&self, role: WorkflowRole) -> bool {
        self.roles.contains(&role)
    }

    pub fn is_spec(&self) -> bool {
        crate::tracker::is_spec_issue(&self.description_md, &self.labels)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: CommentId,
    pub issue_key: IssueRef,
    pub parent_id: Option<CommentId>,
    pub author_kind: ActorKind,
    pub author_handle: String,
    pub edited_by_handle: Option<String>,
    pub edited_by_other: bool,
    pub body_md: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateIssueInput {
    pub title: String,
    #[serde(default)]
    pub description_md: String,
    #[serde(default)]
    pub status_key: Option<String>,
    #[serde(default)]
    pub priority: IssuePriority,
    #[serde(default)]
    pub roles: Vec<WorkflowRole>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub parent_key: Option<IssueRef>,
    #[serde(default)]
    pub assignee: Option<ActorRef>,
    pub actor: ActorRef,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct UpdateIssueInput {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description_md: Option<String>,
    #[serde(default)]
    pub status_key: Option<String>,
    #[serde(default)]
    pub lifecycle: Option<LifecycleCategory>,
    #[serde(default)]
    pub priority: Option<IssuePriority>,
    #[serde(default)]
    pub add_labels: Vec<String>,
    #[serde(default)]
    pub remove_labels: Vec<String>,
    /// `None` = unchanged, `Some(None)` = clear parent, `Some(Some(key))` = set parent.
    #[serde(default)]
    pub parent_key: Option<Option<IssueRef>>,
    /// `None` = unchanged, `Some(None)` = unassign, `Some(Some(actor))` = assign.
    #[serde(default)]
    pub assignee: Option<Option<ActorRef>>,
    #[serde(default)]
    pub expected_revision: Option<u64>,
    pub actor: Option<ActorRef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct IssueFilter {
    #[serde(default)]
    pub lifecycle: Option<LifecycleCategory>,
    #[serde(default)]
    pub status_key: Option<String>,
    #[serde(default)]
    pub role: Option<WorkflowRole>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub parent_key: Option<IssueRef>,
    #[serde(default)]
    pub only_unblocked: bool,
    #[serde(default)]
    pub search_query: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateCommentInput {
    pub body_md: String,
    #[serde(default)]
    pub parent_id: Option<CommentId>,
    pub actor: ActorRef,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EditCommentInput {
    pub body_md: String,
    pub editor: ActorRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackerEventKind {
    IssueCreated,
    IssueUpdated,
    WorkflowRolesChanged,
    LifecycleChanged,
    CommentCreated,
    CommentEdited,
    BlockerAdded,
    BlockerRemoved,
    BlockerResolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerEvent {
    pub seq: u64,
    pub project_id: String,
    pub kind: TrackerEventKind,
    pub issue_key: IssueRef,
    pub payload: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerExportBundle {
    pub schema_version: u32,
    pub project_id: String,
    pub prefix: String,
    pub exported_at: DateTime<Utc>,
    pub issues: Vec<ExportedIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedIssue {
    pub key: IssueRef,
    pub number: u64,
    pub title: String,
    pub description_md: String,
    pub status_key: String,
    pub priority: IssuePriority,
    pub roles: Vec<WorkflowRole>,
    #[serde(default)]
    pub role_provenance: BTreeMap<WorkflowRole, RoleProvenance>,
    pub labels: Vec<String>,
    pub author_kind: ActorKind,
    pub author_handle: String,
    pub assignee_kind: Option<ActorKind>,
    pub assignee_handle: Option<String>,
    pub parent_key: Option<IssueRef>,
    pub blocked_by: Vec<IssueRef>,
    pub comments: Vec<Comment>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Error)]
pub enum TrackerError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("validation error: {0}")]
    Validation(String),
    #[error("optimistic concurrency conflict: {0}")]
    Conflict(String),
    #[error("issue '{0}' cannot block itself")]
    SelfBlock(String),
    #[error("blocking edge '{blocker}' -> '{issue}' would create a cycle in the blocks DAG")]
    CycleDetected { issue: String, blocker: String },
    #[error("blocking edge '{blocker}' -> '{issue}' is forbidden between ancestor and descendant issues")]
    AncestorDescendantBlock { issue: String, blocker: String },
    #[error(
        "agent sub-issue hierarchy depth {attempted_depth} exceeds maximum allowed depth {max_depth}"
    )]
    HierarchyDepthExceeded {
        attempted_depth: usize,
        max_depth: usize,
    },
    #[error("tracker does not support capability: {0}")]
    UnsupportedCapability(String),
    #[error("tracker storage error: {0}")]
    Storage(String),
    #[error("external tracker error: {0}")]
    External(String),
}
