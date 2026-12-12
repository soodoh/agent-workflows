use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::GatewayMode;
use crate::routing::ModelTier;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CheckStatus {
    Pass { detail: String },
    Skipped { detail: String },
    Fail { reason: String },
}

impl CheckStatus {
    pub fn is_ok(&self) -> bool {
        !matches!(self, Self::Fail { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteSmokeResult {
    pub route_id: String,
    pub harness: String,
    pub provider: String,
    pub gateway: String,
    pub gateway_mode: GatewayMode,
    pub tier: Option<ModelTier>,
    pub secrets: CheckStatus,
    pub usage: CheckStatus,
    pub gateway_reachability: CheckStatus,
    pub eligible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmokeReport {
    pub checked_at: DateTime<Utc>,
    pub ok: bool,
    pub routes: Vec<RouteSmokeResult>,
    pub errors: Vec<String>,
}
