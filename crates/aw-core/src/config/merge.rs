use std::fmt;

use serde::{Deserialize, Serialize};

use crate::config::types::{
    AutomationMode, AutomationPreset, ConfigError, DEFAULT_PROTECTED_PATHS, DaemonConfig,
    MergePolicy, PolicyLayer, RepoConfig, RouteStrategy, VerificationCheckConfig,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSource {
    BuiltIn,
    DaemonDefaults,
    RepoConfig,
    DaemonProject(String),
    Env,
    Cli,
}

impl fmt::Display for ConfigSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BuiltIn => f.write_str("built-in"),
            Self::DaemonDefaults => f.write_str("daemon.defaults"),
            Self::RepoConfig => f.write_str("repo"),
            Self::DaemonProject(id) => write!(f, "daemon.projects.{id}"),
            Self::Env => f.write_str("env"),
            Self::Cli => f.write_str("cli"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExplainedValue<T> {
    pub value: T,
    pub source: ConfigSource,
}

impl<T> ExplainedValue<T> {
    pub fn built_in(value: T) -> Self {
        Self {
            value,
            source: ConfigSource::BuiltIn,
        }
    }

    pub fn apply(&mut self, incoming: Option<T>, source: &ConfigSource) {
        if let Some(val) = incoming {
            self.value = val;
            self.source = source.clone();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedStagePolicies {
    pub triage: ExplainedValue<AutomationMode>,
    pub to_tickets: ExplainedValue<AutomationMode>,
    pub implement: ExplainedValue<AutomationMode>,
    pub review: ExplainedValue<AutomationMode>,
    pub fix: ExplainedValue<AutomationMode>,
    pub retro: ExplainedValue<AutomationMode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedProtectedPaths {
    pub extra_protected_paths: ExplainedValue<Vec<String>>,
    pub immutable_paths: ExplainedValue<Vec<String>>,
    pub renovate_uses_exemption: ExplainedValue<bool>,
}

impl ResolvedProtectedPaths {
    pub fn effective_protected_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = DEFAULT_PROTECTED_PATHS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        for p in &self.extra_protected_paths.value {
            if !out.contains(p) {
                out.push(p.clone());
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedVerification {
    pub setup_command: ExplainedValue<Option<String>>,
    pub checks: ExplainedValue<Vec<VerificationCheckConfig>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedConcurrency {
    pub implement: ExplainedValue<u32>,
    pub fix: ExplainedValue<u32>,
    pub review: ExplainedValue<u32>,
    pub triage: ExplainedValue<u32>,
    pub retro: ExplainedValue<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedAttemptBudgets {
    pub review_rounds: ExplainedValue<u32>,
    pub ci_fix_attempts: ExplainedValue<u32>,
    pub conflict_attempts: ExplainedValue<u32>,
    pub implement_no_output: ExplainedValue<u32>,
    pub crash_lease_attempts: ExplainedValue<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedProjectRouting {
    pub enabled_routes: ExplainedValue<Vec<String>>,
    pub strategy: ExplainedValue<RouteStrategy>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedProjectPolicy {
    pub preset: ExplainedValue<AutomationPreset>,
    pub stages: ResolvedStagePolicies,
    pub merge_policy: ExplainedValue<MergePolicy>,
    pub protected_paths: ResolvedProtectedPaths,
    pub verification: ResolvedVerification,
    pub trusted_operators: ExplainedValue<Vec<String>>,
    pub concurrency: ResolvedConcurrency,
    pub budgets: ResolvedAttemptBudgets,
    pub routing: ResolvedProjectRouting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigExplainEntry {
    pub key: String,
    pub value: serde_json::Value,
    pub source: ConfigSource,
    pub redacted: bool,
}

struct PresetDefaults {
    triage: AutomationMode,
    to_tickets: AutomationMode,
    implement: AutomationMode,
    review: AutomationMode,
    fix: AutomationMode,
    retro: AutomationMode,
    merge_policy: MergePolicy,
}

fn preset_defaults(preset: AutomationPreset) -> PresetDefaults {
    match preset {
        AutomationPreset::Autonomous => PresetDefaults {
            triage: AutomationMode::Auto,
            to_tickets: AutomationMode::Auto,
            implement: AutomationMode::Auto,
            review: AutomationMode::Auto,
            fix: AutomationMode::Auto,
            retro: AutomationMode::Auto,
            merge_policy: MergePolicy::Auto,
        },
        AutomationPreset::Assisted => PresetDefaults {
            triage: AutomationMode::Auto,
            to_tickets: AutomationMode::Confirm,
            implement: AutomationMode::Auto,
            review: AutomationMode::Auto,
            fix: AutomationMode::Auto,
            retro: AutomationMode::Confirm,
            merge_policy: MergePolicy::Manual,
        },
        AutomationPreset::Supervised => PresetDefaults {
            triage: AutomationMode::Confirm,
            to_tickets: AutomationMode::Confirm,
            implement: AutomationMode::Confirm,
            review: AutomationMode::Auto,
            fix: AutomationMode::Confirm,
            retro: AutomationMode::Manual,
            merge_policy: MergePolicy::Manual,
        },
    }
}

impl Default for ResolvedProjectPolicy {
    fn default() -> Self {
        let defaults = preset_defaults(AutomationPreset::Assisted);
        Self {
            preset: ExplainedValue::built_in(AutomationPreset::Assisted),
            stages: ResolvedStagePolicies {
                triage: ExplainedValue::built_in(defaults.triage),
                to_tickets: ExplainedValue::built_in(defaults.to_tickets),
                implement: ExplainedValue::built_in(defaults.implement),
                review: ExplainedValue::built_in(defaults.review),
                fix: ExplainedValue::built_in(defaults.fix),
                retro: ExplainedValue::built_in(defaults.retro),
            },
            merge_policy: ExplainedValue::built_in(defaults.merge_policy),
            protected_paths: ResolvedProtectedPaths {
                extra_protected_paths: ExplainedValue::built_in(Vec::new()),
                immutable_paths: ExplainedValue::built_in(Vec::new()),
                renovate_uses_exemption: ExplainedValue::built_in(false),
            },
            verification: ResolvedVerification {
                setup_command: ExplainedValue::built_in(None),
                checks: ExplainedValue::built_in(Vec::new()),
            },
            trusted_operators: ExplainedValue::built_in(Vec::new()),
            concurrency: ResolvedConcurrency {
                implement: ExplainedValue::built_in(1),
                fix: ExplainedValue::built_in(2),
                review: ExplainedValue::built_in(2),
                triage: ExplainedValue::built_in(1),
                retro: ExplainedValue::built_in(1),
            },
            budgets: ResolvedAttemptBudgets {
                review_rounds: ExplainedValue::built_in(3),
                ci_fix_attempts: ExplainedValue::built_in(3),
                conflict_attempts: ExplainedValue::built_in(2),
                implement_no_output: ExplainedValue::built_in(2),
                crash_lease_attempts: ExplainedValue::built_in(3),
            },
            routing: ResolvedProjectRouting {
                enabled_routes: ExplainedValue::built_in(Vec::new()),
                strategy: ExplainedValue::built_in(RouteStrategy::Uniform),
            },
        }
    }
}

fn apply_policy_layer(
    resolved: &mut ResolvedProjectPolicy,
    layer: &PolicyLayer,
    source: &ConfigSource,
) {
    // Applying a preset updates stage modes + merge_policy at this layer's precedence
    // before any explicit per-stage / merge_policy overrides in the same layer.
    if let Some(preset) = layer.preset {
        let p = preset_defaults(preset);
        resolved.preset.apply(Some(preset), source);
        resolved.stages.triage.apply(Some(p.triage), source);
        resolved.stages.to_tickets.apply(Some(p.to_tickets), source);
        resolved.stages.implement.apply(Some(p.implement), source);
        resolved.stages.review.apply(Some(p.review), source);
        resolved.stages.fix.apply(Some(p.fix), source);
        resolved.stages.retro.apply(Some(p.retro), source);
        resolved.merge_policy.apply(Some(p.merge_policy), source);
    }

    // Explicit field-by-field stage overrides
    resolved.stages.triage.apply(layer.stages.triage, source);
    resolved
        .stages
        .to_tickets
        .apply(layer.stages.to_tickets, source);
    resolved
        .stages
        .implement
        .apply(layer.stages.implement, source);
    resolved.stages.review.apply(layer.stages.review, source);
    resolved.stages.fix.apply(layer.stages.fix, source);
    resolved.stages.retro.apply(layer.stages.retro, source);
    resolved.merge_policy.apply(layer.merge_policy, source);

    // Protected paths (field-by-field)
    resolved
        .protected_paths
        .extra_protected_paths
        .apply(layer.protected_paths.extra_protected_paths.clone(), source);
    resolved
        .protected_paths
        .immutable_paths
        .apply(layer.protected_paths.immutable_paths.clone(), source);
    resolved
        .protected_paths
        .renovate_uses_exemption
        .apply(layer.protected_paths.renovate_uses_exemption, source);

    // Verification (field-by-field)
    if let Some(cmd) = &layer.verification.setup_command {
        resolved
            .verification
            .setup_command
            .apply(Some(Some(cmd.clone())), source);
    }
    resolved
        .verification
        .checks
        .apply(layer.verification.checks.clone(), source);

    // Trusted operators
    resolved
        .trusted_operators
        .apply(layer.trusted_operators.clone(), source);

    // Concurrency (field-by-field)
    resolved
        .concurrency
        .implement
        .apply(layer.concurrency.implement, source);
    resolved
        .concurrency
        .fix
        .apply(layer.concurrency.fix, source);
    resolved
        .concurrency
        .review
        .apply(layer.concurrency.review, source);
    resolved
        .concurrency
        .triage
        .apply(layer.concurrency.triage, source);
    resolved
        .concurrency
        .retro
        .apply(layer.concurrency.retro, source);

    // Attempt budgets (field-by-field)
    resolved
        .budgets
        .review_rounds
        .apply(layer.budgets.review_rounds, source);
    resolved
        .budgets
        .ci_fix_attempts
        .apply(layer.budgets.ci_fix_attempts, source);
    resolved
        .budgets
        .conflict_attempts
        .apply(layer.budgets.conflict_attempts, source);
    resolved
        .budgets
        .implement_no_output
        .apply(layer.budgets.implement_no_output, source);
    resolved
        .budgets
        .crash_lease_attempts
        .apply(layer.budgets.crash_lease_attempts, source);

    // Project routing (field-by-field; `[routes].enabled` and `[routing].enabled_routes` both apply)
    resolved
        .routing
        .enabled_routes
        .apply(layer.routing.enabled_routes.clone(), source);
    resolved
        .routing
        .enabled_routes
        .apply(layer.routes.enabled.clone(), source);
    resolved
        .routing
        .strategy
        .apply(layer.routing.strategy, source);
}

/// Resolves effective workflow policy with field-by-field table merging and exact precedence:
/// `CLI > env > daemon [projects.<id>] > repo config > daemon [defaults] > built-in`.
///
/// Enforces the fail-closed invariant that `merge_policy = "auto"` requires `stages.review = "auto"`.
pub fn resolve_project_policy(
    project_id: Option<&str>,
    daemon_defaults: &PolicyLayer,
    repo_config: Option<&RepoConfig>,
    daemon_project: Option<&PolicyLayer>,
    env_override: Option<&PolicyLayer>,
    cli_override: Option<&PolicyLayer>,
) -> Result<ResolvedProjectPolicy, ConfigError> {
    let mut resolved = ResolvedProjectPolicy::default();

    apply_policy_layer(
        &mut resolved,
        daemon_defaults,
        &ConfigSource::DaemonDefaults,
    );

    if let Some(repo) = repo_config {
        let repo_layer = repo.to_policy_layer();
        apply_policy_layer(&mut resolved, &repo_layer, &ConfigSource::RepoConfig);
    }

    if let Some(proj) = daemon_project {
        let id = project_id.unwrap_or("default").to_string();
        apply_policy_layer(&mut resolved, proj, &ConfigSource::DaemonProject(id));
    }

    if let Some(env_layer) = env_override {
        apply_policy_layer(&mut resolved, env_layer, &ConfigSource::Env);
    }

    if let Some(cli_layer) = cli_override {
        apply_policy_layer(&mut resolved, cli_layer, &ConfigSource::Cli);
    }

    if resolved.merge_policy.value == MergePolicy::Auto
        && resolved.stages.review.value != AutomationMode::Auto
    {
        return Err(ConfigError::Validation(format!(
            "merge_policy = \"auto\" (from {}) is forbidden when stages.review = {:?} (from {}); review must be \"auto\"",
            resolved.merge_policy.source,
            resolved.stages.review.value,
            resolved.stages.review.source
        )));
    }

    Ok(resolved)
}

/// Builds a flattened provenance explanation list for `agent-workflows config explain`,
/// redacting all secret references / credentials so raw secret values can never appear.
pub fn explain_config(
    daemon: &DaemonConfig,
    project_id: Option<&str>,
    repo_config: Option<&RepoConfig>,
    env_override: Option<&PolicyLayer>,
    cli_override: Option<&PolicyLayer>,
) -> Result<Vec<ConfigExplainEntry>, ConfigError> {
    let mut entries = Vec::new();

    // Daemon-level redacted gateway secret references & routing
    for (gw_name, gw) in &daemon.gateways {
        entries.push(ConfigExplainEntry {
            key: format!("gateways.{gw_name}.mode"),
            value: serde_json::to_value(gw.mode).unwrap_or_default(),
            source: ConfigSource::DaemonDefaults,
            redacted: false,
        });
        if let Some(api_key) = &gw.api_key {
            entries.push(ConfigExplainEntry {
                key: format!("gateways.{gw_name}.api_key"),
                value: serde_json::Value::String(format!("[REDACTED ({}:...)]", api_key.scheme())),
                source: ConfigSource::DaemonDefaults,
                redacted: true,
            });
        }
        if let Some(status_key) = &gw.status_api_key {
            entries.push(ConfigExplainEntry {
                key: format!("gateways.{gw_name}.status_api_key"),
                value: serde_json::Value::String(format!(
                    "[REDACTED ({}:...)]",
                    status_key.scheme()
                )),
                source: ConfigSource::DaemonDefaults,
                redacted: true,
            });
        }
    }

    for (prov_name, prov) in &daemon.providers {
        if let Some(status_key) = &prov.status_api_key {
            entries.push(ConfigExplainEntry {
                key: format!("providers.{prov_name}.status_api_key"),
                value: serde_json::Value::String(format!(
                    "[REDACTED ({}:...)]",
                    status_key.scheme()
                )),
                source: ConfigSource::DaemonDefaults,
                redacted: true,
            });
        }
    }

    let proj_layer = project_id
        .and_then(|id| daemon.projects.get(id))
        .map(|p| p.to_policy_layer());

    if let Some(id) = project_id
        && let Some(proj) = daemon.projects.get(id)
    {
        if let Some(tracker) = &proj.tracker
            && let Some(tok) = &tracker.token
        {
            entries.push(ConfigExplainEntry {
                key: format!("projects.{id}.tracker.token"),
                value: serde_json::Value::String(format!("[REDACTED ({}:...)]", tok.scheme())),
                source: ConfigSource::DaemonProject(id.to_string()),
                redacted: true,
            });
        }
        if let Some(forge) = &proj.forge {
            if let Some(tok) = &forge.token {
                entries.push(ConfigExplainEntry {
                    key: format!("projects.{id}.forge.token"),
                    value: serde_json::Value::String(format!("[REDACTED ({}:...)]", tok.scheme())),
                    source: ConfigSource::DaemonProject(id.to_string()),
                    redacted: true,
                });
            }
            if let Some(pk) = &forge.app_private_key {
                entries.push(ConfigExplainEntry {
                    key: format!("projects.{id}.forge.app_private_key"),
                    value: serde_json::Value::String(format!("[REDACTED ({}:...)]", pk.scheme())),
                    source: ConfigSource::DaemonProject(id.to_string()),
                    redacted: true,
                });
            }
        }
    }

    let resolved = resolve_project_policy(
        project_id,
        &daemon.defaults,
        repo_config,
        proj_layer.as_ref(),
        env_override,
        cli_override,
    )?;

    let mut push_val = |key: &str, val: serde_json::Value, source: &ConfigSource| {
        entries.push(ConfigExplainEntry {
            key: key.to_string(),
            value: val,
            source: source.clone(),
            redacted: false,
        });
    };

    push_val(
        "preset",
        serde_json::to_value(resolved.preset.value).unwrap_or_default(),
        &resolved.preset.source,
    );
    push_val(
        "merge_policy",
        serde_json::to_value(resolved.merge_policy.value).unwrap_or_default(),
        &resolved.merge_policy.source,
    );
    push_val(
        "stages.triage",
        serde_json::to_value(resolved.stages.triage.value).unwrap_or_default(),
        &resolved.stages.triage.source,
    );
    push_val(
        "stages.to_tickets",
        serde_json::to_value(resolved.stages.to_tickets.value).unwrap_or_default(),
        &resolved.stages.to_tickets.source,
    );
    push_val(
        "stages.implement",
        serde_json::to_value(resolved.stages.implement.value).unwrap_or_default(),
        &resolved.stages.implement.source,
    );
    push_val(
        "stages.review",
        serde_json::to_value(resolved.stages.review.value).unwrap_or_default(),
        &resolved.stages.review.source,
    );
    push_val(
        "stages.fix",
        serde_json::to_value(resolved.stages.fix.value).unwrap_or_default(),
        &resolved.stages.fix.source,
    );
    push_val(
        "stages.retro",
        serde_json::to_value(resolved.stages.retro.value).unwrap_or_default(),
        &resolved.stages.retro.source,
    );
    push_val(
        "budgets.review_rounds",
        serde_json::to_value(resolved.budgets.review_rounds.value).unwrap_or_default(),
        &resolved.budgets.review_rounds.source,
    );
    push_val(
        "budgets.ci_fix_attempts",
        serde_json::to_value(resolved.budgets.ci_fix_attempts.value).unwrap_or_default(),
        &resolved.budgets.ci_fix_attempts.source,
    );
    push_val(
        "budgets.conflict_attempts",
        serde_json::to_value(resolved.budgets.conflict_attempts.value).unwrap_or_default(),
        &resolved.budgets.conflict_attempts.source,
    );
    push_val(
        "budgets.implement_no_output",
        serde_json::to_value(resolved.budgets.implement_no_output.value).unwrap_or_default(),
        &resolved.budgets.implement_no_output.source,
    );
    push_val(
        "budgets.crash_lease_attempts",
        serde_json::to_value(resolved.budgets.crash_lease_attempts.value).unwrap_or_default(),
        &resolved.budgets.crash_lease_attempts.source,
    );
    push_val(
        "concurrency.implement",
        serde_json::to_value(resolved.concurrency.implement.value).unwrap_or_default(),
        &resolved.concurrency.implement.source,
    );
    push_val(
        "concurrency.fix",
        serde_json::to_value(resolved.concurrency.fix.value).unwrap_or_default(),
        &resolved.concurrency.fix.source,
    );
    push_val(
        "concurrency.review",
        serde_json::to_value(resolved.concurrency.review.value).unwrap_or_default(),
        &resolved.concurrency.review.source,
    );
    push_val(
        "concurrency.triage",
        serde_json::to_value(resolved.concurrency.triage.value).unwrap_or_default(),
        &resolved.concurrency.triage.source,
    );
    push_val(
        "concurrency.retro",
        serde_json::to_value(resolved.concurrency.retro.value).unwrap_or_default(),
        &resolved.concurrency.retro.source,
    );
    push_val(
        "routing.strategy",
        serde_json::to_value(resolved.routing.strategy.value).unwrap_or_default(),
        &resolved.routing.strategy.source,
    );

    Ok(entries)
}
