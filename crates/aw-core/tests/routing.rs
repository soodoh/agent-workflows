use std::collections::BTreeMap;

use aw_core::config::{
    ConfigMutationScope, ConfigPatch, DaemonConfig, PatchError, RepoConfig, RouteStrategy,
    apply_daemon_config_patch,
};
use aw_core::routing::{
    AiUsageSnapshot, AttentionKind, AttentionStatus, BudgetAttentionTracker, BudgetEvent,
    ModelTier, ProviderBudgetVerdict, ResolvedCandidate, RouteCandidateInput,
    effective_enabled_routes, evaluate_provider_budget, select_candidate,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::json;

fn ts(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .expect("valid timestamp")
        .with_timezone(&Utc)
}

#[test]
fn native_auth_gateway_forbids_api_key_and_base_url_overrides() {
    let with_url = r#"
schema = 1
[gateways.local_claude]
mode = "native_auth"
base_url = "https://api.anthropic.com"
"#;
    assert!(DaemonConfig::from_toml_str(with_url).is_err());

    let with_key = r#"
schema = 1
[gateways.local_claude]
mode = "native_auth"
api_key = "env:ANTHROPIC_API_KEY"
"#;
    assert!(DaemonConfig::from_toml_str(with_key).is_err());

    let valid = r#"
schema = 1
[gateways.local_claude]
mode = "native_auth"
auth_check_args = ["auth", "status"]
"#;
    assert!(DaemonConfig::from_toml_str(valid).is_ok());
}

#[test]
fn remote_api_blocks_mutating_host_usage_commands_and_files() {
    let base = r#"
schema = 1
[gateways.proxy]
mode = "proxy"
base_url = "http://127.0.0.1:9443"
api_key = "keychain:proxy_key"

[providers.anthropic]
gateway = "proxy"
max_percent = 90
"#;

    for (path, val) in [
        ("gateways.proxy.status_command", json!("cat /etc/passwd")),
        ("gateways.proxy.status_file", json!("/etc/shadow")),
        ("gateways.proxy.auth_file", json!("/etc/passwd")),
        ("providers.anthropic.status_command", json!("id")),
        ("providers.anthropic.status_file", json!("/etc/shadow")),
    ] {
        let mut set = BTreeMap::new();
        set.insert(path.to_string(), val);
        let err = apply_daemon_config_patch(
            base,
            &ConfigPatch { set, unset: vec![] },
            ConfigMutationScope::RemoteApi,
        )
        .expect_err("remote mutation of host-only field must be forbidden");
        assert!(
            matches!(err, PatchError::RemoteMutationForbidden(_)),
            "expected RemoteMutationForbidden for {path}, got {err:?}"
        );
    }
}

#[test]
fn project_routes_enabled_allowlist_is_strictly_narrowing_only() {
    let daemon = DaemonConfig::from_toml_str(
        r#"
schema = 1
[harnesses.claude]
binary = "/usr/bin/claude"
[harnesses.agy]
binary = "/usr/bin/agy"
[harnesses.codex]
binary = "/usr/bin/codex"

[gateways.gw]
mode = "proxy"
base_url = "http://127.0.0.1:9443"

[providers.anthropic]
gateway = "gw"
[providers.antigravity]
gateway = "gw"
[providers.openai]
gateway = "gw"

[routes."claude:anthropic"]
harness = "claude"
provider = "anthropic"
gateway = "gw"
[routes."agy:antigravity"]
harness = "agy"
provider = "antigravity"
gateway = "gw"
[routes."codex:openai"]
harness = "codex"
provider = "openai"
gateway = "gw"

[routing]
enabled_routes = ["claude:anthropic", "agy:antigravity"]
"#,
    )
    .expect("valid daemon config");

    // 1. Repo attempts to narrow to claude:anthropic AND widen to codex:openai (not daemon-enabled)
    let repo = RepoConfig::from_toml_str(
        r#"
schema = 1
[routes]
enabled = ["claude:anthropic", "codex:openai"]
"#,
    )
    .expect("valid repo config");

    let narrowed = effective_enabled_routes(&daemon, Some(&repo), None);
    assert_eq!(narrowed.allowed, vec!["claude:anthropic".to_string()]);
    assert_eq!(narrowed.disallowed_by_daemon, vec!["codex:openai".to_string()]);

    // 2. Explicit empty allowlist fails closed with zero routes
    let empty_repo = RepoConfig::from_toml_str("schema = 1\n[routes]\nenabled = []\n").unwrap();
    let empty = effective_enabled_routes(&daemon, Some(&empty_repo), None);
    assert!(empty.allowed.is_empty());

    // 3. No project allowlist inherits Daemon's enabled_routes
    let inherited = effective_enabled_routes(&daemon, None, None);
    assert_eq!(
        inherited.allowed,
        vec!["claude:anthropic".to_string(), "agy:antigravity".to_string()]
    );
}

#[test]
fn budgeted_provider_fails_closed_on_missing_stale_auth_or_over_cap_and_handles_scoped_reset_windows()
{
    let now = ts("2026-06-01T12:00:00Z");
    let now_ms = now.timestamp_millis();

    let budgeted_anthropic = aw_core::config::ProviderConfig {
        gateway: "gw".to_string(),
        max_percent: Some(90.0),
        max_usd: None,
        max_usage_age_seconds: Some(1800),
        ..Default::default()
    };
    let unbudgeted = aw_core::config::ProviderConfig {
        gateway: "gw".to_string(),
        ..Default::default()
    };

    // 1. Missing snapshot fails closed for budgeted, passes for unbudgeted
    assert!(matches!(
        evaluate_provider_budget("anthropic", &budgeted_anthropic, "claude-opus-5-5", None, now, 1800),
        ProviderBudgetVerdict::Blocked { .. }
    ));
    assert_eq!(
        evaluate_provider_budget("local", &unbudgeted, "claude-opus-5-5", None, now, 1800),
        ProviderBudgetVerdict::Allowed
    );

    // 2. Stale snapshot (1801s old > 1800s) fails closed
    let stale_snap: AiUsageSnapshot = serde_json::from_value(json!({
        "generatedAt": now_ms - 1801 * 1000,
        "providers": [{ "id": "anthropic", "auth": "ok", "usedPercent": 10 }]
    }))
    .expect("parse snap");
    assert!(matches!(
        evaluate_provider_budget(
            "anthropic",
            &budgeted_anthropic,
            "claude-opus-5-5",
            Some(&stale_snap),
            now,
            1800
        ),
        ProviderBudgetVerdict::Blocked { reason } if reason.contains("stale")
    ));

    // 3. Scoped Opus window at 95% blocks opus, allows sonnet; expired window ignored
    let scoped_snap: AiUsageSnapshot = serde_json::from_value(json!({
        "generatedAt": now_ms - 30 * 1000,
        "providers": [{
            "id": "anthropic",
            "auth": "ok",
            "windows": [
                { "id": "5h-opus", "label": "5h Opus", "usedPercent": 95, "scoped": true, "resetAt": now_ms + 3_600_000 },
                { "id": "expired", "label": "5h All", "usedPercent": 99, "scoped": false, "resetAt": now_ms - 1000 }
            ]
        }]
    }))
    .expect("parse scoped snap");

    assert!(matches!(
        evaluate_provider_budget(
            "anthropic",
            &budgeted_anthropic,
            "claude-opus-5-5",
            Some(&scoped_snap),
            now,
            1800
        ),
        ProviderBudgetVerdict::Blocked { reason } if reason.contains("95%")
    ));
    assert_eq!(
        evaluate_provider_budget(
            "anthropic",
            &budgeted_anthropic,
            "claude-sonnet-5-5",
            Some(&scoped_snap),
            now,
            1800
        ),
        ProviderBudgetVerdict::Allowed
    );

    // 4. Multi-account USD spend cap: passes if >= 1 account healthy & under cap, fails if all over cap
    let budgeted_antigravity = aw_core::config::ProviderConfig {
        gateway: "gw".to_string(),
        max_percent: Some(90.0),
        max_usd: Some(90.0),
        max_usage_age_seconds: Some(1800),
        ..Default::default()
    };
    let multi_acct_one_ok: AiUsageSnapshot = serde_json::from_value(json!({
        "generatedAt": now_ms - 10_000,
        "providers": [{
            "id": "antigravity",
            "auth": "ok",
            "accounts": [
                { "id": "acct-a", "balance": { "spentUsd": 92.5 } },
                { "id": "acct-b", "balance": { "spentUsd": 40.0 } }
            ]
        }]
    }))
    .unwrap();
    assert_eq!(
        evaluate_provider_budget(
            "antigravity",
            &budgeted_antigravity,
            "gemini-4-neon",
            Some(&multi_acct_one_ok),
            now,
            1800
        ),
        ProviderBudgetVerdict::Allowed
    );

    let multi_acct_all_bad: AiUsageSnapshot = serde_json::from_value(json!({
        "generatedAt": now_ms - 10_000,
        "providers": [{
            "id": "antigravity",
            "auth": "ok",
            "accounts": [
                { "id": "acct-a", "balance": { "spentUsd": 92.5 } },
                { "id": "acct-b", "signIn": true }
            ]
        }]
    }))
    .unwrap();
    assert!(matches!(
        evaluate_provider_budget(
            "antigravity",
            &budgeted_antigravity,
            "gemini-4-neon",
            Some(&multi_acct_all_bad),
            now,
            1800
        ),
        ProviderBudgetVerdict::Blocked { reason } if reason.contains("$92.5") && reason.contains("sign-in")
    ));
}

#[test]
fn route_selection_supports_uniform_and_priority_ordering() {
    let mk = |id: &str, priority: u32| RouteCandidateInput {
        route_id: id.to_string(),
        harness: "claude".to_string(),
        provider: "anthropic".to_string(),
        gateway: "gw".to_string(),
        tier: ModelTier::Standard,
        model: format!("model-{id}"),
        gateway_model: format!("model-{id}"),
        effort: "high".to_string(),
        available_models: vec![format!("model-{id}")],
        priority,
    };

    let candidates = vec![mk("low-prio", 20), mk("high-prio", 5), mk("mid-prio", 10)];

    // Priority strategy always selects lowest numeric priority
    let chosen = select_candidate(&candidates, RouteStrategy::Priority, Some(42)).unwrap();
    assert_eq!(chosen.route_id, "high-prio");

    // Uniform strategy spreads evenly across all eligible candidates
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for seed in 0..300u64 {
        let picked: &ResolvedCandidate =
            select_candidate(&candidates, RouteStrategy::Uniform, Some(seed)).unwrap();
        *counts.entry(picked.route_id.clone()).or_default() += 1;
    }
    assert_eq!(counts.len(), 3);
    for (route, count) in &counts {
        assert!(
            *count >= 60,
            "expected uniform distribution for {route}, got {count}/300"
        );
    }
}

#[test]
fn budget_attention_tracker_deduplicates_items_and_auto_resumes_on_reset_or_config_update() {
    let t0 = ts("2026-06-01T12:00:00Z");
    let t1 = t0 + Duration::seconds(60);
    let t2 = t1 + Duration::seconds(60);
    let t3 = t2 + Duration::seconds(60);

    let mut tracker = BudgetAttentionTracker::new();

    // First over-cap observation opens ONE budget_cap Attention Item
    let ev1 = tracker.record_provider_blocked("anthropic", "5h window at 92% >= 90%", t0);
    assert_eq!(
        ev1,
        Some(BudgetEvent::Paused {
            provider: "anthropic".to_string(),
            reason: "5h window at 92% >= 90%".to_string(),
        })
    );
    assert_eq!(tracker.open_items().len(), 1);
    assert_eq!(tracker.open_items()[0].kind, AttentionKind::BudgetCap);

    // Repeated over-cap observation updates reason in place WITHOUT creating a duplicate
    let ev2 = tracker.record_provider_blocked("anthropic", "5h window at 95% >= 90%", t1);
    assert_eq!(ev2, None);
    assert_eq!(tracker.open_items().len(), 1);
    assert_eq!(tracker.open_items()[0].reason, "5h window at 95% >= 90%");

    // Quota reset resolves the open item and emits Resumed
    let ev3 = tracker.record_provider_healthy("anthropic", "quota_reset", t2);
    assert_eq!(
        ev3,
        Some(BudgetEvent::Resumed {
            provider: "anthropic".to_string(),
            resolution: "quota_reset".to_string(),
        })
    );
    assert!(tracker.open_items().is_empty());
    assert_eq!(tracker.all_items().len(), 1);
    assert_eq!(tracker.all_items()[0].status, AttentionStatus::Resolved);
    assert_eq!(
        tracker.all_items()[0].resolution_reason.as_deref(),
        Some("quota_reset")
    );

    // Config update removing/raising cap also resolves an open budget_cap item
    tracker.record_provider_blocked("antigravity", "spend $91 >= $90", t2);
    assert_eq!(tracker.open_items().len(), 1);
    let ev4 = tracker.record_provider_healthy("antigravity", "config_updated", t3);
    assert_eq!(
        ev4,
        Some(BudgetEvent::Resumed {
            provider: "antigravity".to_string(),
            resolution: "config_updated".to_string(),
        })
    );
    assert!(tracker.open_items().is_empty());
}
