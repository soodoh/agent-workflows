use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::secrets::SecretRef;

pub const CONFIG_SCHEMA_VERSION: u32 = 1;

pub const DEFAULT_PROTECTED_PATHS: &[&str] = &[
    ".github/**",
    "CODEOWNERS",
    ".agent-workflows/**",
    ".claude/**",
    ".codex/**",
    ".pi/**",
    ".agents/**",
];

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    ReadFile {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse TOML config: {0}")]
    ParseToml(#[from] toml::de::Error),
    #[error("unsupported config schema version {found}; expected schema = {expected}")]
    UnsupportedSchema { found: u32, expected: u32 },
    #[error("config validation failed: {0}")]
    Validation(String),
    #[error("failed to serialize JSON schema: {0}")]
    SchemaJson(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConfigLayerKind {
    Daemon,
    Client,
    Repo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutomationMode {
    Auto,
    Confirm,
    Manual,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutomationPreset {
    Autonomous,
    Assisted,
    Supervised,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MergePolicy {
    Auto,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GatewayMode {
    Proxy,
    DirectApi,
    NativeAuth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RouteStrategy {
    #[default]
    Uniform,
    Priority,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackerKind {
    Local,
    Github,
    Linear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKind {
    Local,
    Github,
}

// ============================================================================
// Layer 1: Client Config (`client.toml`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    pub schema: u32,
    #[serde(default)]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub profiles: BTreeMap<String, DaemonProfile>,
    #[serde(default)]
    pub tui: TuiPreferences,
}

impl ClientConfig {
    pub fn from_toml_str(raw: &str) -> Result<Self, ConfigError> {
        let cfg: Self = toml::from_str(raw)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::ReadFile {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_toml_str(&raw)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.schema != CONFIG_SCHEMA_VERSION {
            return Err(ConfigError::UnsupportedSchema {
                found: self.schema,
                expected: CONFIG_SCHEMA_VERSION,
            });
        }
        if let Some(default) = &self.default_profile
            && !self.profiles.contains_key(default)
        {
            return Err(ConfigError::Validation(format!(
                "default_profile '{default}' does not exist in [profiles]"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DaemonProfile {
    /// UDS path (`unix:///path/to/daemon.sock` or `/path/to/daemon.sock`) or remote HTTPS URL.
    pub endpoint: String,
    #[serde(default)]
    pub auth_token: Option<SecretRef>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TuiPreferences {
    #[serde(default)]
    pub theme: Option<String>,
    #[serde(default)]
    pub no_color: Option<bool>,
    #[serde(default)]
    pub nerd_fonts: Option<bool>,
}

// ============================================================================
// Layer 2: Daemon Config (`daemon.toml`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DaemonConfig {
    pub schema: u32,
    #[serde(default)]
    pub daemon: DaemonSettings,
    #[serde(default)]
    pub harnesses: BTreeMap<String, HarnessConfig>,
    #[serde(default)]
    pub gateways: BTreeMap<String, GatewayConfig>,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
    #[serde(default)]
    pub routes: BTreeMap<String, RouteConfig>,
    #[serde(default)]
    pub routing: RoutingConfig,
    #[serde(default)]
    pub secrets: SecretsSettings,
    #[serde(default)]
    pub retro: DaemonRetroConfig,
    #[serde(default)]
    pub defaults: PolicyLayer,
    #[serde(default)]
    pub projects: BTreeMap<String, DaemonProjectConfig>,
}

impl DaemonConfig {
    pub fn from_toml_str(raw: &str) -> Result<Self, ConfigError> {
        let cfg: Self = toml::from_str(raw)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::ReadFile {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_toml_str(&raw)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.schema != CONFIG_SCHEMA_VERSION {
            return Err(ConfigError::UnsupportedSchema {
                found: self.schema,
                expected: CONFIG_SCHEMA_VERSION,
            });
        }

        for (name, gw) in &self.gateways {
            if gw.mode == GatewayMode::NativeAuth
                && (gw.base_url.is_some() || gw.api_key.is_some())
            {
                return Err(ConfigError::Validation(format!(
                    "native_auth gateway '{name}' must not configure base_url or api_key overrides"
                )));
            }
        }

        for (name, provider) in &self.providers {
            if !self.gateways.contains_key(&provider.gateway) {
                return Err(ConfigError::Validation(format!(
                    "provider '{name}' references unknown gateway '{}'",
                    provider.gateway
                )));
            }
            if let Some(pct) = provider.max_percent
                && !(0.0..=100.0).contains(&pct)
            {
                return Err(ConfigError::Validation(format!(
                    "provider '{name}' max_percent must be between 0 and 100"
                )));
            }
            if let Some(usd) = provider.max_usd
                && usd < 0.0
            {
                return Err(ConfigError::Validation(format!(
                    "provider '{name}' max_usd must be non-negative"
                )));
            }
        }

        for (name, route) in &self.routes {
            if !self.harnesses.contains_key(&route.harness) {
                return Err(ConfigError::Validation(format!(
                    "route '{name}' references unknown harness '{}'",
                    route.harness
                )));
            }
            if !self.providers.contains_key(&route.provider) {
                return Err(ConfigError::Validation(format!(
                    "route '{name}' references unknown provider '{}'",
                    route.provider
                )));
            }
            if !self.gateways.contains_key(&route.gateway) {
                return Err(ConfigError::Validation(format!(
                    "route '{name}' references unknown gateway '{}'",
                    route.gateway
                )));
            }
        }

        for enabled in &self.routing.enabled_routes {
            if !self.routes.contains_key(enabled) {
                return Err(ConfigError::Validation(format!(
                    "routing.enabled_routes references unknown route '{enabled}'"
                )));
            }
        }

        // Validate effective defaults policy invariant (merge_policy = auto => review = auto)
        crate::config::merge::resolve_project_policy(None, &self.defaults, None, None, None, None)?;

        // Validate each registered project's daemon-side policy layer
        for (project_id, proj) in &self.projects {
            let proj_layer = proj.to_policy_layer();
            crate::config::merge::resolve_project_policy(
                Some(project_id),
                &self.defaults,
                None,
                Some(&proj_layer),
                None,
                None,
            )?;
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DaemonSettings {
    #[serde(default)]
    pub socket_path: Option<PathBuf>,
    #[serde(default)]
    pub data_dir: Option<PathBuf>,
    #[serde(default)]
    pub listen_tcp: Option<String>,
    #[serde(default)]
    pub shutdown_grace_seconds: Option<u64>,
    #[serde(default)]
    pub global_concurrency_cap: Option<u32>,
    #[serde(default)]
    pub operators: Vec<OperatorTokenConfig>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OperatorTokenConfig {
    pub name: String,
    /// Lowercase hex SHA-256 hash of the Operator Bearer token (never raw plaintext).
    pub token_sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretsSettings {
    #[serde(default)]
    pub fallback_file: Option<PathBuf>,
    #[serde(default)]
    pub disable_os_keychain: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DaemonRetroConfig {
    /// Daemon-only opt-in retro automation target (never configurable in repo config).
    #[serde(default)]
    pub automation_target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HarnessConfig {
    /// Host-only executable path or command name; remote API cannot create or mutate this.
    pub binary: String,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GatewayConfig {
    pub mode: GatewayMode,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<SecretRef>,
    #[serde(default)]
    pub status_url: Option<String>,
    #[serde(default)]
    pub status_api_key: Option<SecretRef>,
    /// Host-only path to an `ai-usage` JSON snapshot file; remote API cannot mutate this.
    #[serde(default)]
    pub status_file: Option<PathBuf>,
    /// Host-only command emitting an `ai-usage` JSON snapshot on stdout; remote API cannot mutate this.
    #[serde(default)]
    pub status_command: Option<String>,
    #[serde(default)]
    pub models_path: Option<String>,
    /// Optional CLI args passed to the Harness binary to verify `native_auth` status.
    #[serde(default)]
    pub auth_check_args: Option<Vec<String>>,
    /// Host-only path to a local auth credential file verified for `native_auth`; remote API cannot mutate this.
    #[serde(default)]
    pub auth_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub gateway: String,
    #[serde(default)]
    pub max_percent: Option<f64>,
    #[serde(default)]
    pub max_usd: Option<f64>,
    #[serde(default)]
    pub max_usage_age_seconds: Option<u64>,
    #[serde(default)]
    pub status_url: Option<String>,
    #[serde(default)]
    pub status_api_key: Option<SecretRef>,
    /// Host-only path to an `ai-usage` JSON snapshot file; remote API cannot mutate this.
    #[serde(default)]
    pub status_file: Option<PathBuf>,
    /// Host-only command emitting an `ai-usage` JSON snapshot on stdout; remote API cannot mutate this.
    #[serde(default)]
    pub status_command: Option<String>,
    /// Optional provider ID inside `ai-usage` snapshots when different from the TOML key.
    #[serde(default)]
    pub usage_provider_id: Option<String>,
}

impl ProviderConfig {
    pub fn is_budgeted(&self) -> bool {
        self.max_percent.is_some() || self.max_usd.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    pub harness: String,
    pub provider: String,
    pub gateway: String,
    #[serde(default)]
    pub available_models: Vec<String>,
    #[serde(default)]
    pub tiers: RouteTiers,
    #[serde(default)]
    pub priority: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteTiers {
    #[serde(default)]
    pub standard: Vec<TierModelEntry>,
    #[serde(default)]
    pub strong: Vec<TierModelEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TierModelEntry {
    pub model: String,
    #[serde(default)]
    pub gateway_model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutingConfig {
    #[serde(default)]
    pub default_gateway: Option<String>,
    #[serde(default)]
    pub enabled_routes: Vec<String>,
    #[serde(default)]
    pub strategy: RouteStrategy,
    #[serde(default)]
    pub max_usage_age_seconds: Option<u64>,
    #[serde(default)]
    pub poll_interval_seconds: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DaemonProjectConfig {
    pub path: PathBuf,
    #[serde(default)]
    pub tracker: Option<TrackerConfig>,
    #[serde(default)]
    pub forge: Option<ForgeConfig>,
    #[serde(default)]
    pub preset: Option<AutomationPreset>,
    #[serde(default)]
    pub stages: StagePoliciesLayer,
    #[serde(default)]
    pub merge_policy: Option<MergePolicy>,
    #[serde(default)]
    pub protected_paths: ProtectedPathsLayer,
    #[serde(default)]
    pub verification: VerificationLayer,
    #[serde(default)]
    pub trusted_operators: Option<Vec<String>>,
    #[serde(default)]
    pub concurrency: ConcurrencyLayer,
    #[serde(default)]
    pub budgets: AttemptBudgetsLayer,
    #[serde(default)]
    pub routing: ProjectRoutingLayer,
    #[serde(default)]
    pub routes: ProjectRoutesLayer,
}

impl DaemonProjectConfig {
    pub fn to_policy_layer(&self) -> PolicyLayer {
        PolicyLayer {
            preset: self.preset,
            stages: self.stages.clone(),
            merge_policy: self.merge_policy,
            protected_paths: self.protected_paths.clone(),
            verification: self.verification.clone(),
            trusted_operators: self.trusted_operators.clone(),
            concurrency: self.concurrency.clone(),
            budgets: self.budgets.clone(),
            routing: self.routing.clone(),
            routes: self.routes.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackerConfig {
    pub kind: TrackerKind,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub team: Option<String>,
    #[serde(default)]
    pub scope_label: Option<String>,
    #[serde(default)]
    pub auto_provision_labels: Option<bool>,
    #[serde(default)]
    pub token: Option<SecretRef>,
    #[serde(default)]
    pub role_map: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForgeConfig {
    pub kind: ForgeKind,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub push_on_merge: Option<bool>,
    #[serde(default)]
    pub token: Option<SecretRef>,
    #[serde(default)]
    pub app_id: Option<u64>,
    #[serde(default)]
    pub app_private_key: Option<SecretRef>,
}

// ============================================================================
// Layer 3: Repo Policy Config (`.agent-workflows/config.toml`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepoConfig {
    pub schema: u32,
    #[serde(default)]
    pub preset: Option<AutomationPreset>,
    #[serde(default)]
    pub stages: StagePoliciesLayer,
    #[serde(default)]
    pub merge_policy: Option<MergePolicy>,
    #[serde(default)]
    pub protected_paths: ProtectedPathsLayer,
    #[serde(default)]
    pub verification: VerificationLayer,
    #[serde(default)]
    pub trusted_operators: Option<Vec<String>>,
    #[serde(default)]
    pub concurrency: ConcurrencyLayer,
    #[serde(default)]
    pub budgets: AttemptBudgetsLayer,
    #[serde(default)]
    pub routing: ProjectRoutingLayer,
    #[serde(default)]
    pub routes: ProjectRoutesLayer,
}

impl RepoConfig {
    pub fn from_toml_str(raw: &str) -> Result<Self, ConfigError> {
        let cfg: Self = toml::from_str(raw)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::ReadFile {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_toml_str(&raw)
    }

    /// Loads `.agent-workflows/config.toml` strictly from a trusted git ref
    /// (e.g. `HEAD`, `main`, or `origin/main`) via `git show <ref>:.agent-workflows/config.toml`
    /// so untrusted PR/Change heads can never inject policy changes (ADR-0008).
    /// Returns `Ok(None)` if the file does not exist on that git ref.
    pub fn from_trusted_git_ref(
        repo_dir: &Path,
        git_ref: &str,
    ) -> Result<Option<Self>, ConfigError> {
        let spec = format!("{git_ref}:{}", crate::config::REPO_CONFIG_REL_PATH);
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(repo_dir)
            .args(["show", &spec])
            .output()
            .map_err(|source| ConfigError::ReadFile {
                path: format!("git:{spec}"),
                source,
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("does not exist") || stderr.contains("exists on disk, but not in") {
                return Ok(None);
            }
            return Err(ConfigError::Validation(format!(
                "failed reading trusted base repo config '{spec}': {}",
                stderr.trim()
            )));
        }
        let raw = String::from_utf8(output.stdout).map_err(|e| {
            ConfigError::Validation(format!("repo config '{spec}' is not valid UTF-8: {e}"))
        })?;
        Ok(Some(Self::from_toml_str(&raw)?))
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.schema != CONFIG_SCHEMA_VERSION {
            return Err(ConfigError::UnsupportedSchema {
                found: self.schema,
                expected: CONFIG_SCHEMA_VERSION,
            });
        }
        Ok(())
    }

    pub fn to_policy_layer(&self) -> PolicyLayer {
        PolicyLayer {
            preset: self.preset,
            stages: self.stages.clone(),
            merge_policy: self.merge_policy,
            protected_paths: self.protected_paths.clone(),
            verification: self.verification.clone(),
            trusted_operators: self.trusted_operators.clone(),
            concurrency: self.concurrency.clone(),
            budgets: self.budgets.clone(),
            routing: self.routing.clone(),
            routes: self.routes.clone(),
        }
    }
}

// ============================================================================
// Shared Mergeable Policy Layer Types
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyLayer {
    #[serde(default)]
    pub preset: Option<AutomationPreset>,
    #[serde(default)]
    pub stages: StagePoliciesLayer,
    #[serde(default)]
    pub merge_policy: Option<MergePolicy>,
    #[serde(default)]
    pub protected_paths: ProtectedPathsLayer,
    #[serde(default)]
    pub verification: VerificationLayer,
    #[serde(default)]
    pub trusted_operators: Option<Vec<String>>,
    #[serde(default)]
    pub concurrency: ConcurrencyLayer,
    #[serde(default)]
    pub budgets: AttemptBudgetsLayer,
    #[serde(default)]
    pub routing: ProjectRoutingLayer,
    #[serde(default)]
    pub routes: ProjectRoutesLayer,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StagePoliciesLayer {
    #[serde(default)]
    pub triage: Option<AutomationMode>,
    #[serde(default)]
    pub to_tickets: Option<AutomationMode>,
    #[serde(default)]
    pub implement: Option<AutomationMode>,
    #[serde(default)]
    pub review: Option<AutomationMode>,
    #[serde(default)]
    pub fix: Option<AutomationMode>,
    #[serde(default)]
    pub retro: Option<AutomationMode>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProtectedPathsLayer {
    #[serde(default)]
    pub extra_protected_paths: Option<Vec<String>>,
    #[serde(default)]
    pub immutable_paths: Option<Vec<String>>,
    #[serde(default)]
    pub renovate_uses_exemption: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerificationLayer {
    #[serde(default)]
    pub setup_command: Option<String>,
    #[serde(default)]
    pub checks: Option<Vec<VerificationCheckConfig>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerificationCheckConfig {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConcurrencyLayer {
    #[serde(default)]
    pub implement: Option<u32>,
    #[serde(default)]
    pub fix: Option<u32>,
    #[serde(default)]
    pub review: Option<u32>,
    #[serde(default)]
    pub triage: Option<u32>,
    #[serde(default)]
    pub retro: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttemptBudgetsLayer {
    #[serde(default)]
    pub review_rounds: Option<u32>,
    #[serde(default)]
    pub ci_fix_attempts: Option<u32>,
    #[serde(default)]
    pub conflict_attempts: Option<u32>,
    #[serde(default)]
    pub implement_no_output: Option<u32>,
    #[serde(default)]
    pub crash_lease_attempts: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectRoutingLayer {
    #[serde(default)]
    pub enabled_routes: Option<Vec<String>>,
    #[serde(default)]
    pub strategy: Option<RouteStrategy>,
}

/// Narrowing-only Project Route allowlist (`[routes] enabled = [...]`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectRoutesLayer {
    #[serde(default)]
    pub enabled: Option<Vec<String>>,
}

/// Generates JSON Schema (Draft 2020-12) for the requested TOML config layer.
pub fn config_schema_json(layer: ConfigLayerKind) -> Result<String, ConfigError> {
    let schema = match layer {
        ConfigLayerKind::Daemon => schemars::schema_for!(DaemonConfig),
        ConfigLayerKind::Client => schemars::schema_for!(ClientConfig),
        ConfigLayerKind::Repo => schemars::schema_for!(RepoConfig),
    };
    Ok(serde_json::to_string_pretty(&schema)?)
}
