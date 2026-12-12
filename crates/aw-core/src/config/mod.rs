pub mod merge;
pub mod patch;
pub mod paths;
pub mod types;

pub use merge::{
    ConfigExplainEntry, ConfigSource, ExplainedValue, ResolvedAttemptBudgets, ResolvedConcurrency,
    ResolvedProjectPolicy, ResolvedProjectRouting, ResolvedProtectedPaths, ResolvedStagePolicies,
    ResolvedVerification, explain_config, resolve_project_policy,
};
pub use patch::{
    AppliedDaemonPatch, ConfigMutationScope, ConfigPatch, PatchError, apply_daemon_config_patch,
    compute_etag, write_atomic,
};
pub use paths::{AppPaths, REPO_CONFIG_REL_PATH};
pub use types::{
    AttemptBudgetsLayer, AutomationMode, AutomationPreset, CONFIG_SCHEMA_VERSION, ClientConfig,
    ConcurrencyLayer, ConfigError, ConfigLayerKind, DEFAULT_PROTECTED_PATHS, DaemonConfig,
    DaemonProfile, DaemonProjectConfig, DaemonRetroConfig, DaemonSettings, ForgeConfig, ForgeKind,
    GatewayConfig, GatewayMode, HarnessConfig, MergePolicy, OperatorTokenConfig, PolicyLayer,
    ProjectRoutesLayer, ProjectRoutingLayer, ProtectedPathsLayer, ProviderConfig, RepoConfig,
    RouteConfig, RouteStrategy, RouteTiers, RoutingConfig, SecretsSettings, StagePoliciesLayer,
    TierModelEntry, TrackerConfig, TrackerKind, TuiPreferences, VerificationCheckConfig,
    VerificationLayer, config_schema_json,
};
