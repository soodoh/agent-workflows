use aw_core::config::{ConfigExplainEntry, DaemonConfig, ResolvedProjectPolicy};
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
