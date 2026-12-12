use aw_core::config::{ConfigExplainEntry, DaemonConfig, GatewayMode, ResolvedProjectPolicy};
use aw_core::routing::{AttentionItem, DisqualifiedCandidate, ModelTier};
use aw_core::tracker::{
    Comment, CommentId, Issue, IssuePriority, IssueRef, IssueStatus, LifecycleCategory,
    TrackerExportBundle, WorkflowRole,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub config_status: String,
    pub config_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusResponse {
    pub version: String,
    pub api_version: String,
    pub started_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub uptime_seconds: i64,
    pub socket_path: String,
    pub config_etag: String,
    pub config_status: String,
    pub config_error: Option<String>,
    pub project_count: usize,
    pub projects: Vec<String>,
    pub harnesses: Vec<String>,
    pub gateways: Vec<String>,
    pub routes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigGetResponse {
    pub etag: String,
    pub config: DaemonConfig,
    pub config_status: String,
    pub config_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectConfigGetResponse {
    pub project_id: String,
    pub etag: String,
    pub resolved: ResolvedProjectPolicy,
    pub explain: Vec<ConfigExplainEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigReloadResponse {
    pub reloaded: bool,
    pub kept_last_known_good: bool,
    pub etag: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutSecretRequest {
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretMetadataResponse {
    pub name: String,
    pub secret_ref: String,
    pub stored: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretListEntry {
    pub name: String,
    pub secret_ref: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretListResponse {
    pub secrets: Vec<SecretListEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretDeleteResponse {
    pub name: String,
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub code: String,
    pub error: String,
}

// ============================================================================
// Tracker / Issues API DTOs (`/api/v1/projects/{id}/...`)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusListResponse {
    pub statuses: Vec<IssueStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateIssueRequest {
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
    pub assignee_handle: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateIssueRequest {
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
    /// `None` = unchanged, `Some(None)` = unassign, `Some(Some(handle))` = assign.
    #[serde(default)]
    pub assignee_handle: Option<Option<String>>,
    #[serde(default)]
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TriageIssueRequest {
    #[serde(default)]
    pub add_roles: Vec<WorkflowRole>,
    #[serde(default)]
    pub remove_roles: Vec<WorkflowRole>,
    #[serde(default)]
    pub lifecycle: Option<LifecycleCategory>,
    #[serde(default)]
    pub status_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueListResponse {
    pub issues: Vec<Issue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueDetailResponse {
    pub issue: Issue,
    pub comments: Vec<Comment>,
    pub is_spec: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateCommentRequest {
    pub body_md: String,
    #[serde(default)]
    pub parent_id: Option<CommentId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditCommentRequest {
    pub body_md: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentResponse {
    pub comment: Comment,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentListResponse {
    pub comments: Vec<Comment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddBlockerRequest {
    pub blocked_by: IssueRef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackerExportResponse {
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json: Option<TrackerExportBundle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackerImportRequest {
    pub format: String,
    #[serde(default)]
    pub json: Option<TrackerExportBundle>,
    #[serde(default)]
    pub markdown: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackerImportResponse {
    pub imported_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveRouteRequest {
    pub tier: ModelTier,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub route_override: Option<String>,
    #[serde(default)]
    pub deterministic_seed: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRoutePayload {
    pub route_id: String,
    pub harness: String,
    pub provider: String,
    pub gateway: String,
    pub gateway_mode: GatewayMode,
    pub tier: ModelTier,
    pub model: String,
    pub gateway_model: String,
    pub effort: String,
    pub available_models: Vec<String>,
    pub launch_policy: crate::routing::GatewayLaunchPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveRouteResponse {
    pub selected: Option<ResolvedRoutePayload>,
    pub checked_candidates: usize,
    pub eligible_candidates: usize,
    pub disqualifications: Vec<DisqualifiedCandidate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderHealthStatus {
    pub provider: String,
    pub gateway: String,
    pub budgeted: bool,
    pub healthy: bool,
    pub reason: Option<String>,
    pub last_checked_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayHealthStatus {
    pub gateway: String,
    pub mode: GatewayMode,
    pub reachable: Option<bool>,
    pub discovered_models: usize,
    pub error: Option<String>,
    pub last_checked_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingStatusResponse {
    pub checked_at: DateTime<Utc>,
    pub providers: Vec<ProviderHealthStatus>,
    pub gateways: Vec<GatewayHealthStatus>,
    pub budget_paused_providers: Vec<String>,
    pub attention_items: Vec<AttentionItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttentionListResponse {
    pub items: Vec<AttentionItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmokeRequest {
    #[serde(default)]
    pub route: Option<String>,
    #[serde(default)]
    pub tier: Option<ModelTier>,
    #[serde(default)]
    pub project_id: Option<String>,
}
