use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use aw_core::config::{ConfigPatch, DaemonConfig};
use aw_core::routing::{AttentionKind, AttentionStatus, ModelTier};
use aw_core::secrets::{FileSecretStore, KeychainWithFallbackStore, SecretResolver, SecretStore};
use aw_core::Clock;
use aw_daemon::api::{
    AttentionListResponse, ResolveRouteRequest, ResolveRouteResponse, RoutingStatusResponse,
};
use aw_daemon::routing::{GatewayLaunchPolicy, RouteResolverService};
use aw_daemon::{Daemon, DaemonClient, DaemonLaunchOptions};
use chrono::{DateTime, Utc};
use http::StatusCode;
use serde_json::json;
use tempfile::TempDir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[derive(Debug, Clone)]
struct TestClock(Arc<RwLock<DateTime<Utc>>>);

impl TestClock {
    fn new(ts: &str) -> Self {
        let parsed = DateTime::parse_from_rfc3339(ts)
            .unwrap()
            .with_timezone(&Utc);
        Self(Arc::new(RwLock::new(parsed)))
    }

    fn advance_secs(&self, secs: i64) {
        let mut g = self.0.write().unwrap();
        *g += chrono::Duration::seconds(secs);
    }
}

impl Clock for TestClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.read().unwrap()
    }
}

fn write_script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).expect("write script");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("chmod +x");
    p
}

fn make_test_resolver(
    dir: &TempDir,
    clock: TestClock,
) -> (Arc<dyn SecretStore>, RouteResolverService) {
    let store: Arc<dyn SecretStore> = Arc::new(KeychainWithFallbackStore::headless_only(
        FileSecretStore::new(dir.path().join("secrets.toml")),
    ));
    let secret_resolver = Arc::new(SecretResolver::new(store.clone()));
    let svc = RouteResolverService::new(Arc::new(clock), secret_resolver);
    (store, svc)
}

#[tokio::test]
async fn proxy_gateway_discovers_v1_and_v1beta_models_and_disqualifies_unlisted_models() {
    aw_core::init_tls_provider();
    let dir = TempDir::new().unwrap();
    let clock = TestClock::new("2026-06-01T12:00:00Z");
    let (store, resolver) = make_test_resolver(&dir, clock.clone());
    store.set("proxy_key", "secret-proxy-token").unwrap();

    let proxy = MockServer::start().await;
    // /v1/models lists claude-sonnet-5-5 (anthropic protocol)
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", "Bearer secret-proxy-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "claude-sonnet-5-5" }]
        })))
        .mount(&proxy)
        .await;

    // /v1beta/models returns 404 (gemini protocol unavailable on proxy)
    Mock::given(method("GET"))
        .and(path("/v1beta/models"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&proxy)
        .await;

    let daemon_toml = format!(
        r#"
schema = 1
[harnesses.claude]
binary = "/bin/sh"
protocol = "anthropic"
[harnesses.agy]
binary = "/bin/sh"
protocol = "gemini"

[gateways.cliproxyapi]
mode = "proxy"
base_url = "{uri}"
api_key = "keychain:proxy_key"

[providers.anthropic]
gateway = "cliproxyapi"
[providers.antigravity]
gateway = "cliproxyapi"

[routes."claude:anthropic"]
harness = "claude"
provider = "anthropic"
gateway = "cliproxyapi"
available_models = ["claude-sonnet-5-5"]
[[routes."claude:anthropic".tiers.standard]]
model = "claude-sonnet-5-5"
effort = "high"

[routes."agy:antigravity"]
harness = "agy"
provider = "antigravity"
gateway = "cliproxyapi"
available_models = ["gemini-4-carbon-high"]
[[routes."agy:antigravity".tiers.standard]]
model = "gemini-4-carbon-high"
gateway_model = "gemini-4-carbon"
effort = "high"

[routing]
enabled_routes = ["claude:anthropic", "agy:antigravity"]
strategy = "uniform"
"#,
        uri = proxy.uri()
    );
    let cfg = DaemonConfig::from_toml_str(&daemon_toml).unwrap();

    let res = resolver
        .resolve_for_dequeue(
            &cfg,
            &ResolveRouteRequest {
                tier: ModelTier::Standard,
                project_id: None,
                route_override: None,
                deterministic_seed: Some(0),
            },
            None,
        )
        .await;

    let selected = res.selected.expect("claude:anthropic should be selected");
    assert_eq!(selected.route_id, "claude:anthropic");
    assert_eq!(selected.model, "claude-sonnet-5-5");
    assert!(
        res.disqualifications
            .iter()
            .any(|d| d.route_id == "agy:antigravity"),
        "agy:antigravity should be disqualified because /v1beta/models returned 404"
    );

    // Now mount a fresh mock server where /v1beta/models DOES serve models/gemini-4-carbon
    let proxy2 = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1beta/models"))
        .and(header("x-goog-api-key", "secret-proxy-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{ "name": "models/gemini-4-carbon" }]
        })))
        .mount(&proxy2)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": []
        })))
        .mount(&proxy2)
        .await;

    let cfg2 = DaemonConfig::from_toml_str(&daemon_toml.replace(&proxy.uri(), &proxy2.uri())).unwrap();
    let res2 = resolver
        .resolve_for_dequeue(
            &cfg2,
            &ResolveRouteRequest {
                tier: ModelTier::Standard,
                project_id: None,
                route_override: None,
                deterministic_seed: Some(0),
            },
            None,
        )
        .await;
    let selected2 = res2.selected.expect("agy:antigravity should be selected");
    assert_eq!(selected2.route_id, "agy:antigravity");
    assert_eq!(selected2.gateway_model, "gemini-4-carbon");
}

#[tokio::test]
async fn native_auth_verifies_binary_and_auth_check_with_zero_key_or_base_url_override() {
    let dir = TempDir::new().unwrap();
    let clock = TestClock::new("2026-06-01T12:00:00Z");
    let (_store, resolver) = make_test_resolver(&dir, clock);

    let ok_bin = write_script(
        dir.path(),
        "claude-ok",
        "#!/bin/sh\nif [ \"$1\" = \"auth\" ] && [ \"$2\" = \"status\" ]; then exit 0; fi\nexit 1\n",
    );
    let logged_out_bin = write_script(
        dir.path(),
        "claude-logged-out",
        "#!/bin/sh\necho 'not logged in' >&2\nexit 1\n",
    );

    let cfg = DaemonConfig::from_toml_str(&format!(
        r#"
schema = 1
[harnesses.claude_ok]
binary = "{ok}"
protocol = "anthropic"
[harnesses.claude_out]
binary = "{out}"
protocol = "anthropic"

[gateways.native_ok]
mode = "native_auth"
auth_check_args = ["auth", "status"]
[gateways.native_out]
mode = "native_auth"
auth_check_args = ["auth", "status"]

[providers.p_ok]
gateway = "native_ok"
[providers.p_out]
gateway = "native_out"

[routes."claude:ok"]
harness = "claude_ok"
provider = "p_ok"
gateway = "native_ok"
[[routes."claude:ok".tiers.standard]]
model = "claude-sonnet-5-5"

[routes."claude:out"]
harness = "claude_out"
provider = "p_out"
gateway = "native_out"
[[routes."claude:out".tiers.standard]]
model = "claude-sonnet-5-5"

[routing]
enabled_routes = ["claude:out", "claude:ok"]
"#,
        ok = ok_bin.display(),
        out = logged_out_bin.display()
    ))
    .unwrap();

    let res = resolver
        .resolve_for_dequeue(
            &cfg,
            &ResolveRouteRequest {
                tier: ModelTier::Standard,
                project_id: None,
                route_override: None,
                deterministic_seed: Some(0),
            },
            None,
        )
        .await;

    let selected = res.selected.expect("native_ok route should be selected");
    assert_eq!(selected.route_id, "claude:ok");
    assert_eq!(selected.launch_policy, GatewayLaunchPolicy::NativeAuth);
    assert!(
        res.disqualifications
            .iter()
            .any(|d| d.route_id == "claude:out" && d.reason.contains("not logged in")),
        "logged out native_auth route should be disqualified: {:?}",
        res.disqualifications
    );
}

#[tokio::test]
async fn budgeted_providers_fail_closed_across_http_file_and_command_sources_and_staleness() {
    aw_core::init_tls_provider();
    let dir = TempDir::new().unwrap();
    let clock = TestClock::new("2026-06-01T12:00:00Z");
    let now_ms = clock.now().timestamp_millis();
    let (store, resolver) = make_test_resolver(&dir, clock.clone());
    store.set("api_key", "sk-direct-123").unwrap();

    // 1. HTTP ai-usage source (over cap -> fails closed)
    let usage_http = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/status"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "generatedAt": now_ms - 10_000,
            "providers": [{ "id": "prov_http", "auth": "ok", "usedPercent": 92.0 }]
        })))
        .mount(&usage_http)
        .await;

    // 2. File ai-usage source (under cap initially, becomes stale when clock advances!)
    let usage_file = dir.path().join("usage.json");
    std::fs::write(
        &usage_file,
        serde_json::to_string(&json!({
            "generatedAt": now_ms - 5_000,
            "providers": [{ "id": "prov_file", "auth": "ok", "usedPercent": 35.0 }]
        }))
        .unwrap(),
    )
    .unwrap();

    // 3. Host command ai-usage source (under cap!)
    let usage_cmd_script = write_script(
        dir.path(),
        "usage-cmd.sh",
        &format!(
            "#!/bin/sh\ncat <<'EOF'\n{{\"generatedAt\":{},\"providers\":[{{\"id\":\"prov_cmd\",\"auth\":\"ok\",\"balance\":{{\"spentUsd\":25.0}}}}]}}\nEOF\n",
            now_ms - 5_000
        ),
    );

    let cfg = DaemonConfig::from_toml_str(&format!(
        r#"
schema = 1
[harnesses.claude]
binary = "/bin/sh"
protocol = "anthropic"

[gateways.direct]
mode = "direct_api"
base_url = "https://api.anthropic.com"
api_key = "keychain:api_key"

[providers.prov_http]
gateway = "direct"
max_percent = 90
max_usage_age_seconds = 60
status_url = "{http_url}/status"

[providers.prov_file]
gateway = "direct"
max_percent = 90
max_usage_age_seconds = 60
status_file = "{file_path}"

[providers.prov_cmd]
gateway = "direct"
max_usd = 90
max_usage_age_seconds = 60
status_command = "{cmd_path}"

[providers.prov_missing_source]
gateway = "direct"
max_percent = 90

[routes."r:http"]
harness = "claude"
provider = "prov_http"
gateway = "direct"
priority = 1
[[routes."r:http".tiers.standard]]
model = "claude-sonnet-5-5"

[routes."r:missing"]
harness = "claude"
provider = "prov_missing_source"
gateway = "direct"
priority = 2
[[routes."r:missing".tiers.standard]]
model = "claude-sonnet-5-5"

[routes."r:file"]
harness = "claude"
provider = "prov_file"
gateway = "direct"
priority = 3
[[routes."r:file".tiers.standard]]
model = "claude-sonnet-5-5"

[routes."r:cmd"]
harness = "claude"
provider = "prov_cmd"
gateway = "direct"
priority = 4
[[routes."r:cmd".tiers.standard]]
model = "claude-sonnet-5-5"

[routing]
enabled_routes = ["r:http", "r:missing", "r:file", "r:cmd"]
strategy = "priority"
"#,
        http_url = usage_http.uri(),
        file_path = usage_file.display(),
        cmd_path = usage_cmd_script.display(),
    ))
    .unwrap();

    // Priority 1 (http: 92% >= 90%) & Priority 2 (missing ai-usage source) fail closed -> picks Priority 3 (file)!
    let res1 = resolver
        .resolve_for_dequeue(
            &cfg,
            &ResolveRouteRequest {
                tier: ModelTier::Standard,
                project_id: None,
                route_override: None,
                deterministic_seed: None,
            },
            None,
        )
        .await;
    assert_eq!(res1.selected.as_ref().unwrap().route_id, "r:file");
    assert_eq!(res1.disqualifications.len(), 2);

    // Advance FakeClock by 120s -> BOTH file & cmd snapshots become stale (> 60s) -> ALL routes fail closed!
    clock.advance_secs(120);
    let res2 = resolver
        .resolve_for_dequeue(
            &cfg,
            &ResolveRouteRequest {
                tier: ModelTier::Standard,
                project_id: None,
                route_override: None,
                deterministic_seed: None,
            },
            None,
        )
        .await;
    assert!(
        res2.selected.is_none(),
        "stale usage snapshots must fail closed for all budgeted providers"
    );
    assert!(
        res2.disqualifications
            .iter()
            .filter(|d| d.reason.contains("stale"))
            .count()
            >= 2
    );
}

#[tokio::test]
async fn daemon_emits_deduplicated_budget_cap_attention_and_auto_resumes_on_reset_or_config_patch()
{
    aw_core::init_tls_provider();
    let dir = TempDir::new().unwrap();
    let clock = TestClock::new("2026-06-01T12:00:00Z");
    let now_ms = clock.now().timestamp_millis();

    let usage_file = dir.path().join("ai-usage.json");
    // Start OVER cap (95% >= 90%)
    std::fs::write(
        &usage_file,
        serde_json::to_string(&json!({
            "generatedAt": now_ms - 5_000,
            "providers": [{ "id": "anthropic", "auth": "ok", "usedPercent": 95.0 }]
        }))
        .unwrap(),
    )
    .unwrap();

    let daemon_toml = format!(
        r#"schema = 1

[harnesses.claude]
binary = "/bin/sh"
protocol = "anthropic"

[gateways.anthropic_direct]
mode = "direct_api"
base_url = "https://api.anthropic.com"
api_key = "keychain:anthropic_key"

[providers.anthropic]
gateway = "anthropic_direct"
max_percent = 90
max_usage_age_seconds = 300
status_file = "{usage_file}"

[routes."claude:anthropic"]
harness = "claude"
provider = "anthropic"
gateway = "anthropic_direct"
[[routes."claude:anthropic".tiers.standard]]
model = "claude-sonnet-5-5"

[routing]
enabled_routes = ["claude:anthropic"]
strategy = "uniform"
"#,
        usage_file = usage_file.display()
    );

    let config_path = dir.path().join("daemon.toml");
    std::fs::write(&config_path, &daemon_toml).unwrap();
    let socket_path = dir.path().join("d.sock");
    let data_dir = dir.path().join("data");

    let mut opts = DaemonLaunchOptions::new(config_path, socket_path.clone(), data_dir);
    opts.clock = Arc::new(clock.clone());
    opts.headless_secrets_only = true;
    opts.enable_signals = false;
    opts.enable_file_watch = false;
    opts.enable_routing_poller = false;

    let daemon = Daemon::start(opts).await.expect("start daemon");
    daemon
        .state()
        .secret_store()
        .set("anthropic_key", "sk-real-key-hidden")
        .unwrap();
    let client = DaemonClient::unix(&socket_path);

    // Subscribe to auto-resume notification BEFORE triggering pause
    let resume_notified = daemon.state().route_resolver().resume_notifier();

    // Call resolve TWICE while over cap -> both fail closed, ONE deduplicated budget_cap Attention Item
    for _ in 0..2 {
        let resp = client
            .post_json(
                "/api/v1/routing/resolve",
                &ResolveRouteRequest {
                    tier: ModelTier::Standard,
                    project_id: None,
                    route_override: None,
                    deterministic_seed: Some(0),
                },
            )
            .await
            .unwrap();
        assert_eq!(resp.status, StatusCode::OK);
        let body: ResolveRouteResponse = resp.json().unwrap();
        assert!(body.selected.is_none());
    }

    let attn: AttentionListResponse = client
        .get("/api/v1/attention")
        .await
        .unwrap()
        .json()
        .unwrap();
    let open_budget: Vec<_> = attn
        .items
        .iter()
        .filter(|i| i.kind == AttentionKind::BudgetCap && i.status == AttentionStatus::Open)
        .collect();
    assert_eq!(
        open_budget.len(),
        1,
        "must emit strictly ONE deduplicated budget_cap Attention Item"
    );

    let routing_status: RoutingStatusResponse = client
        .get("/api/v1/routing/status")
        .await
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(
        routing_status.budget_paused_providers,
        vec!["anthropic".to_string()]
    );

    // 1. Auto-resume via CONFIG PATCH raising max_percent from 90 -> 98!
    let etag = client
        .get("/api/v1/config")
        .await
        .unwrap()
        .etag()
        .unwrap()
        .to_string();
    let mut set = BTreeMap::new();
    set.insert("providers.anthropic.max_percent".to_string(), json!(98.0));
    let waiter = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(2), resume_notified.notified()).await
    });
    tokio::task::yield_now().await;

    let patch_resp = client
        .patch_json("/api/v1/config", &ConfigPatch { set, unset: vec![] }, Some(&etag))
        .await
        .unwrap();
    assert_eq!(patch_resp.status, StatusCode::OK);

    waiter
        .await
        .unwrap()
        .expect("config update raising cap must auto-resume paused waiters");

    let attn_after_patch: AttentionListResponse = client
        .get("/api/v1/attention")
        .await
        .unwrap()
        .json()
        .unwrap();
    assert!(
        attn_after_patch
            .items
            .iter()
            .all(|i| i.status == AttentionStatus::Resolved),
        "budget_cap item should auto-resolve after config cap increase"
    );

    // 2. Now exceed the new 98% cap (99%), then simulate QUOTA RESET (back to 10%) -> auto-resumes!
    std::fs::write(
        &usage_file,
        serde_json::to_string(&json!({
            "generatedAt": now_ms - 2_000,
            "providers": [{ "id": "anthropic", "auth": "ok", "usedPercent": 99.0 }]
        }))
        .unwrap(),
    )
    .unwrap();
    let blocked: ResolveRouteResponse = client
        .post_json(
            "/api/v1/routing/resolve",
            &ResolveRouteRequest {
                tier: ModelTier::Standard,
                project_id: None,
                route_override: None,
                deterministic_seed: Some(0),
            },
        )
        .await
        .unwrap()
        .json()
        .unwrap();
    assert!(blocked.selected.is_none());

    let resume_notified2 = daemon.state().route_resolver().resume_notifier();
    let waiter2 = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(2), resume_notified2.notified()).await
    });
    tokio::task::yield_now().await;

    // Quota resets to 10%!
    std::fs::write(
        &usage_file,
        serde_json::to_string(&json!({
            "generatedAt": now_ms - 1_000,
            "providers": [{ "id": "anthropic", "auth": "ok", "usedPercent": 10.0 }]
        }))
        .unwrap(),
    )
    .unwrap();

    let resumed: ResolveRouteResponse = client
        .post_json(
            "/api/v1/routing/resolve",
            &ResolveRouteRequest {
                tier: ModelTier::Standard,
                project_id: None,
                route_override: None,
                deterministic_seed: Some(0),
            },
        )
        .await
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(resumed.selected.unwrap().route_id, "claude:anthropic");
    waiter2
        .await
        .unwrap()
        .expect("quota reset must auto-resume paused waiters");

    daemon.shutdown().await;
}

#[tokio::test]
async fn background_poller_warms_cache_and_dequeue_recheck_catches_mid_poll_exhaustion_and_prepares_loopback_launch()
{
    aw_core::init_tls_provider();
    let dir = TempDir::new().unwrap();
    let clock = TestClock::new("2026-06-01T12:00:00Z");
    let now_ms = clock.now().timestamp_millis();

    let raw_upstream_key = "sk-proxy-ultra-secret-value";
    let proxy = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", format!("Bearer {raw_upstream_key}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "claude-sonnet-5-5" }]
        })))
        .mount(&proxy)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", raw_upstream_key))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"ok":true}"#))
        .mount(&proxy)
        .await;

    let usage_file = dir.path().join("usage.json");
    std::fs::write(
        &usage_file,
        serde_json::to_string(&json!({
            "generatedAt": now_ms - 5_000,
            "providers": [{ "id": "anthropic", "auth": "ok", "usedPercent": 20.0 }]
        }))
        .unwrap(),
    )
    .unwrap();

    let repo_dir = dir.path().join("demo-repo");
    std::fs::create_dir_all(repo_dir.join(".agent-workflows")).unwrap();
    // Project attempts to allow claude:anthropic and a disallowed route
    std::fs::write(
        repo_dir.join(".agent-workflows/config.toml"),
        "schema = 1\n[routes]\nenabled = [\"claude:anthropic\", \"nonexistent:route\"]\n",
    )
    .unwrap();

    let daemon_toml = format!(
        r#"schema = 1
[harnesses.claude]
binary = "/bin/sh"
protocol = "anthropic"

[gateways.cliproxyapi]
mode = "proxy"
base_url = "{uri}"
api_key = "keychain:proxy_key"
status_file = "{usage}"

[providers.anthropic]
gateway = "cliproxyapi"
max_percent = 90
max_usage_age_seconds = 60

[routes."claude:anthropic"]
harness = "claude"
provider = "anthropic"
gateway = "cliproxyapi"
[[routes."claude:anthropic".tiers.standard]]
model = "claude-sonnet-5-5"

[routing]
enabled_routes = ["claude:anthropic"]
poll_interval_seconds = 300

[projects.demo]
path = "{repo}"
"#,
        uri = proxy.uri(),
        usage = usage_file.display(),
        repo = repo_dir.display(),
    );

    let config_path = dir.path().join("daemon.toml");
    std::fs::write(&config_path, &daemon_toml).unwrap();
    let socket_path = dir.path().join("d.sock");
    let data_dir = dir.path().join("data");

    let mut opts = DaemonLaunchOptions::new(config_path, socket_path.clone(), data_dir);
    opts.clock = Arc::new(clock.clone());
    opts.headless_secrets_only = true;
    opts.enable_signals = false;
    opts.enable_file_watch = false;
    opts.enable_routing_poller = true;
    opts.routing_poll_interval = Some(Duration::from_secs(300));

    let daemon = Daemon::start(opts).await.expect("start daemon");
    daemon
        .state()
        .secret_store()
        .set("proxy_key", raw_upstream_key)
        .unwrap();

    // Trigger warm poll cycle explicitly so cache is guaranteed populated
    let cfg = daemon.state().snapshot().config;
    daemon.state().route_resolver().poll_once(&cfg).await;

    let client = DaemonClient::unix(&socket_path);
    let status: RoutingStatusResponse = client
        .get("/api/v1/routing/status")
        .await
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(status.providers[0].provider, "anthropic");
    assert!(status.providers[0].healthy);
    assert_eq!(status.gateways[0].discovered_models, 1);

    // Prepare launch through Daemon's loopback forwarder -> child env gets ephemeral token only!
    let forwarder = daemon.state().forwarder().expect("daemon forwarder active");
    let repo_cfg = daemon.state().load_project_repo_config(&repo_dir);
    let prepared = daemon
        .state()
        .route_resolver()
        .resolve_and_prepare_launch(
            &cfg,
            &ResolveRouteRequest {
                tier: ModelTier::Standard,
                project_id: Some("demo".to_string()),
                route_override: None,
                deterministic_seed: Some(0),
            },
            repo_cfg.as_ref(),
            "stage-run-99",
            &forwarder,
            Some(Duration::from_secs(120)),
        )
        .await
        .expect("prepare launch");
    let child_env = prepared.harness_env_vars();
    let child_base = child_env.get("ANTHROPIC_BASE_URL").unwrap();
    let child_tok = child_env.get("ANTHROPIC_API_KEY").unwrap();
    assert!(child_base.starts_with("http://127.0.0.1:"));
    assert_ne!(child_tok, raw_upstream_key);

    // Child Harness calls loopback URL with ephemeral token -> upstream receives raw_upstream_key!
    let http = reqwest::Client::new();
    let fwd_resp = http
        .post(format!("{child_base}/v1/messages"))
        .header("x-api-key", child_tok)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(fwd_resp.status(), StatusCode::OK);

    // Mid-poll exhaustion (before the 300s poller fires again!): overwrite usage file to 95%
    std::fs::write(
        &usage_file,
        serde_json::to_string(&json!({
            "generatedAt": now_ms - 1_000,
            "providers": [{ "id": "anthropic", "auth": "ok", "usedPercent": 95.0 }]
        }))
        .unwrap(),
    )
    .unwrap();

    // Strict dequeue-time freshness recheck MUST catch 95% immediately instead of trusting warm cache!
    let dequeue: ResolveRouteResponse = client
        .post_json(
            "/api/v1/routing/resolve",
            &ResolveRouteRequest {
                tier: ModelTier::Standard,
                project_id: Some("demo".to_string()),
                route_override: None,
                deterministic_seed: Some(0),
            },
        )
        .await
        .unwrap()
        .json()
        .unwrap();
    assert!(
        dequeue.selected.is_none(),
        "strict dequeue-time freshness recheck must fail closed on mid-poll cap exhaustion"
    );
    assert!(
        dequeue
            .disqualifications
            .iter()
            .any(|d| d.route_id == "nonexistent:route"),
        "narrowing-only project allowlist must record disallowed route"
    );

    daemon.shutdown().await;
}
