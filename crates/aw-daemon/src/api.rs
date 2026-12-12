use aw_core::config::{ConfigExplainEntry, DaemonConfig, GatewayMode, ResolvedProjectPolicy};
use aw_core::routing::{AttentionItem, DisqualifiedCandidate, ModelTier};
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
