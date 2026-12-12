use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use aw_core::config::{
    DaemonConfig, GatewayConfig, GatewayMode, HarnessConfig, ProviderConfig, RepoConfig,
    RouteStrategy,
};
use aw_core::routing::{
    AiUsageSnapshot, AttentionItem, BudgetAttentionTracker, BudgetEvent, CheckStatus,
    DEFAULT_MAX_USAGE_AGE_SECONDS, DisqualificationKind, DisqualifiedCandidate,
    ProviderBudgetVerdict, RouteCandidateInput, RouteSmokeResult, SmokeReport,
    effective_enabled_routes, evaluate_provider_budget, select_candidate, tier_entries_for,
};
use aw_core::secrets::{SecretRef, SecretResolver, SecretValue};
use aw_core::Clock;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::api::{
    GatewayHealthStatus, ProviderHealthStatus, ResolveRouteRequest, ResolveRouteResponse,
    ResolvedRoutePayload, RoutingStatusResponse, SmokeRequest,
};
use crate::forwarder::{ForwarderTokenRequest, IssuedForwarderToken, LoopbackGatewayForwarder};

const HTTP_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const CMD_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Describes how a Harness should connect to its resolved Gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GatewayLaunchPolicy {
    /// Native Harness login/auth — ZERO API key or base-URL environment overrides.
    NativeAuth,
    /// Route traffic through the Daemon-local loopback Gateway forwarder with an
    /// ephemeral per-Stage-Run token so raw upstream credentials never enter the Harness env.
    LoopbackForwarder {
        gateway: String,
        protocol: String,
    },
}

/// Prepared Stage Run launch routing result, including an ephemeral loopback forwarder
/// token when the resolved Gateway requires credentials (`proxy` / `direct_api`), or
/// `None` (zero env overrides) when using `native_auth`.
#[derive(Debug, Clone)]
pub struct PreparedRouteLaunch {
    pub route: ResolvedRoutePayload,
    pub forwarder_token: Option<IssuedForwarderToken>,
}

impl PreparedRouteLaunch {
    /// Returns the scrubbed child Harness environment overrides for this Route.
    /// Empty for `native_auth`; loopback URL + ephemeral token for `proxy` / `direct_api`.
    pub fn harness_env_vars(&self) -> BTreeMap<String, String> {
        match &self.forwarder_token {
            Some(tok) => tok.harness_env_vars(),
            None => BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct CachedUsageEntry {
    fetched_at: DateTime<Utc>,
    snapshot: Option<AiUsageSnapshot>,
    last_verdict: ProviderBudgetVerdict,
}

#[derive(Debug, Clone)]
struct CachedGatewayEntry {
    fetched_at: DateTime<Utc>,
    reachable: bool,
    models: BTreeSet<String>,
    error: Option<String>,
}

#[derive(Default)]
struct ResolverCache {
    usage_by_provider: HashMap<String, CachedUsageEntry>,
    gateway_by_key: HashMap<(String, String), CachedGatewayEntry>,
    attention: BudgetAttentionTracker,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum UsageSourceSpec {
    File(PathBuf),
    Command(String),
    Http {
        url: String,
        api_key: Option<SecretRef>,
    },
}

/// Live multi-mode Gateway/Provider/Route resolver service owning warm background caches,
/// strict dequeue-time freshness rechecks, deduplicated `budget_cap` Attention Items,
/// auto-resume signaling, and `smoke` diagnostics.
pub struct RouteResolverService {
    clock: Arc<dyn Clock>,
    secrets: Arc<SecretResolver>,
    http: reqwest::Client,
    cache: RwLock<ResolverCache>,
    resume_notify: Arc<Notify>,
    budget_events_tx: broadcast::Sender<BudgetEvent>,
}

impl RouteResolverService {
    pub fn new(clock: Arc<dyn Clock>, secrets: Arc<SecretResolver>) -> Self {
        aw_core::init_tls_provider();
        let http = reqwest::Client::builder()
            .timeout(HTTP_PROBE_TIMEOUT)
            .no_proxy()
            .build()
            .expect("build resolver HTTP client");
        let (budget_events_tx, _) = broadcast::channel(64);
        Self {
            clock,
            secrets,
            http,
            cache: RwLock::new(ResolverCache::default()),
            resume_notify: Arc::new(Notify::new()),
            budget_events_tx,
        }
    }

    pub fn resume_notifier(&self) -> Arc<Notify> {
        self.resume_notify.clone()
    }

    pub fn subscribe_budget_events(&self) -> broadcast::Receiver<BudgetEvent> {
        self.budget_events_tx.subscribe()
    }

    pub fn attention_items(&self) -> Vec<AttentionItem> {
        self.cache
            .read()
            .expect("resolver cache read")
            .attention
            .all_items()
    }

    pub fn open_attention_items(&self) -> Vec<AttentionItem> {
        self.cache
            .read()
            .expect("resolver cache read")
            .attention
            .open_items()
    }

    pub fn status_snapshot(&self, config: &DaemonConfig) -> RoutingStatusResponse {
        let now = self.clock.now();
        let cache = self.cache.read().expect("resolver cache read");

        let providers = config
            .providers
            .iter()
            .map(|(name, cfg)| {
                let cached = cache.usage_by_provider.get(name);
                let (healthy, reason, last_checked_at) = match cached {
                    Some(c) => (
                        c.last_verdict.is_allowed(),
                        c.last_verdict.block_reason().map(str::to_string),
                        Some(c.fetched_at),
                    ),
                    None => (!cfg.is_budgeted(), None, None),
                };
                ProviderHealthStatus {
                    provider: name.clone(),
                    gateway: cfg.gateway.clone(),
                    budgeted: cfg.is_budgeted(),
                    healthy,
                    reason,
                    last_checked_at,
                }
            })
            .collect();

        let gateways = config
            .gateways
            .iter()
            .map(|(name, cfg)| {
                let entries: Vec<&CachedGatewayEntry> = cache
                    .gateway_by_key
                    .iter()
                    .filter(|((gw, _), _)| gw == name)
                    .map(|(_, e)| e)
                    .collect();
                if entries.is_empty() {
                    GatewayHealthStatus {
                        gateway: name.clone(),
                        mode: cfg.mode,
                        reachable: None,
                        discovered_models: 0,
                        error: None,
                        last_checked_at: None,
                    }
                } else {
                    let reachable = entries.iter().any(|e| e.reachable);
                    let discovered_models: BTreeSet<&str> = entries
                        .iter()
                        .flat_map(|e| e.models.iter().map(String::as_str))
                        .collect();
                    let error = entries.iter().find_map(|e| e.error.clone());
                    let last_checked_at = entries.iter().map(|e| e.fetched_at).max();
                    GatewayHealthStatus {
                        gateway: name.clone(),
                        mode: cfg.mode,
                        reachable: Some(reachable),
                        discovered_models: discovered_models.len(),
                        error,
                        last_checked_at,
                    }
                }
            })
            .collect();

        RoutingStatusResponse {
            checked_at: now,
            providers,
            gateways,
            budget_paused_providers: cache.attention.paused_providers(),
            attention_items: cache.attention.all_items(),
        }
    }

    /// Re-evaluates open `budget_cap` Attention Items immediately after a Daemon config
    /// reload or ETag-guarded PATCH. If a Provider's cap was raised or removed such that
    /// the cached usage is now under cap, auto-resolves the Attention Item and notifies
    /// paused Stage Run waiters immediately.
    pub fn on_config_updated(&self, config: &DaemonConfig) {
        let now = self.clock.now();
        let default_max_age = config
            .routing
            .max_usage_age_seconds
            .unwrap_or(DEFAULT_MAX_USAGE_AGE_SECONDS);

        let mut emitted = Vec::new();
        {
            let mut cache = self.cache.write().expect("resolver cache write");

            let currently_budgeted: Vec<&str> = config
                .providers
                .iter()
                .filter(|(_, p)| p.is_budgeted())
                .map(|(name, _)| name.as_str())
                .collect();
            emitted.extend(
                cache
                    .attention
                    .resolve_unbudgeted_providers(currently_budgeted, now),
            );

            // Re-evaluate any still-paused budgeted providers against cached snapshots under new caps
            let paused = cache.attention.paused_providers();
            for prov_name in paused {
                let Some(prov_cfg) = config.providers.get(&prov_name) else {
                    continue;
                };
                if let Some(cached) = cache.usage_by_provider.get(&prov_name).cloned()
                    && let Some(snap) = cached.snapshot.as_ref()
                {
                    let models = provider_models(config, &prov_name);
                    let verdict = evaluate_provider_across_models(
                        &prov_name,
                        prov_cfg,
                        &models,
                        Some(snap),
                        now,
                        default_max_age,
                    );
                    if verdict.is_allowed() {
                        if let Some(entry) = cache.usage_by_provider.get_mut(&prov_name) {
                            entry.last_verdict = verdict;
                        }
                        if let Some(ev) = cache.attention.record_provider_healthy(
                            &prov_name,
                            "config_updated",
                            now,
                        ) {
                            emitted.push(ev);
                        }
                    }
                }
            }
        }

        self.dispatch_budget_events(emitted);
    }

    /// Spawns a background polling loop keeping `ai-usage` snapshots and Gateway `/models`
    /// caches warm while automatically emitting/resolving `budget_cap` Attention Items.
    pub fn spawn_poller<F>(
        self: &Arc<Self>,
        get_config: F,
        interval_override: Option<Duration>,
        shutdown: CancellationToken,
    ) -> JoinHandle<()>
    where
        F: Fn() -> DaemonConfig + Send + Sync + 'static,
    {
        let service = self.clone();
        tokio::spawn(async move {
            // Initial warm-up poll
            let initial_cfg = get_config();
            service.poll_once(&initial_cfg).await;

            loop {
                let cfg = get_config();
                let secs = cfg.routing.poll_interval_seconds.unwrap_or(60).max(1);
                let delay = interval_override.unwrap_or_else(|| Duration::from_secs(secs));
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(delay) => {
                        let latest = get_config();
                        service.poll_once(&latest).await;
                    }
                }
            }
        })
    }

    /// Executes one full background poll cycle across all configured budgeted Providers
    /// and proxy Gateways, updating caches and `budget_cap` Attention Items.
    pub async fn poll_once(&self, config: &DaemonConfig) {
        let now = self.clock.now();
        let default_max_age = config
            .routing
            .max_usage_age_seconds
            .unwrap_or(DEFAULT_MAX_USAGE_AGE_SECONDS);
        let mut usage_memo: HashMap<UsageSourceSpec, Result<AiUsageSnapshot, String>> =
            HashMap::new();

        for (prov_name, prov_cfg) in &config.providers {
            if !prov_cfg.is_budgeted() {
                continue;
            }
            let gw_cfg = config.gateways.get(&prov_cfg.gateway);
            let fetched = self
                .fetch_usage_for_provider(prov_cfg, gw_cfg, &mut usage_memo)
                .await;
            let models = provider_models(config, prov_name);
            let model_for_eval = models.first().map(String::as_str).unwrap_or("");
            self.record_provider_usage(
                prov_name,
                prov_cfg,
                model_for_eval,
                fetched,
                now,
                default_max_age,
            );
        }

        // Refresh proxy Gateway /models listings for each (gateway, protocol) pair used by routes
        let mut gw_protocols: BTreeSet<(String, String)> = BTreeSet::new();
        for route in config.routes.values() {
            if let Some(gw) = config.gateways.get(&route.gateway)
                && gw.mode == GatewayMode::Proxy
            {
                let proto = config
                    .harnesses
                    .get(&route.harness)
                    .and_then(|h| h.protocol.clone())
                    .unwrap_or_else(|| "anthropic".to_string());
                gw_protocols.insert((route.gateway.clone(), proto));
            }
        }
        for (gw_name, proto) in gw_protocols {
            if let Some(gw_cfg) = config.gateways.get(&gw_name) {
                let res = self.fetch_gateway_models(gw_cfg, &proto).await;
                self.record_gateway_models(&gw_name, &proto, res, now);
            }
        }
    }

    /// Performs strict dequeue-time Route resolution with live freshness rechecks across
    /// `ai-usage` sources, Gateway modes (`proxy`, `direct_api`, `native_auth`), narrowing-only
    /// Project `routes.enabled` allowlists, and `uniform` / `priority` selection.
    pub async fn resolve_for_dequeue(
        &self,
        config: &DaemonConfig,
        req: &ResolveRouteRequest,
        repo_config: Option<&RepoConfig>,
    ) -> ResolveRouteResponse {
        let now = self.clock.now();
        let default_max_age = config
            .routing
            .max_usage_age_seconds
            .unwrap_or(DEFAULT_MAX_USAGE_AGE_SECONDS);

        let daemon_project = req
            .project_id
            .as_deref()
            .and_then(|id| config.projects.get(id));

        let enabled = effective_enabled_routes(config, repo_config, daemon_project);

        // Determine effective routing strategy (project override > repo > daemon default)
        let strategy = daemon_project
            .and_then(|p| p.routing.strategy)
            .or_else(|| repo_config.and_then(|r| r.routing.strategy))
            .or(config.defaults.routing.strategy)
            .unwrap_or(config.routing.strategy);

        let mut disqualifications = Vec::new();
        for bad in &enabled.disallowed_by_daemon {
            disqualifications.push(DisqualifiedCandidate {
                route_id: bad.clone(),
                provider: String::new(),
                gateway: String::new(),
                model: String::new(),
                kind: DisqualificationKind::AllowlistExcluded,
                reason: format!(
                    "route '{bad}' requested by Project allowlist is not enabled in Daemon config"
                ),
            });
        }

        let target_routes: Vec<String> = if let Some(override_id) = &req.route_override {
            if enabled.allowed.iter().any(|r| r == override_id) {
                vec![override_id.clone()]
            } else {
                disqualifications.push(DisqualifiedCandidate {
                    route_id: override_id.clone(),
                    provider: String::new(),
                    gateway: String::new(),
                    model: String::new(),
                    kind: DisqualificationKind::AllowlistExcluded,
                    reason: format!(
                        "route override '{override_id}' is not permitted by effective allowlist"
                    ),
                });
                Vec::new()
            }
        } else {
            enabled.allowed
        };

        let mut usage_memo: HashMap<UsageSourceSpec, Result<AiUsageSnapshot, String>> =
            HashMap::new();
        let mut models_memo: HashMap<(String, String), Result<BTreeSet<String>, String>> =
            HashMap::new();
        let mut checked_candidates = 0usize;
        let mut eligible: Vec<RouteCandidateInput> = Vec::new();

        for route_id in target_routes {
            let Some(route_cfg) = config.routes.get(&route_id) else {
                checked_candidates += 1;
                disqualifications.push(DisqualifiedCandidate {
                    route_id: route_id.clone(),
                    provider: String::new(),
                    gateway: String::new(),
                    model: String::new(),
                    kind: DisqualificationKind::InvalidConfig,
                    reason: format!("unknown route '{route_id}' in Daemon config"),
                });
                continue;
            };

            let Some(harness_cfg) = config.harnesses.get(&route_cfg.harness) else {
                checked_candidates += 1;
                disqualifications.push(DisqualifiedCandidate {
                    route_id: route_id.clone(),
                    provider: route_cfg.provider.clone(),
                    gateway: route_cfg.gateway.clone(),
                    model: String::new(),
                    kind: DisqualificationKind::InvalidConfig,
                    reason: format!("unknown harness '{}'", route_cfg.harness),
                });
                continue;
            };
            let Some(provider_cfg) = config.providers.get(&route_cfg.provider) else {
                checked_candidates += 1;
                disqualifications.push(DisqualifiedCandidate {
                    route_id: route_id.clone(),
                    provider: route_cfg.provider.clone(),
                    gateway: route_cfg.gateway.clone(),
                    model: String::new(),
                    kind: DisqualificationKind::InvalidConfig,
                    reason: format!("unknown provider '{}'", route_cfg.provider),
                });
                continue;
            };
            let Some(gateway_cfg) = config.gateways.get(&route_cfg.gateway) else {
                checked_candidates += 1;
                disqualifications.push(DisqualifiedCandidate {
                    route_id: route_id.clone(),
                    provider: route_cfg.provider.clone(),
                    gateway: route_cfg.gateway.clone(),
                    model: String::new(),
                    kind: DisqualificationKind::InvalidConfig,
                    reason: format!("unknown gateway '{}'", route_cfg.gateway),
                });
                continue;
            };

            let tier_entries = tier_entries_for(route_cfg, req.tier);
            if tier_entries.is_empty() {
                checked_candidates += 1;
                disqualifications.push(DisqualifiedCandidate {
                    route_id: route_id.clone(),
                    provider: route_cfg.provider.clone(),
                    gateway: route_cfg.gateway.clone(),
                    model: String::new(),
                    kind: DisqualificationKind::InvalidConfig,
                    reason: format!("no model configured for tier '{}'", req.tier),
                });
                continue;
            }

            let protocol = harness_cfg
                .protocol
                .clone()
                .unwrap_or_else(|| default_protocol_for_harness(&route_cfg.harness).to_string());

            for entry in tier_entries {
                checked_candidates += 1;
                let model = entry.model.clone();
                let gateway_model = entry
                    .gateway_model
                    .clone()
                    .unwrap_or_else(|| entry.model.clone());
                let effort = entry.effort.clone().unwrap_or_else(|| "high".to_string());

                if !route_cfg.available_models.is_empty()
                    && !route_cfg.available_models.iter().any(|m| m == &model)
                {
                    disqualifications.push(DisqualifiedCandidate {
                        route_id: route_id.clone(),
                        provider: route_cfg.provider.clone(),
                        gateway: route_cfg.gateway.clone(),
                        model,
                        kind: DisqualificationKind::InvalidConfig,
                        reason: "model is not in route.available_models".to_string(),
                    });
                    continue;
                }

                // 1. Strict dequeue-time Provider ai-usage budget & freshness check (fail-closed)
                if provider_cfg.is_budgeted() {
                    let fetched = self
                        .fetch_usage_for_provider(provider_cfg, Some(gateway_cfg), &mut usage_memo)
                        .await;
                    let verdict = self.record_provider_usage(
                        &route_cfg.provider,
                        provider_cfg,
                        &gateway_model,
                        fetched,
                        now,
                        default_max_age,
                    );
                    if let ProviderBudgetVerdict::Blocked { reason } = verdict {
                        disqualifications.push(DisqualifiedCandidate {
                            route_id: route_id.clone(),
                            provider: route_cfg.provider.clone(),
                            gateway: route_cfg.gateway.clone(),
                            model,
                            kind: DisqualificationKind::BudgetCap,
                            reason,
                        });
                        continue;
                    }
                }

                // 2. Mode-specific Gateway check (`proxy`, `direct_api`, `native_auth`)
                if let Err((kind, reason)) = self
                    .check_gateway_for_candidate(
                        &route_cfg.gateway,
                        gateway_cfg,
                        harness_cfg,
                        &protocol,
                        &gateway_model,
                        &mut models_memo,
                        now,
                    )
                    .await
                {
                    disqualifications.push(DisqualifiedCandidate {
                        route_id: route_id.clone(),
                        provider: route_cfg.provider.clone(),
                        gateway: route_cfg.gateway.clone(),
                        model,
                        kind,
                        reason,
                    });
                    continue;
                }

                let mut available_models = route_cfg.available_models.clone();
                if !available_models.contains(&model) {
                    available_models.push(model.clone());
                }

                eligible.push(RouteCandidateInput {
                    route_id: route_id.clone(),
                    harness: route_cfg.harness.clone(),
                    provider: route_cfg.provider.clone(),
                    gateway: route_cfg.gateway.clone(),
                    tier: req.tier,
                    model,
                    gateway_model,
                    effort,
                    available_models,
                    priority: route_cfg.priority.unwrap_or(u32::MAX),
                });
            }
        }

        let eligible_candidates = eligible.len();
        let selected = select_candidate(&eligible, strategy, req.deterministic_seed).map(|c| {
            let gw_mode = config
                .gateways
                .get(&c.gateway)
                .map(|g| g.mode)
                .unwrap_or(GatewayMode::NativeAuth);
            let proto = config
                .harnesses
                .get(&c.harness)
                .and_then(|h| h.protocol.clone())
                .unwrap_or_else(|| default_protocol_for_harness(&c.harness).to_string());
            let launch_policy = match gw_mode {
                GatewayMode::NativeAuth => GatewayLaunchPolicy::NativeAuth,
                GatewayMode::Proxy | GatewayMode::DirectApi => {
                    GatewayLaunchPolicy::LoopbackForwarder {
                        gateway: c.gateway.clone(),
                        protocol: proto,
                    }
                }
            };
            ResolvedRoutePayload {
                route_id: c.route_id.clone(),
                harness: c.harness.clone(),
                provider: c.provider.clone(),
                gateway: c.gateway.clone(),
                gateway_mode: gw_mode,
                tier: c.tier,
                model: c.model.clone(),
                gateway_model: c.gateway_model.clone(),
                effort: c.effort.clone(),
                available_models: c.available_models.clone(),
                launch_policy,
            }
        });

        ResolveRouteResponse {
            selected,
            checked_candidates,
            eligible_candidates,
            disqualifications,
        }
    }

    /// Resolves a Route for a Stage Run and, when the resolved Gateway is `proxy` or
    /// `direct_api`, mints an ephemeral per-Stage-Run token on the Daemon's loopback
    /// Gateway forwarder so raw upstream keys never enter the child Harness environment.
    /// For `native_auth` Gateways, returns `forwarder_token: None` (zero overrides).
    pub async fn resolve_and_prepare_launch(
        &self,
        config: &DaemonConfig,
        req: &ResolveRouteRequest,
        repo_config: Option<&RepoConfig>,
        stage_run_id: &str,
        forwarder: &LoopbackGatewayForwarder,
        token_ttl: Option<Duration>,
    ) -> Result<PreparedRouteLaunch, String> {
        let resolved = self.resolve_for_dequeue(config, req, repo_config).await;
        let Some(route) = resolved.selected else {
            let reasons: Vec<String> = resolved
                .disqualifications
                .iter()
                .map(|d| format!("{}: {}", d.route_id, d.reason))
                .collect();
            return Err(format!(
                "no eligible route for tier '{}': {}",
                req.tier,
                reasons.join("; ")
            ));
        };

        let forwarder_token = match &route.launch_policy {
            GatewayLaunchPolicy::NativeAuth => None,
            GatewayLaunchPolicy::LoopbackForwarder { gateway, protocol } => {
                let gw_cfg = config
                    .gateways
                    .get(gateway)
                    .ok_or_else(|| format!("gateway '{gateway}' disappeared from config"))?;
                let upstream_base_url = gw_cfg
                    .base_url
                    .clone()
                    .ok_or_else(|| format!("gateway '{gateway}' missing base_url"))?;
                let api_key_ref = gw_cfg
                    .api_key
                    .as_ref()
                    .ok_or_else(|| format!("gateway '{gateway}' missing api_key SecretRef"))?;
                let upstream_api_key = self.secrets.resolve(api_key_ref).map_err(|e| {
                    format!("failed resolving gateway '{gateway}' api_key SecretRef: {e}")
                })?;
                let expires_at = token_ttl
                    .and_then(|d| chrono::Duration::from_std(d).ok())
                    .map(|d| self.clock.now() + d);

                Some(forwarder.mint_token(ForwarderTokenRequest {
                    stage_run_id: stage_run_id.to_string(),
                    gateway_name: gateway.clone(),
                    gateway_mode: gw_cfg.mode,
                    protocol: protocol.clone(),
                    upstream_base_url,
                    upstream_api_key,
                    expires_at,
                }))
            }
        };

        Ok(PreparedRouteLaunch {
            route,
            forwarder_token,
        })
    }

    /// Executes `agent-workflows smoke [--route|--tier]` diagnostics verifying `SecretRef`s,
    /// `ai-usage` freshness/caps, and Gateway reachability without ever leaking secret values.
    pub async fn run_smoke(
        &self,
        config: &DaemonConfig,
        req: &SmokeRequest,
        repo_config: Option<&RepoConfig>,
    ) -> SmokeReport {
        let now = self.clock.now();
        let default_max_age = config
            .routing
            .max_usage_age_seconds
            .unwrap_or(DEFAULT_MAX_USAGE_AGE_SECONDS);

        let daemon_project = req
            .project_id
            .as_deref()
            .and_then(|id| config.projects.get(id));
        let enabled = effective_enabled_routes(config, repo_config, daemon_project);

        let mut errors = Vec::new();
        let target_routes: Vec<String> = if let Some(route_id) = &req.route {
            if !config.routes.contains_key(route_id) {
                errors.push(format!("route '{route_id}' does not exist in daemon.toml"));
                Vec::new()
            } else if req.project_id.is_some() && !enabled.allowed.iter().any(|r| r == route_id) {
                errors.push(format!(
                    "route '{route_id}' is excluded by narrowing-only Project allowlist"
                ));
                Vec::new()
            } else {
                vec![route_id.clone()]
            }
        } else {
            if enabled.allowed.is_empty() {
                errors.push("no enabled routes found to smoke-test".to_string());
            }
            enabled.allowed
        };

        let mut usage_memo: HashMap<UsageSourceSpec, Result<AiUsageSnapshot, String>> =
            HashMap::new();
        let mut results = Vec::new();

        for route_id in target_routes {
            let Some(route_cfg) = config.routes.get(&route_id) else {
                errors.push(format!("route '{route_id}' missing from daemon.toml"));
                continue;
            };
            let (Some(harness_cfg), Some(provider_cfg), Some(gateway_cfg)) = (
                config.harnesses.get(&route_cfg.harness),
                config.providers.get(&route_cfg.provider),
                config.gateways.get(&route_cfg.gateway),
            ) else {
                errors.push(format!(
                    "route '{route_id}' references missing harness, provider, or gateway"
                ));
                continue;
            };

            let protocol = harness_cfg
                .protocol
                .clone()
                .unwrap_or_else(|| default_protocol_for_harness(&route_cfg.harness).to_string());

            // Determine tier models to check if --tier was specified (or all configured tier models)
            let tier_models: Vec<String> = match req.tier {
                Some(t) => tier_entries_for(route_cfg, t)
                    .iter()
                    .map(|e| e.gateway_model.clone().unwrap_or_else(|| e.model.clone()))
                    .collect(),
                None => route_cfg
                    .tiers
                    .standard
                    .iter()
                    .chain(route_cfg.tiers.strong.iter())
                    .map(|e| e.gateway_model.clone().unwrap_or_else(|| e.model.clone()))
                    .collect(),
            };

            if let Some(tier) = req.tier
                && tier_models.is_empty()
            {
                // Skip routes that do not declare the requested tier unless --route was explicit
                if req.route.is_some() {
                    errors.push(format!(
                        "route '{route_id}' has no model configured for tier '{tier}'"
                    ));
                }
                continue;
            }

            // 1. Verify all required SecretRefs (without ever returning raw values!)
            let secrets_status = self.smoke_check_secrets(gateway_cfg, provider_cfg);

            // 2. Verify ai-usage freshness & caps
            let usage_status = if provider_cfg.is_budgeted() {
                let fetched = self
                    .fetch_usage_for_provider(provider_cfg, Some(gateway_cfg), &mut usage_memo)
                    .await;
                match fetched {
                    Ok(snap) => {
                        let model_for_check = tier_models.first().map(String::as_str).unwrap_or("");
                        match evaluate_provider_budget(
                            &route_cfg.provider,
                            provider_cfg,
                            model_for_check,
                            Some(&snap),
                            now,
                            default_max_age,
                        ) {
                            ProviderBudgetVerdict::Allowed => {
                                let age_secs = snap
                                    .generated_at
                                    .map(|g| now.timestamp_millis().saturating_sub(g) / 1000)
                                    .unwrap_or(0);
                                CheckStatus::Pass {
                                    detail: format!(
                                        "provider '{}' within cap (snapshot {}s old)",
                                        route_cfg.provider, age_secs
                                    ),
                                }
                            }
                            ProviderBudgetVerdict::Blocked { reason } => {
                                CheckStatus::Fail { reason }
                            }
                        }
                    }
                    Err(reason) => CheckStatus::Fail { reason },
                }
            } else {
                CheckStatus::Skipped {
                    detail: format!("provider '{}' has no budget caps", route_cfg.provider),
                }
            };

            // 3. Verify Gateway reachability
            let gateway_status = self
                .smoke_check_gateway(gateway_cfg, harness_cfg, &protocol, &tier_models)
                .await;

            let eligible =
                secrets_status.is_ok() && usage_status.is_ok() && gateway_status.is_ok();
            results.push(RouteSmokeResult {
                route_id,
                harness: route_cfg.harness.clone(),
                provider: route_cfg.provider.clone(),
                gateway: route_cfg.gateway.clone(),
                gateway_mode: gateway_cfg.mode,
                tier: req.tier,
                secrets: secrets_status,
                usage: usage_status,
                gateway_reachability: gateway_status,
                eligible,
            });
        }

        if results.is_empty() && errors.is_empty() {
            errors.push("no matching routes found for requested smoke filter".to_string());
        }

        let ok = errors.is_empty() && !results.is_empty() && results.iter().all(|r| r.eligible);
        SmokeReport {
            checked_at: now,
            ok,
            routes: results,
            errors,
        }
    }

    fn smoke_check_secrets(
        &self,
        gateway: &GatewayConfig,
        provider: &ProviderConfig,
    ) -> CheckStatus {
        let mut refs_to_check: Vec<(&str, &SecretRef)> = Vec::new();
        if let Some(r) = gateway.api_key.as_ref() {
            refs_to_check.push(("gateway.api_key", r));
        } else if matches!(gateway.mode, GatewayMode::DirectApi) {
            return CheckStatus::Fail {
                reason: "direct_api gateway is missing required api_key SecretRef".to_string(),
            };
        }
        if let Some(r) = gateway.status_api_key.as_ref() {
            refs_to_check.push(("gateway.status_api_key", r));
        }
        if let Some(r) = provider.status_api_key.as_ref() {
            refs_to_check.push(("provider.status_api_key", r));
        }

        if refs_to_check.is_empty() {
            return CheckStatus::Skipped {
                detail: "no SecretRefs required for this route".to_string(),
            };
        }

        let mut checked_labels = Vec::new();
        for (label, secret_ref) in refs_to_check {
            match self.secrets.resolve(secret_ref) {
                Ok(val) if !val.expose().is_empty() => {
                    checked_labels.push(format!("{label} ({}:ok)", secret_ref.scheme()));
                }
                Ok(_) => {
                    return CheckStatus::Fail {
                        reason: format!("{label} ({}:) resolved to empty value", secret_ref.scheme()),
                    };
                }
                Err(err) => {
                    return CheckStatus::Fail {
                        reason: format!("{label} failed to resolve: {err}"),
                    };
                }
            }
        }

        CheckStatus::Pass {
            detail: checked_labels.join(", "),
        }
    }

    async fn smoke_check_gateway(
        &self,
        gateway: &GatewayConfig,
        harness: &HarnessConfig,
        protocol: &str,
        expected_models: &[String],
    ) -> CheckStatus {
        match gateway.mode {
            GatewayMode::NativeAuth => match self.check_native_auth(gateway, harness).await {
                Ok(detail) => CheckStatus::Pass { detail },
                Err(reason) => CheckStatus::Fail { reason },
            },
            GatewayMode::Proxy => match self.fetch_gateway_models(gateway, protocol).await {
                Ok(models) => {
                    if !expected_models.is_empty() {
                        let missing: Vec<&str> = expected_models
                            .iter()
                            .filter(|m| !models.contains(m.as_str()))
                            .map(String::as_str)
                            .collect();
                        if !missing.is_empty() {
                            return CheckStatus::Fail {
                                reason: format!(
                                    "proxy gateway reachable ({} models) but missing model(s): {}",
                                    models.len(),
                                    missing.join(", ")
                                ),
                            };
                        }
                    }
                    CheckStatus::Pass {
                        detail: format!(
                            "proxy gateway reachable ({} models discovered on {protocol})",
                            models.len()
                        ),
                    }
                }
                Err(reason) => CheckStatus::Fail { reason },
            },
            GatewayMode::DirectApi => {
                let Some(base_url) = gateway.base_url.as_deref() else {
                    return CheckStatus::Fail {
                        reason: "direct_api gateway missing base_url".to_string(),
                    };
                };
                let Some(key_ref) = gateway.api_key.as_ref() else {
                    return CheckStatus::Fail {
                        reason: "direct_api gateway missing api_key".to_string(),
                    };
                };
                let api_key = match self.secrets.resolve(key_ref) {
                    Ok(v) => v,
                    Err(e) => {
                        return CheckStatus::Fail {
                            reason: format!("direct_api api_key resolution failed: {e}"),
                        };
                    }
                };
                match self
                    .probe_direct_api_reachability(base_url, gateway.models_path.as_deref(), protocol, &api_key)
                    .await
                {
                    Ok(detail) => CheckStatus::Pass { detail },
                    Err(reason) => CheckStatus::Fail { reason },
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn check_gateway_for_candidate(
        &self,
        gw_name: &str,
        gateway: &GatewayConfig,
        harness: &HarnessConfig,
        protocol: &str,
        gateway_model: &str,
        models_memo: &mut HashMap<(String, String), Result<BTreeSet<String>, String>>,
        now: DateTime<Utc>,
    ) -> Result<(), (DisqualificationKind, String)> {
        match gateway.mode {
            GatewayMode::NativeAuth => self
                .check_native_auth(gateway, harness)
                .await
                .map(|_| ())
                .map_err(|reason| (DisqualificationKind::NativeAuthUnavailable, reason)),
            GatewayMode::DirectApi => {
                if gateway.base_url.as_deref().unwrap_or("").trim().is_empty() {
                    return Err((
                        DisqualificationKind::InvalidConfig,
                        format!("direct_api gateway '{gw_name}' is missing base_url"),
                    ));
                }
                let Some(key_ref) = gateway.api_key.as_ref() else {
                    return Err((
                        DisqualificationKind::SecretUnavailable,
                        format!("direct_api gateway '{gw_name}' is missing api_key SecretRef"),
                    ));
                };
                match self.secrets.resolve(key_ref) {
                    Ok(val) if !val.expose().is_empty() => {}
                    Ok(_) => {
                        return Err((
                            DisqualificationKind::SecretUnavailable,
                            format!("direct_api gateway '{gw_name}' api_key resolved empty"),
                        ));
                    }
                    Err(e) => {
                        return Err((
                            DisqualificationKind::SecretUnavailable,
                            format!("direct_api gateway '{gw_name}' api_key unavailable: {e}"),
                        ));
                    }
                }
                if gateway.models_path.is_some() {
                    let key = (gw_name.to_string(), protocol.to_string());
                    let models = match models_memo.get(&key) {
                        Some(res) => res.clone(),
                        None => {
                            let res = self.fetch_gateway_models(gateway, protocol).await;
                            self.record_gateway_models(gw_name, protocol, res.clone(), now);
                            models_memo.insert(key, res.clone());
                            res
                        }
                    };
                    let set = models
                        .map_err(|reason| (DisqualificationKind::GatewayUnreachable, reason))?;
                    if !set.contains(gateway_model) {
                        return Err((
                            DisqualificationKind::ModelNotServed,
                            format!(
                                "gateway '{gw_name}' does not list model '{gateway_model}'"
                            ),
                        ));
                    }
                }
                Ok(())
            }
            GatewayMode::Proxy => {
                let key = (gw_name.to_string(), protocol.to_string());
                let models = match models_memo.get(&key) {
                    Some(res) => res.clone(),
                    None => {
                        let res = self.fetch_gateway_models(gateway, protocol).await;
                        self.record_gateway_models(gw_name, protocol, res.clone(), now);
                        models_memo.insert(key, res.clone());
                        res
                    }
                };
                let set =
                    models.map_err(|reason| (DisqualificationKind::GatewayUnreachable, reason))?;
                if !set.contains(gateway_model) {
                    return Err((
                        DisqualificationKind::ModelNotServed,
                        format!(
                            "gateway '{gw_name}' does not list model '{gateway_model}' on {protocol} endpoint"
                        ),
                    ));
                }
                Ok(())
            }
        }
    }

    async fn check_native_auth(
        &self,
        gateway: &GatewayConfig,
        harness: &HarnessConfig,
    ) -> Result<String, String> {
        let resolved_bin = resolve_executable_path(&harness.binary).ok_or_else(|| {
            format!(
                "native_auth harness binary '{}' not found or not executable",
                harness.binary
            )
        })?;

        if let Some(auth_file) = &gateway.auth_file {
            let meta = std::fs::metadata(auth_file).map_err(|e| {
                format!(
                    "native_auth credential file '{}' unavailable: {e}",
                    auth_file.display()
                )
            })?;
            if meta.len() == 0 {
                return Err(format!(
                    "native_auth credential file '{}' is empty",
                    auth_file.display()
                ));
            }
        }

        if let Some(args) = &gateway.auth_check_args {
            let fut = tokio::process::Command::new(&resolved_bin)
                .args(args)
                .output();
            let output = tokio::time::timeout(CMD_PROBE_TIMEOUT, fut)
                .await
                .map_err(|_| {
                    format!(
                        "native_auth check '{} {}' timed out",
                        resolved_bin.display(),
                        args.join(" ")
                    )
                })?
                .map_err(|e| {
                    format!(
                        "failed executing native_auth check '{}': {e}",
                        resolved_bin.display()
                    )
                })?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                let detail = if stderr.is_empty() {
                    format!("exit status {:?}", output.status.code())
                } else {
                    stderr
                };
                return Err(format!(
                    "native_auth check failed for '{}': {detail}",
                    harness.binary
                ));
            }
        }

        Ok(format!(
            "native_auth binary '{}' ready (no key/base-URL override)",
            resolved_bin.display()
        ))
    }

    async fn fetch_gateway_models(
        &self,
        gateway: &GatewayConfig,
        protocol: &str,
    ) -> Result<BTreeSet<String>, String> {
        let base_url = gateway
            .base_url
            .as_deref()
            .map(|u| u.trim_end_matches('/'))
            .filter(|u| !u.is_empty())
            .ok_or_else(|| "gateway missing base_url".to_string())?;

        let api_key = match gateway.api_key.as_ref() {
            Some(r) => Some(
                self.secrets
                    .resolve(r)
                    .map_err(|e| format!("failed resolving gateway api_key: {e}"))?,
            ),
            None => None,
        };

        let models_path = gateway.models_path.as_deref().unwrap_or_else(|| {
            if protocol.eq_ignore_ascii_case("gemini") {
                "/v1beta/models"
            } else {
                "/v1/models"
            }
        });
        let url = format!("{base_url}/{}", models_path.trim_start_matches('/'));

        let mut req = self
            .http
            .get(&url)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(key) = api_key.as_ref() {
            let raw = key.expose();
            req = req
                .header(reqwest::header::AUTHORIZATION, format!("Bearer {raw}"))
                .header("x-api-key", raw)
                .header("x-goog-api-key", raw);
        }
        if !protocol.eq_ignore_ascii_case("gemini") {
            req = req.header("anthropic-version", "2023-06-01");
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("gateway models endpoint '{url}' unreachable: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "gateway models endpoint '{url}' returned HTTP {}",
                resp.status()
            ));
        }

        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("gateway models endpoint '{url}' returned invalid JSON: {e}"))?;

        Ok(parse_discovered_models(&body))
    }

    async fn probe_direct_api_reachability(
        &self,
        base_url: &str,
        models_path: Option<&str>,
        protocol: &str,
        api_key: &SecretValue,
    ) -> Result<String, String> {
        let base = base_url.trim_end_matches('/');
        let path = models_path.unwrap_or_else(|| {
            if protocol.eq_ignore_ascii_case("gemini") {
                "/v1beta/models"
            } else {
                "/v1/models"
            }
        });
        let url = format!("{base}/{}", path.trim_start_matches('/'));
        let raw = api_key.expose();

        let mut req = self
            .http
            .get(&url)
            .header(reqwest::header::ACCEPT, "application/json");
        match protocol.to_ascii_lowercase().as_str() {
            "anthropic" => {
                req = req
                    .header("x-api-key", raw)
                    .header("anthropic-version", "2023-06-01");
            }
            "gemini" => {
                req = req.header("x-goog-api-key", raw);
            }
            _ => {
                req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {raw}"));
            }
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("direct_api gateway '{url}' unreachable: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "direct_api gateway '{url}' returned HTTP {}",
                resp.status()
            ));
        }
        Ok(format!("direct_api gateway '{url}' reachable (HTTP {})", resp.status().as_u16()))
    }

    async fn fetch_usage_for_provider(
        &self,
        provider: &ProviderConfig,
        gateway: Option<&GatewayConfig>,
        memo: &mut HashMap<UsageSourceSpec, Result<AiUsageSnapshot, String>>,
    ) -> Result<AiUsageSnapshot, String> {
        let Some(spec) = resolve_usage_source(provider, gateway) else {
            return Err("no ai-usage source (status_url, status_file, or status_command) configured for budgeted provider".to_string());
        };

        if let Some(cached) = memo.get(&spec) {
            return cached.clone();
        }

        let result = match &spec {
            UsageSourceSpec::File(path) => fetch_usage_from_file(path),
            UsageSourceSpec::Command(cmd) => fetch_usage_from_command(cmd).await,
            UsageSourceSpec::Http { url, api_key } => {
                self.fetch_usage_from_http(url, api_key.as_ref()).await
            }
        };

        memo.insert(spec, result.clone());
        result
    }

    async fn fetch_usage_from_http(
        &self,
        url: &str,
        api_key_ref: Option<&SecretRef>,
    ) -> Result<AiUsageSnapshot, String> {
        let mut req = self
            .http
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");

        if let Some(secret_ref) = api_key_ref {
            let val = self
                .secrets
                .resolve(secret_ref)
                .map_err(|e| format!("failed resolving ai-usage status API key: {e}"))?;
            let raw = val.expose();
            req = req
                .header(reqwest::header::AUTHORIZATION, format!("Bearer {raw}"))
                .header("x-api-key", raw)
                .header("x-goog-api-key", raw);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("ai-usage HTTP endpoint '{url}' unreachable: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "ai-usage HTTP endpoint '{url}' returned HTTP {}",
                resp.status()
            ));
        }
        resp.json::<AiUsageSnapshot>()
            .await
            .map_err(|e| format!("ai-usage HTTP endpoint '{url}' returned invalid JSON: {e}"))
    }

    fn record_provider_usage(
        &self,
        provider_name: &str,
        provider_cfg: &ProviderConfig,
        model_id: &str,
        fetched: Result<AiUsageSnapshot, String>,
        now: DateTime<Utc>,
        default_max_age: u64,
    ) -> ProviderBudgetVerdict {
        let (snapshot, verdict) = match fetched {
            Ok(snap) => {
                let v = evaluate_provider_budget(
                    provider_name,
                    provider_cfg,
                    model_id,
                    Some(&snap),
                    now,
                    default_max_age,
                );
                (Some(snap), v)
            }
            Err(err) => {
                let v = if provider_cfg.is_budgeted() {
                    ProviderBudgetVerdict::Blocked {
                        reason: format!(
                            "usage status unavailable ({err}); failing closed for budgeted provider {provider_name}"
                        ),
                    }
                } else {
                    ProviderBudgetVerdict::Allowed
                };
                (None, v)
            }
        };

        let event = {
            let mut cache = self.cache.write().expect("resolver cache write");
            cache.usage_by_provider.insert(
                provider_name.to_string(),
                CachedUsageEntry {
                    fetched_at: now,
                    snapshot,
                    last_verdict: verdict.clone(),
                },
            );
            match &verdict {
                ProviderBudgetVerdict::Blocked { reason } => {
                    cache
                        .attention
                        .record_provider_blocked(provider_name, reason.clone(), now)
                }
                ProviderBudgetVerdict::Allowed => {
                    cache
                        .attention
                        .record_provider_healthy(provider_name, "quota_reset", now)
                }
            }
        };

        if let Some(ev) = event {
            self.dispatch_budget_events(vec![ev]);
        }

        verdict
    }

    fn record_gateway_models(
        &self,
        gw_name: &str,
        protocol: &str,
        res: Result<BTreeSet<String>, String>,
        now: DateTime<Utc>,
    ) {
        let entry = match res {
            Ok(models) => CachedGatewayEntry {
                fetched_at: now,
                reachable: true,
                models,
                error: None,
            },
            Err(err) => CachedGatewayEntry {
                fetched_at: now,
                reachable: false,
                models: BTreeSet::new(),
                error: Some(err),
            },
        };
        let mut cache = self.cache.write().expect("resolver cache write");
        cache
            .gateway_by_key
            .insert((gw_name.to_string(), protocol.to_string()), entry);
    }

    fn dispatch_budget_events(&self, events: Vec<BudgetEvent>) {
        let mut any_resumed = false;
        for ev in events {
            match &ev {
                BudgetEvent::Paused { provider, reason } => {
                    tracing::warn!(
                        provider = %provider,
                        reason = %reason,
                        "budgeted provider paused behind deduplicated budget_cap Attention Item"
                    );
                }
                BudgetEvent::Resumed {
                    provider,
                    resolution,
                } => {
                    any_resumed = true;
                    tracing::info!(
                        provider = %provider,
                        resolution = %resolution,
                        "budgeted provider auto-resumed; clearing budget_cap Attention Item"
                    );
                }
            }
            let _ = self.budget_events_tx.send(ev);
        }
        if any_resumed {
            self.resume_notify.notify_waiters();
        }
    }
}

fn resolve_usage_source(
    provider: &ProviderConfig,
    gateway: Option<&GatewayConfig>,
) -> Option<UsageSourceSpec> {
    if let Some(path) = &provider.status_file {
        return Some(UsageSourceSpec::File(path.clone()));
    }
    if let Some(cmd) = &provider.status_command {
        return Some(UsageSourceSpec::Command(cmd.clone()));
    }
    if let Some(url) = &provider.status_url {
        let key = provider
            .status_api_key
            .clone()
            .or_else(|| gateway.and_then(|g| g.status_api_key.clone()))
            .or_else(|| gateway.and_then(|g| g.api_key.clone()));
        return Some(UsageSourceSpec::Http {
            url: url.clone(),
            api_key: key,
        });
    }

    let gw = gateway?;
    if let Some(path) = &gw.status_file {
        return Some(UsageSourceSpec::File(path.clone()));
    }
    if let Some(cmd) = &gw.status_command {
        return Some(UsageSourceSpec::Command(cmd.clone()));
    }
    if let Some(url) = &gw.status_url {
        let key = gw.status_api_key.clone().or_else(|| gw.api_key.clone());
        return Some(UsageSourceSpec::Http {
            url: url.clone(),
            api_key: key,
        });
    }
    None
}

fn fetch_usage_from_file(path: &Path) -> Result<AiUsageSnapshot, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("ai-usage file '{}' unreadable: {e}", path.display()))?;
    serde_json::from_str::<AiUsageSnapshot>(&raw)
        .map_err(|e| format!("ai-usage file '{}' contains invalid JSON: {e}", path.display()))
}

async fn fetch_usage_from_command(cmd: &str) -> Result<AiUsageSnapshot, String> {
    let fut = if cfg!(windows) {
        tokio::process::Command::new("cmd")
            .args(["/C", cmd])
            .output()
    } else {
        tokio::process::Command::new("sh")
            .args(["-c", cmd])
            .output()
    };
    let output = tokio::time::timeout(CMD_PROBE_TIMEOUT, fut)
        .await
        .map_err(|_| format!("ai-usage command '{cmd}' timed out"))?
        .map_err(|e| format!("failed executing ai-usage command '{cmd}': {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "ai-usage command failed (exit {:?}): {stderr}",
            output.status.code()
        ));
    }
    serde_json::from_slice::<AiUsageSnapshot>(&output.stdout)
        .map_err(|e| format!("ai-usage command produced invalid JSON: {e}"))
}

fn parse_discovered_models(body: &serde_json::Value) -> BTreeSet<String> {
    let mut models = BTreeSet::new();
    if let Some(arr) = body.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item.get("id").and_then(|v| v.as_str())
                && !id.is_empty()
            {
                models.insert(id.to_string());
            }
        }
    }
    if let Some(arr) = body.get("models").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(name) = item.get("name").and_then(|v| v.as_str())
                && !name.is_empty()
            {
                models.insert(name.to_string());
                if let Some(stripped) = name.strip_prefix("models/") {
                    models.insert(stripped.to_string());
                }
            }
        }
    }
    models
}

fn provider_models(config: &DaemonConfig, provider_name: &str) -> Vec<String> {
    let mut models = Vec::new();
    for route in config.routes.values() {
        if route.provider != provider_name {
            continue;
        }
        for entry in route
            .tiers
            .standard
            .iter()
            .chain(route.tiers.strong.iter())
        {
            let m = entry
                .gateway_model
                .clone()
                .unwrap_or_else(|| entry.model.clone());
            if !models.contains(&m) {
                models.push(m);
            }
        }
    }
    models
}

fn evaluate_provider_across_models(
    provider_name: &str,
    provider_cfg: &ProviderConfig,
    models: &[String],
    snapshot: Option<&AiUsageSnapshot>,
    now: DateTime<Utc>,
    default_max_age: u64,
) -> ProviderBudgetVerdict {
    if models.is_empty() {
        return evaluate_provider_budget(
            provider_name,
            provider_cfg,
            "",
            snapshot,
            now,
            default_max_age,
        );
    }
    let mut last_blocked = None;
    for model in models {
        match evaluate_provider_budget(
            provider_name,
            provider_cfg,
            model,
            snapshot,
            now,
            default_max_age,
        ) {
            ProviderBudgetVerdict::Allowed => return ProviderBudgetVerdict::Allowed,
            blocked => last_blocked = Some(blocked),
        }
    }
    last_blocked.unwrap_or(ProviderBudgetVerdict::Allowed)
}

fn default_protocol_for_harness(harness_name: &str) -> &'static str {
    match harness_name {
        "agy" => "gemini",
        "codex" => "openai",
        "pi" => "pi-rpc",
        _ => "anthropic",
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn resolve_executable_path(binary: &str) -> Option<PathBuf> {
    let path = Path::new(binary);
    if path.components().count() > 1 || path.is_absolute() {
        return is_executable_file(path).then(|| path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Convenience helper for standalone CLI `agent-workflows smoke` without a running Daemon.
pub async fn run_standalone_smoke(
    config: &DaemonConfig,
    req: &SmokeRequest,
    repo_config: Option<&RepoConfig>,
    clock: Arc<dyn Clock>,
    secrets: Arc<SecretResolver>,
) -> SmokeReport {
    let svc = RouteResolverService::new(clock, secrets);
    svc.run_smoke(config, req, repo_config).await
}

/// Helper to read effective routing strategy for a project.
pub fn effective_route_strategy(
    daemon: &DaemonConfig,
    repo_config: Option<&RepoConfig>,
    project_id: Option<&str>,
) -> RouteStrategy {
    project_id
        .and_then(|id| daemon.projects.get(id))
        .and_then(|p| p.routing.strategy)
        .or_else(|| repo_config.and_then(|r| r.routing.strategy))
        .or(daemon.defaults.routing.strategy)
        .unwrap_or(daemon.routing.strategy)
}
