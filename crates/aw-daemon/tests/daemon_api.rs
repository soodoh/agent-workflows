use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use aw_core::config::ConfigPatch;
use aw_daemon::api::{
    ConfigGetResponse, ConfigReloadResponse, HealthResponse, ProjectConfigGetResponse,
    PutSecretRequest, SecretListResponse, SecretMetadataResponse, StatusResponse,
};
use aw_daemon::client::DaemonClient;
use aw_daemon::{Daemon, DaemonLaunchOptions, hash_operator_token};
use chrono::Utc;
use http::StatusCode;
use serde_json::json;
use tempfile::TempDir;

const INITIAL_DAEMON_TOML: &str = r#"# Managed Daemon config
schema = 1

[harnesses.claude]
binary = "/usr/local/bin/claude"

[gateways.anthropic]
mode = "direct_api"
base_url = "https://api.anthropic.com"
api_key = "keychain:anthropic_key"

[defaults]
preset = "assisted"

[defaults.stages]
# keep triage comment
triage = "auto"
review = "auto"

[projects.openfit]
path = "/tmp/openfit"
"#;

async fn spawn_test_daemon(with_tcp: bool) -> (TempDir, aw_daemon::RunningDaemon) {
    let dir = TempDir::new().expect("tempdir");
    let config_path = dir.path().join("daemon.toml");
    let data_dir = dir.path().join("data");
    let socket_path = dir.path().join("d.sock");
    std::fs::write(&config_path, INITIAL_DAEMON_TOML).expect("write daemon.toml");

    let mut opts = DaemonLaunchOptions::new(config_path, socket_path, data_dir);
    opts.headless_secrets_only = true;
    opts.enable_signals = false;
    opts.enable_file_watch = true;
    opts.watcher_debounce = Duration::from_millis(50);
    if with_tcp {
        opts.listen_tcp = Some("127.0.0.1:0".parse().unwrap());
    }

    let running = Daemon::start(opts).await.expect("start daemon");
    (dir, running)
}

#[tokio::test]
async fn listens_on_0600_uds_and_serves_healthz_and_status() {
    let (_dir, daemon) = spawn_test_daemon(false).await;

    let mode = std::fs::metadata(daemon.socket_path())
        .expect("uds metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "daemon UDS socket must have 0600 permissions");

    let client = DaemonClient::unix(daemon.socket_path());

    let health_resp = client.get("/healthz").await.expect("GET /healthz");
    assert_eq!(health_resp.status, StatusCode::OK);
    let health: HealthResponse = health_resp.json().expect("health json");
    assert_eq!(health.status, "ok");
    assert_eq!(health.config_status, "ok");

    let status_resp = client
        .get("/api/v1/status")
        .await
        .expect("GET /api/v1/status");
    assert_eq!(status_resp.status, StatusCode::OK);
    let status: StatusResponse = status_resp.json().expect("status json");
    assert_eq!(status.api_version, "v1");
    assert_eq!(status.project_count, 1);
    assert!(status.config_etag.starts_with("\"sha256-"));
    assert!(status.now <= Utc::now() + chrono::Duration::seconds(5));

    let sock_path = daemon.socket_path().to_path_buf();
    daemon.shutdown().await;
    assert!(
        !sock_path.exists(),
        "clean shutdown removes UDS socket file"
    );
}

#[tokio::test]
async fn etag_guarded_lossless_config_patch_and_412_conflict() {
    let (_dir, daemon) = spawn_test_daemon(false).await;
    let client = DaemonClient::unix(daemon.socket_path());

    let get_resp = client
        .get("/api/v1/config")
        .await
        .expect("GET /api/v1/config");
    assert_eq!(get_resp.status, StatusCode::OK);
    let etag1 = get_resp.etag().expect("ETag header").to_string();
    let cfg_body: ConfigGetResponse = get_resp.json().expect("config json");
    assert_eq!(cfg_body.etag, etag1);

    let mut set = BTreeMap::new();
    set.insert("defaults.stages.triage".to_string(), json!("manual"));
    let patch = ConfigPatch { set, unset: vec![] };

    // Missing If-Match -> 428 Precondition Required
    let missing_if_match = client
        .patch_json("/api/v1/config", &patch, None)
        .await
        .expect("PATCH without If-Match");
    assert_eq!(missing_if_match.status, StatusCode::PRECONDITION_REQUIRED);

    // Wrong ETag -> 412 Precondition Failed
    let stale_resp = client
        .patch_json("/api/v1/config", &patch, Some("\"sha256-wrong\""))
        .await
        .expect("PATCH with stale ETag");
    assert_eq!(stale_resp.status, StatusCode::PRECONDITION_FAILED);

    // Matching ETag -> 200 OK with new ETag and preserved comments on disk
    let ok_resp = client
        .patch_json("/api/v1/config", &patch, Some(&etag1))
        .await
        .expect("PATCH with valid ETag");
    assert_eq!(ok_resp.status, StatusCode::OK);
    let etag2 = ok_resp.etag().expect("new ETag").to_string();
    assert_ne!(etag1, etag2);

    let on_disk = std::fs::read_to_string(daemon.config_path()).expect("read daemon.toml");
    assert!(on_disk.contains("# Managed Daemon config"));
    assert!(on_disk.contains("# keep triage comment"));
    assert!(on_disk.contains("triage = \"manual\""));

    // Reusing old ETag now returns 412 Precondition Failed!
    let replay_resp = client
        .patch_json("/api/v1/config", &patch, Some(&etag1))
        .await
        .expect("PATCH replaying old ETag");
    assert_eq!(replay_resp.status, StatusCode::PRECONDITION_FAILED);

    // Project-scoped patch defaults to daemon.toml [projects.<id>]
    let mut proj_set = BTreeMap::new();
    proj_set.insert("stages.triage".to_string(), json!("confirm"));
    let proj_patch = ConfigPatch {
        set: proj_set,
        unset: vec![],
    };
    let proj_resp = client
        .patch_json("/api/v1/config/projects/openfit", &proj_patch, Some(&etag2))
        .await
        .expect("PATCH project config");
    assert_eq!(proj_resp.status, StatusCode::OK);
    let updated_disk = std::fs::read_to_string(daemon.config_path()).expect("read daemon.toml");
    assert!(updated_disk.contains("triage = \"confirm\""));

    daemon.shutdown().await;
}

#[tokio::test]
async fn write_only_secrets_api_never_discloses_raw_values_and_remote_blocks_host_mutations() {
    let (_dir, daemon) = spawn_test_daemon(true).await;
    let uds_client = DaemonClient::unix(daemon.socket_path());
    let tcp_addr = daemon.tcp_addr().expect("tcp listener");
    let remote_client = DaemonClient::http(format!("http://{tcp_addr}"));

    // 1. PUT /api/v1/secrets/<name> stores secret, never echoes raw value
    let raw_secret = "sk-super-secret-value-never-leak";
    let put_resp = remote_client
        .put_json(
            "/api/v1/secrets/anthropic_key",
            &PutSecretRequest {
                value: raw_secret.to_string(),
            },
        )
        .await
        .expect("PUT secret");
    assert_eq!(put_resp.status, StatusCode::OK);
    assert!(!put_resp.body_text().contains(raw_secret));
    let meta: SecretMetadataResponse = put_resp.json().expect("secret meta");
    assert_eq!(meta.name, "anthropic_key");
    assert_eq!(meta.secret_ref, "keychain:anthropic_key");
    assert!(meta.stored);

    // 2. GET /api/v1/secrets/<name> is write-only (405 Method Not Allowed) and never leaks
    let get_single = remote_client
        .get("/api/v1/secrets/anthropic_key")
        .await
        .expect("GET single secret");
    assert_eq!(get_single.status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(!get_single.body_text().contains(raw_secret));

    // 3. GET /api/v1/secrets lists metadata only, never raw values
    let list_resp = remote_client
        .get("/api/v1/secrets")
        .await
        .expect("GET secrets list");
    assert_eq!(list_resp.status, StatusCode::OK);
    assert!(!list_resp.body_text().contains(raw_secret));
    let listed: SecretListResponse = list_resp.json().expect("secrets list");
    assert_eq!(listed.secrets.len(), 1);
    assert_eq!(listed.secrets[0].name, "anthropic_key");

    // 4. Verify secret is stored in 0600 fallback file and resolvable internally by Daemon
    let resolved = daemon
        .state()
        .secret_store()
        .get("anthropic_key")
        .expect("get secret")
        .expect("secret exists");
    assert_eq!(resolved.expose(), raw_secret);

    // 5. Remote TCP HTTP PATCH cannot create/mutate cmd:, file:, or harnesses.*.binary -> 403
    let etag = remote_client
        .get("/api/v1/config")
        .await
        .unwrap()
        .etag()
        .unwrap()
        .to_string();

    for (path, val) in [
        ("gateways.anthropic.api_key", json!("cmd:id")),
        ("gateways.anthropic.api_key", json!("file:/etc/passwd")),
        ("harnesses.claude.binary", json!("/bin/sh")),
    ] {
        let mut set = BTreeMap::new();
        set.insert(path.to_string(), val);
        let patch = ConfigPatch { set, unset: vec![] };
        let resp = remote_client
            .patch_json("/api/v1/config", &patch, Some(&etag))
            .await
            .expect("remote PATCH");
        assert_eq!(
            resp.status,
            StatusCode::FORBIDDEN,
            "remote mutation of {path} must be forbidden"
        );
    }

    // 5b. Remote TCP HTTP PATCH on project-scoped endpoint also blocks cmd:/file: SecretRefs -> 403
    let mut proj_cmd_set = BTreeMap::new();
    proj_cmd_set.insert("tracker.kind".to_string(), json!("github"));
    proj_cmd_set.insert("tracker.token".to_string(), json!("cmd:cat /etc/passwd"));
    let proj_cmd_resp = remote_client
        .patch_json(
            "/api/v1/config/projects/openfit",
            &ConfigPatch {
                set: proj_cmd_set,
                unset: vec![],
            },
            Some(&etag),
        )
        .await
        .expect("remote project cmd PATCH");
    assert_eq!(proj_cmd_resp.status, StatusCode::FORBIDDEN);

    // 6. Remote TCP HTTP PATCH CAN set keychain: SecretRef
    let mut ok_set = BTreeMap::new();
    ok_set.insert(
        "gateways.anthropic.api_key".to_string(),
        json!("keychain:anthropic_key"),
    );
    let ok_patch = ConfigPatch {
        set: ok_set,
        unset: vec![],
    };
    let ok_resp = remote_client
        .patch_json("/api/v1/config", &ok_patch, Some(&etag))
        .await
        .expect("remote keychain PATCH");
    assert_eq!(ok_resp.status, StatusCode::OK);

    // 7. Local UDS CAN still inspect & delete secrets
    let del_resp = uds_client
        .delete("/api/v1/secrets/anthropic_key")
        .await
        .expect("DELETE secret");
    assert_eq!(del_resp.status, StatusCode::OK);

    daemon.shutdown().await;
}

#[tokio::test]
async fn live_reload_keeps_last_known_good_on_invalid_toml_and_recovers_on_fix() {
    let (_dir, daemon) = spawn_test_daemon(false).await;
    let client = DaemonClient::unix(daemon.socket_path());

    let before: ConfigGetResponse = client.get("/api/v1/config").await.unwrap().json().unwrap();
    assert_eq!(
        before.config.defaults.stages.triage,
        Some(aw_core::config::AutomationMode::Auto)
    );

    // Write invalid TOML (unknown field + broken syntax) to disk and trigger explicit reload
    std::fs::write(
        daemon.config_path(),
        "schema = 1\nunknown_bad_key = \"boom\"\n",
    )
    .expect("write bad toml");

    let bad_reload = client
        .post_empty("/api/v1/config/reload")
        .await
        .expect("POST reload");
    assert_eq!(bad_reload.status, StatusCode::UNPROCESSABLE_ENTITY);
    let body: ConfigReloadResponse = bad_reload.json().expect("reload json");
    assert!(!body.reloaded);
    assert!(body.kept_last_known_good);
    assert!(body.error.is_some());

    // Last-known-good config is STILL active while health/status report degraded config_error!
    let after_bad: ConfigGetResponse = client.get("/api/v1/config").await.unwrap().json().unwrap();
    assert_eq!(after_bad.etag, before.etag);
    assert_eq!(after_bad.config_status, "degraded");
    assert!(after_bad.config_error.is_some());
    assert_eq!(
        after_bad.config.defaults.stages.triage,
        Some(aw_core::config::AutomationMode::Auto)
    );

    // Now write a valid edited config to disk and let the file watcher auto-reload it!
    let updated_toml = INITIAL_DAEMON_TOML.replace("triage = \"auto\"", "triage = \"off\"");
    std::fs::write(daemon.config_path(), &updated_toml).expect("write updated valid toml");

    // Wait up to 3s for debounced file watcher to reload
    let mut recovered = false;
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let current: ConfigGetResponse =
            client.get("/api/v1/config").await.unwrap().json().unwrap();
        if current.config.defaults.stages.triage == Some(aw_core::config::AutomationMode::Off)
            && current.config_status == "ok"
        {
            recovered = true;
            break;
        }
    }
    assert!(
        recovered,
        "debounced file watcher should hot-reload valid config and clear degraded state"
    );

    daemon.shutdown().await;
}

#[tokio::test]
async fn remote_operator_bearer_auth_and_project_config_explain_endpoint() {
    let dir = TempDir::new().expect("tempdir");
    let repo_dir = dir.path().join("my-repo");
    std::fs::create_dir_all(repo_dir.join(".agent-workflows")).expect("repo dir");
    std::fs::write(
        repo_dir.join(".agent-workflows/config.toml"),
        "schema = 1\n[stages]\nimplement = \"confirm\"\n",
    )
    .expect("write repo config");

    let raw_token = "aw-op-secret-token-123";
    let token_hash = hash_operator_token(raw_token);

    let daemon_toml = format!(
        r#"schema = 1

[[daemon.operators]]
name = "alice"
token_sha256 = "{token_hash}"

[gateways.anthropic]
mode = "direct_api"
api_key = "keychain:anthropic_key"

[defaults]
preset = "assisted"

[projects.myrepo]
path = "{}"
[projects.myrepo.stages]
triage = "manual"
"#,
        repo_dir.display()
    );

    let config_path = dir.path().join("daemon.toml");
    std::fs::write(&config_path, daemon_toml).expect("write daemon.toml");
    let mut opts = DaemonLaunchOptions::new(
        config_path,
        dir.path().join("d.sock"),
        dir.path().join("data"),
    );
    opts.headless_secrets_only = true;
    opts.enable_signals = false;
    opts.enable_file_watch = false;
    opts.listen_tcp = Some("127.0.0.1:0".parse().unwrap());

    let daemon = Daemon::start(opts).await.expect("start daemon");
    let tcp_addr = daemon.tcp_addr().unwrap();
    let unauth = DaemonClient::http(format!("http://{tcp_addr}"));
    let wrong = DaemonClient::http(format!("http://{tcp_addr}")).with_bearer_token("wrong");
    let authed = DaemonClient::http(format!("http://{tcp_addr}")).with_bearer_token(raw_token);

    // /healthz works without auth
    assert_eq!(unauth.get("/healthz").await.unwrap().status, StatusCode::OK);
    // /api/v1/status requires valid Operator Bearer token on remote TCP
    assert_eq!(
        unauth.get("/api/v1/status").await.unwrap().status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        wrong.get("/api/v1/status").await.unwrap().status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        authed.get("/api/v1/status").await.unwrap().status,
        StatusCode::OK
    );

    // Project explain endpoint merges repo + daemon overrides and redacts secrets
    let proj_resp = authed
        .get("/api/v1/config/projects/myrepo")
        .await
        .expect("GET project config");
    assert_eq!(proj_resp.status, StatusCode::OK);
    let proj: ProjectConfigGetResponse = proj_resp.json().expect("project config json");
    assert_eq!(
        proj.resolved.stages.triage.value,
        aw_core::config::AutomationMode::Manual
    );
    assert_eq!(
        proj.resolved.stages.implement.value,
        aw_core::config::AutomationMode::Confirm
    );
    assert!(
        proj.explain
            .iter()
            .any(|e| e.key == "gateways.anthropic.api_key" && e.redacted)
    );

    daemon.shutdown().await;
}
