use std::fmt;
use std::str::FromStr;

use rand::RngExt;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::{DaemonConfig, DaemonProjectConfig, RepoConfig, RouteStrategy, TierModelEntry};

/// Harness-agnostic Model Tier (ADR-0003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    Standard,
    Strong,
}

impl fmt::Display for ModelTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard => f.write_str("standard"),
            Self::Strong => f.write_str("strong"),
        }
    }
}

impl FromStr for ModelTier {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "standard" | "tier:standard" => Ok(Self::Standard),
            "strong" | "tier:strong" | "model:opus" => Ok(Self::Strong),
            other => Err(format!(
                "unknown model tier '{other}' (expected 'standard' or 'strong')"
            )),
        }
    }
}

/// Result of computing the narrowing-only Project Route allowlist against the Daemon catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveEnabledRoutes {
    /// Routes enabled at the Daemon level AND permitted by the Project allowlist.
    pub allowed: Vec<String>,
    /// Routes requested by the Project allowlist that were rejected because they are not
    /// enabled at the Daemon level (Project allowlists are strictly narrowing-only).
    pub disallowed_by_daemon: Vec<String>,
}

/// Computes the effective enabled Routes for an optional Project, strictly enforcing that
/// Project `[routes] enabled` / `[routing] enabled_routes` allowlists can ONLY narrow the
/// Daemon's enabled Routes and can never widen them.
pub fn effective_enabled_routes(
    daemon: &DaemonConfig,
    repo_config: Option<&RepoConfig>,
    daemon_project: Option<&DaemonProjectConfig>,
) -> EffectiveEnabledRoutes {
    let daemon_enabled: Vec<String> = if !daemon.routing.enabled_routes.is_empty() {
        daemon.routing.enabled_routes.clone()
    } else {
        daemon.routes.keys().cloned().collect()
    };

    // Determine effective Project allowlist using precedence:
    // daemon [projects.<id>] > repo config > daemon [defaults]
    let project_allowlist: Option<&[String]> = daemon_project
        .and_then(|p| {
            p.routes
                .enabled
                .as_deref()
                .or(p.routing.enabled_routes.as_deref())
        })
        .or_else(|| {
            repo_config.and_then(|r| {
                r.routes
                    .enabled
                    .as_deref()
                    .or(r.routing.enabled_routes.as_deref())
            })
        })
        .or_else(|| {
            daemon
                .defaults
                .routes
                .enabled
                .as_deref()
                .or(daemon.defaults.routing.enabled_routes.as_deref())
        });

    let Some(allowlist) = project_allowlist else {
        return EffectiveEnabledRoutes {
            allowed: daemon_enabled,
            disallowed_by_daemon: Vec::new(),
        };
    };

    let mut allowed = Vec::new();
    let mut disallowed_by_daemon = Vec::new();

    for route_id in allowlist {
        if daemon_enabled.iter().any(|d| d == route_id) {
            if !allowed.contains(route_id) {
                allowed.push(route_id.clone());
            }
        } else if !disallowed_by_daemon.contains(route_id) {
            disallowed_by_daemon.push(route_id.clone());
        }
    }

    EffectiveEnabledRoutes {
        allowed,
        disallowed_by_daemon,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisqualificationKind {
    AllowlistExcluded,
    BudgetCap,
    GatewayUnreachable,
    ModelNotServed,
    SecretUnavailable,
    NativeAuthUnavailable,
    InvalidConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisqualifiedCandidate {
    pub route_id: String,
    pub provider: String,
    pub gateway: String,
    pub model: String,
    pub kind: DisqualificationKind,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteCandidateInput {
    pub route_id: String,
    pub harness: String,
    pub provider: String,
    pub gateway: String,
    pub tier: ModelTier,
    pub model: String,
    pub gateway_model: String,
    pub effort: String,
    pub available_models: Vec<String>,
    pub priority: u32,
}

pub type ResolvedCandidate = RouteCandidateInput;

/// Expands a Route's tier entries for the requested `ModelTier`.
pub fn tier_entries_for(
    route: &crate::config::RouteConfig,
    tier: ModelTier,
) -> &[TierModelEntry] {
    match tier {
        ModelTier::Standard => &route.tiers.standard,
        ModelTier::Strong => &route.tiers.strong,
    }
}

/// Selects one eligible candidate according to `RouteStrategy`:
/// - `RouteStrategy::Uniform` (default): uniform random selection across all eligible candidates
///   (uses `seed % len` when an explicit test seed is provided, or OS-seeded RNG otherwise).
/// - `RouteStrategy::Priority`: lowest numeric `priority` wins (preserving candidate slice order
///   for ties).
pub fn select_candidate(
    eligible: &[RouteCandidateInput],
    strategy: RouteStrategy,
    deterministic_seed: Option<u64>,
) -> Option<&RouteCandidateInput> {
    if eligible.is_empty() {
        return None;
    }

    match strategy {
        RouteStrategy::Priority => eligible.iter().min_by_key(|c| c.priority),
        RouteStrategy::Uniform => {
            let idx = if let Some(seed) = deterministic_seed {
                (seed as usize) % eligible.len()
            } else {
                let mut rng = rand::rng();
                rng.random_range(0..eligible.len())
            };
            eligible.get(idx)
        }
    }
}
