use std::os::unix::fs::PermissionsExt;

use assert_cmd::Command;
use aw_core::routing::{CheckStatus, SmokeReport};
use aw_core::secrets::{FileSecretStore, SecretStore};
use chrono::Utc;
use serde_json::json;
use tempfile::TempDir;
use test_support::TestDaemon;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn aw_cmd() -> Command {
    Command::new(assert_cmd::cargo::cargo_bin!("agent-workflows"))
}

fn write_script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).expect("write script");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("chmod +x");
    p
}

#[tokio::test]
async fn smoke_cli_verifies_proxy_direct_api_and_native_auth_routes_offline_with_wiremock() {
    aw_core::init_tls_provider();
    let dir = TempDir::new().unwrap();
    let raw_proxy_secret = "sk-proxy-never-print-me-12345";
    let raw_direct_secret = "sk-direct-never-print-me-67890";

    let secrets_path = dir.path().join("secrets.toml");
    let store = FileSecretStore::new(secrets_path.clone());
    store.set("proxy_key", raw_proxy_secret).unwrap();
    store.set("direct_key", raw_direct_secret).unwrap();

    let now_ms = Utc::now().timestamp_millis();

    let proxy = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", format!("Bearer {raw_proxy_secret}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "claude-sonnet-5-5" }, { "id": "claude-opus-5-5" }]
        })))
        .mount(&proxy)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1beta/models"))
        .and(header("x-goog-api-key", raw_proxy_secret))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{ "name": "models/gemini-4-neon" }]
        })))
        .mount(&proxy)
        .await;
    Mock::given(method("GET"))
        .and(path("/status"))
        .and(header("authorization", format!("Bearer {raw_proxy_secret}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "generatedAt": now_ms - 5_000,
            "providers": [
                { "id": "anthropic", "auth": "ok", "usedPercent": 42.0 },
                { "id": "antigravity", "auth": "ok", "balance": { "spentUsd": 15.0 } }
            ]
        })))
        .mount(&proxy)
        .await;

    let direct = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("x-api-key", raw_direct_secret))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "claude-sonnet-5-5" }]
        })))
        .mount(&direct)
        .await;

    let native_bin = write_script(
        dir.path(),
        "claude-native",
        "#!/bin/sh\nif [ \"$1\" = \"auth\" ] && [ \"$2\" = \"status\" ]; then exit 0; fi\nexit 1\n",
    );

    let daemon_cfg_path = dir.path().join("daemon.toml");
    std::fs::write(
        &daemon_cfg_path,
        format!(
            r#"schema = 1

[harnesses.claude]
binary = "{native_bin}"
protocol = "anthropic"

[harnesses.agy]
binary = "{native_bin}"
protocol = "gemini"

[gateways.cliproxyapi]
mode = "proxy"
base_url = "{proxy_uri}"
api_key = "keychain:proxy_key"
status_url = "{proxy_uri}/status"

[gateways.anthropic_direct]
mode = "direct_api"
base_url = "{direct_uri}"
api_key = "keychain:direct_key"

[gateways.claude_native]
mode = "native_auth"
auth_check_args = ["auth", "status"]

[providers.anthropic]
gateway = "cliproxyapi"
max_percent = 90

[providers.antigravity]
gateway = "cliproxyapi"
max_usd = 90

[providers.anthropic_direct]
gateway = "anthropic_direct"

[providers.claude_native]
gateway = "claude_native"

[routes."claude:proxy"]
harness = "claude"
provider = "anthropic"
gateway = "cliproxyapi"
[[routes."claude:proxy".tiers.standard]]
model = "claude-sonnet-5-5"
[[routes."claude:proxy".tiers.strong]]
model = "claude-opus-5-5"

[routes."agy:proxy"]
harness = "agy"
provider = "antigravity"
gateway = "cliproxyapi"
[[routes."agy:proxy".tiers.strong]]
model = "gemini-4-neon-high"
gateway_model = "gemini-4-neon"

[routes."claude:direct"]
harness = "claude"
provider = "anthropic_direct"
gateway = "anthropic_direct"
[[routes."claude:direct".tiers.standard]]
model = "claude-sonnet-5-5"

[routes."claude:native"]
harness = "claude"
provider = "claude_native"
gateway = "claude_native"
[[routes."claude:native".tiers.standard]]
model = "claude-sonnet-5-5"

[routing]
enabled_routes = ["claude:proxy", "agy:proxy", "claude:direct", "claude:native"]
"#,
            native_bin = native_bin.display(),
            proxy_uri = proxy.uri(),
            direct_uri = direct.uri(),
        ),
    )
    .unwrap();

    // 1. Smoke a single route (--route claude:proxy)
    let cfg_str = daemon_cfg_path.to_str().unwrap().to_string();
    let sec_str = secrets_path.to_str().unwrap().to_string();
    let out1 = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "smoke",
                "--route",
                "claude:proxy",
                "--daemon-config",
                &cfg_str,
                "--secrets-file",
                &sec_str,
                "--json",
            ])
            .assert()
            .success()
            .get_output()
            .clone()
    })
    .await
    .unwrap();
    let stdout1 = String::from_utf8(out1.stdout).unwrap();
    let stderr1 = String::from_utf8(out1.stderr).unwrap();
    assert!(!stdout1.contains(raw_proxy_secret));
    assert!(!stderr1.contains(raw_proxy_secret));
    let report1: SmokeReport = serde_json::from_str(&stdout1).unwrap();
    assert!(report1.ok);
    assert_eq!(report1.routes.len(), 1);
    assert!(matches!(report1.routes[0].secrets, CheckStatus::Pass { .. }));
    assert!(matches!(report1.routes[0].usage, CheckStatus::Pass { .. }));
    assert!(matches!(
        report1.routes[0].gateway_reachability,
        CheckStatus::Pass { .. }
    ));

    // 2. Smoke by tier (--tier strong) -> checks claude:proxy & agy:proxy (/v1/models & /v1beta/models)
    let cfg_str = daemon_cfg_path.to_str().unwrap().to_string();
    let sec_str = secrets_path.to_str().unwrap().to_string();
    let out2 = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "smoke",
                "--tier",
                "strong",
                "--daemon-config",
                &cfg_str,
                "--secrets-file",
                &sec_str,
                "--json",
            ])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    })
    .await
    .unwrap();
    let report2: SmokeReport = serde_json::from_slice(&out2).unwrap();
    assert!(report2.ok);
    assert_eq!(report2.routes.len(), 2);

    // 3. Smoke all enabled routes (proxy + direct_api + native_auth)
    let cfg_str = daemon_cfg_path.to_str().unwrap().to_string();
    let sec_str = secrets_path.to_str().unwrap().to_string();
    let out3 = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "smoke",
                "--daemon-config",
                &cfg_str,
                "--secrets-file",
                &sec_str,
                "--json",
            ])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    })
    .await
    .unwrap();
    let stdout3 = String::from_utf8(out3).unwrap();
    assert!(!stdout3.contains(raw_proxy_secret));
    assert!(!stdout3.contains(raw_direct_secret));
    let report3: SmokeReport = serde_json::from_str(&stdout3).unwrap();
    assert!(report3.ok);
    assert_eq!(report3.routes.len(), 4);
}

#[tokio::test]
async fn smoke_cli_fails_closed_on_missing_secret_stale_usage_via_injected_clock_and_unreachable_gateway()
{
    aw_core::init_tls_provider();
    let dir = TempDir::new().unwrap();

    // 1. Missing SecretRef & unreachable gateway -> exit non-zero
    let bad_cfg = dir.path().join("bad.toml");
    std::fs::write(
        &bad_cfg,
        r#"schema = 1
[harnesses.claude]
binary = "/bin/sh"
protocol = "anthropic"

[gateways.direct]
mode = "direct_api"
base_url = "http://127.0.0.1:1"
api_key = "env:AW_DEFINITELY_UNSET_SMOKE_TEST_SECRET"

[providers.anthropic]
gateway = "direct"

[routes."claude:direct"]
harness = "claude"
provider = "anthropic"
gateway = "direct"
[[routes."claude:direct".tiers.standard]]
model = "claude-sonnet-5-5"

[routing]
enabled_routes = ["claude:direct"]
"#,
    )
    .unwrap();

    let bad_cfg_str = bad_cfg.to_str().unwrap().to_string();
    let fail_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args(["smoke", "--daemon-config", &bad_cfg_str, "--json"])
            .assert()
            .failure()
            .get_output()
            .stdout
            .clone()
    })
    .await
    .unwrap();
    let fail_report: SmokeReport = serde_json::from_slice(&fail_out).unwrap();
    assert!(!fail_report.ok);
    assert!(matches!(fail_report.routes[0].secrets, CheckStatus::Fail { .. }));

    // 2. Stale ai-usage detected via TestDaemon's injected FakeClock over --socket
    let proxy = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{ "id": "claude-sonnet-5-5" }]
        })))
        .mount(&proxy)
        .await;

    let usage_file = dir.path().join("usage.json");
    // TestDaemon's FakeClock defaults to 2026-01-01T00:00:00Z
    let base_ts = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .unwrap()
        .timestamp_millis();
    std::fs::write(
        &usage_file,
        serde_json::to_string(&json!({
            "generatedAt": base_ts - 10_000,
            "providers": [{ "id": "anthropic", "auth": "ok", "usedPercent": 25.0 }]
        }))
        .unwrap(),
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
max_usage_age_seconds = 1800

[routes."claude:anthropic"]
harness = "claude"
provider = "anthropic"
gateway = "cliproxyapi"
[[routes."claude:anthropic".tiers.standard]]
model = "claude-sonnet-5-5"

[routing]
enabled_routes = ["claude:anthropic"]
"#,
        uri = proxy.uri(),
        usage = usage_file.display(),
    );

    let daemon = TestDaemon::start_with_toml(&daemon_toml, false).await;
    daemon
        .state()
        .secret_store()
        .set("proxy_key", "sk-hidden-daemon-key")
        .unwrap();

    // At t=0 (10s old <= 1800s): smoke --socket passes!
    let sock = daemon.socket_path().to_str().unwrap().to_string();
    let ok_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args(["smoke", "--socket", &sock, "--tier", "standard", "--json"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    })
    .await
    .unwrap();
    let ok_report: SmokeReport = serde_json::from_slice(&ok_out).unwrap();
    assert!(ok_report.ok);

    // Advance FakeClock by 1 hour -> snapshot is now 3610s old (> 1800s) -> smoke FAILS CLOSED!
    daemon.clock().advance(chrono::Duration::seconds(3600));
    let sock = daemon.socket_path().to_str().unwrap().to_string();
    let stale_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args(["smoke", "--socket", &sock, "--tier", "standard", "--json"])
            .assert()
            .failure()
            .get_output()
            .stdout
            .clone()
    })
    .await
    .unwrap();
    let stale_report: SmokeReport = serde_json::from_slice(&stale_out).unwrap();
    assert!(!stale_report.ok);
    assert!(
        matches!(&stale_report.routes[0].usage, CheckStatus::Fail { reason } if reason.contains("stale")),
        "expected stale usage failure, got {:?}",
        stale_report.routes[0].usage
    );

    // Human-readable output also fails cleanly and prints diagnostic sections without raw secrets
    let sock = daemon.socket_path().to_str().unwrap().to_string();
    let human_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args(["smoke", "--socket", &sock, "--route", "claude:anthropic"])
            .assert()
            .failure()
            .get_output()
            .stdout
            .clone()
    })
    .await
    .unwrap();
    let human_text = String::from_utf8(human_out).unwrap();
    assert!(human_text.contains("[FAIL] route=claude:anthropic"));
    assert!(human_text.contains("usage:   FAIL"));
    assert!(!human_text.contains("sk-hidden-daemon-key"));

    daemon.shutdown().await;
}
