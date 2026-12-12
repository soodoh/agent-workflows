use std::os::unix::fs::PermissionsExt;
use std::process::{Command as StdCommand, Stdio};
use std::time::Duration;

use assert_cmd::Command;
use aw_core::config::{ClientConfig, DaemonConfig, GatewayMode};
use aw_daemon::DaemonClient;
use aw_daemon::api::{ConfigGetResponse, HealthResponse, StatusResponse};
use http::StatusCode;
use predicates::prelude::*;
use tempfile::TempDir;
use test_support::TestDaemon;

fn aw_cmd() -> Command {
    Command::new(assert_cmd::cargo::cargo_bin!("agent-workflows"))
}

fn make_executable_stub(dir: &std::path::Path, name: &str) {
    let path = dir.join(name);
    std::fs::write(&path, "#!/bin/sh\nexit 0\n").expect("write stub");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

#[test]
fn init_detects_installed_harnesses_into_native_auth_and_assisted_defaults() {
    let dir = TempDir::new().expect("tempdir");
    let fake_bin = dir.path().join("bin");
    std::fs::create_dir_all(&fake_bin).expect("bin dir");
    make_executable_stub(&fake_bin, "claude");
    make_executable_stub(&fake_bin, "pi");

    let daemon_cfg_path = dir.path().join("daemon.toml");
    let client_cfg_path = dir.path().join("client.toml");
    let socket_path = dir.path().join("d.sock");

    aw_cmd()
        .env("PATH", &fake_bin)
        .args([
            "init",
            "--daemon-config",
            daemon_cfg_path.to_str().unwrap(),
            "--client-config",
            client_cfg_path.to_str().unwrap(),
            "--socket",
            socket_path.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("claude"))
        .stdout(predicate::str::contains("pi"));

    let daemon_cfg =
        DaemonConfig::from_file(&daemon_cfg_path).expect("valid generated daemon.toml");
    assert_eq!(daemon_cfg.schema, 1);
    assert_eq!(
        daemon_cfg.defaults.preset,
        Some(aw_core::config::AutomationPreset::Assisted)
    );
    assert!(daemon_cfg.harnesses.contains_key("claude"));
    assert!(daemon_cfg.harnesses.contains_key("pi"));
    assert!(!daemon_cfg.harnesses.contains_key("codex"));
    assert!(!daemon_cfg.harnesses.contains_key("agy"));

    // All detected harnesses wired to native_auth gateways + providers + enabled routes
    for h in ["claude", "pi"] {
        let gw_name = format!("{h}_native");
        let gw = daemon_cfg
            .gateways
            .get(&gw_name)
            .expect("native_auth gateway generated");
        assert_eq!(gw.mode, GatewayMode::NativeAuth);
        assert!(
            daemon_cfg
                .routing
                .enabled_routes
                .iter()
                .any(|r| r.starts_with(&format!("{h}:"))),
            "expected enabled route for {h}"
        );
    }

    let client_cfg =
        ClientConfig::from_file(&client_cfg_path).expect("valid generated client.toml");
    assert_eq!(client_cfg.schema, 1);
    assert_eq!(client_cfg.default_profile.as_deref(), Some("local"));
    assert!(client_cfg.profiles.contains_key("local"));
}

#[test]
fn config_validate_and_config_schema_enforce_strict_toml_rules() {
    let dir = TempDir::new().expect("tempdir");
    let valid_daemon = dir.path().join("daemon.toml");
    std::fs::write(
        &valid_daemon,
        "schema = 1\n[defaults]\npreset = \"assisted\"\n",
    )
    .unwrap();

    aw_cmd()
        .args([
            "config",
            "validate",
            "--daemon-config",
            valid_daemon.to_str().unwrap(),
        ])
        .assert()
        .success();

    // Unknown field fails closed
    let bad_unknown = dir.path().join("bad_unknown.toml");
    std::fs::write(&bad_unknown, "schema = 1\nnot_a_real_key = 1\n").unwrap();
    aw_cmd()
        .args([
            "config",
            "validate",
            "--daemon-config",
            bad_unknown.to_str().unwrap(),
        ])
        .assert()
        .failure();

    // Plaintext secret fails closed
    let bad_secret = dir.path().join("bad_secret.toml");
    std::fs::write(
        &bad_secret,
        "schema = 1\n[gateways.gw]\nmode = \"direct_api\"\napi_key = \"sk-plaintext\"\n",
    )
    .unwrap();
    aw_cmd()
        .args([
            "config",
            "validate",
            "--daemon-config",
            bad_secret.to_str().unwrap(),
        ])
        .assert()
        .failure();

    // config schema emits valid JSON Schema for all 3 layers
    for layer in ["daemon", "client", "repo"] {
        let output = aw_cmd()
            .args(["config", "schema", "--layer", layer])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let parsed: serde_json::Value =
            serde_json::from_slice(&output).expect("valid JSON schema output");
        assert!(parsed.get("$schema").is_some());
        assert!(parsed.get("properties").is_some());
    }
}

#[tokio::test]
async fn project_add_and_config_explain_work_against_in_process_daemon_with_redacted_secrets() {
    let repo_dir = TempDir::new().expect("repo tempdir");
    std::fs::create_dir_all(repo_dir.path().join(".agent-workflows")).unwrap();
    std::fs::write(
        repo_dir.path().join(".agent-workflows/config.toml"),
        "schema = 1\n[stages]\nimplement = \"confirm\"\n[budgets]\nconflict_attempts = 7\n",
    )
    .unwrap();

    let daemon_toml = r#"# Preserve this comment on project add
schema = 1

[gateways.anthropic]
mode = "direct_api"
api_key = "keychain:anthropic_key"

[defaults]
preset = "assisted"
[defaults.stages]
triage = "auto"
"#;

    let daemon = TestDaemon::start_with_toml(daemon_toml, false).await;

    // Store an actual raw secret in Daemon store to ensure config explain NEVER leaks it
    let raw_secret = "sk-ant-top-secret-must-never-appear";
    daemon
        .state()
        .secret_store()
        .set("anthropic_key", raw_secret)
        .expect("store secret");

    // 1. Register project via CLI targeting the running in-process Daemon UDS
    let socket_str = daemon.socket_path().to_str().unwrap().to_string();
    let repo_str = repo_dir.path().to_str().unwrap().to_string();

    tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "project",
                "add",
                &repo_str,
                "--id",
                "demo",
                "--socket",
                &socket_str,
            ])
            .assert()
            .success();
    })
    .await
    .expect("project add task");

    // Verify Daemon updated daemon.toml losslessly
    let disk_toml = std::fs::read_to_string(daemon.config_path()).unwrap();
    assert!(disk_toml.contains("# Preserve this comment on project add"));
    let status: StatusResponse = daemon
        .uds_client()
        .get("/api/v1/status")
        .await
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(status.project_count, 1);
    assert_eq!(status.projects, vec!["demo".to_string()]);

    // 2. Run `config explain --project demo --socket <uds> --json`
    let socket_str = daemon.socket_path().to_str().unwrap().to_string();
    let explain_stdout = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "config",
                "explain",
                "--project",
                "demo",
                "--socket",
                &socket_str,
                "--json",
            ])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    })
    .await
    .expect("config explain task");

    let text = String::from_utf8(explain_stdout).unwrap();
    assert!(
        !text.contains(raw_secret),
        "config explain must NEVER leak raw secret values"
    );
    assert!(text.contains("REDACTED"));

    let entries: Vec<aw_core::config::ConfigExplainEntry> =
        serde_json::from_str(&text).expect("valid explain json");

    let impl_entry = entries
        .iter()
        .find(|e| e.key == "stages.implement")
        .expect("stages.implement entry");
    assert_eq!(impl_entry.value, serde_json::json!("confirm"));
    assert_eq!(impl_entry.source, aw_core::config::ConfigSource::RepoConfig);

    let triage_entry = entries
        .iter()
        .find(|e| e.key == "stages.triage")
        .expect("stages.triage entry");
    assert_eq!(triage_entry.value, serde_json::json!("auto"));
    assert_eq!(
        triage_entry.source,
        aw_core::config::ConfigSource::DaemonDefaults
    );

    let key_entry = entries
        .iter()
        .find(|e| e.key == "gateways.anthropic.api_key")
        .expect("redacted api_key entry");
    assert!(key_entry.redacted);

    // 3. `daemon status --socket <uds> --json` works against the in-process Daemon
    let socket_str = daemon.socket_path().to_str().unwrap().to_string();
    let status_stdout = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args(["daemon", "status", "--socket", &socket_str, "--json"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    })
    .await
    .expect("daemon status task");
    let status_json: StatusResponse =
        serde_json::from_slice(&status_stdout).expect("status json from CLI");
    assert_eq!(status_json.project_count, 1);

    daemon.shutdown().await;
}

#[tokio::test]
async fn daemon_run_subprocess_handles_0600_uds_sighup_keep_last_known_good_and_sigterm() {
    let dir = TempDir::new().expect("tempdir");
    let config_path = dir.path().join("daemon.toml");
    let data_dir = dir.path().join("data");
    let socket_path = dir.path().join("d.sock");

    std::fs::write(
        &config_path,
        "schema = 1\n[defaults]\npreset = \"assisted\"\n[defaults.stages]\ntriage = \"auto\"\n",
    )
    .unwrap();

    let bin = assert_cmd::cargo::cargo_bin!("agent-workflows");
    let mut child = StdCommand::new(bin)
        .args([
            "daemon",
            "run",
            "--config",
            config_path.to_str().unwrap(),
            "--socket",
            socket_path.to_str().unwrap(),
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--no-file-watch",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn daemon run");

    let client = DaemonClient::unix(&socket_path);
    // Wait for UDS socket to come up
    let mut ready = false;
    for _ in 0..80 {
        if let Ok(resp) = client.get("/healthz").await
            && resp.status == StatusCode::OK
        {
            let h: HealthResponse = resp.json().unwrap();
            assert_eq!(h.status, "ok");
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "daemon run did not become healthy in time");

    let mode = std::fs::metadata(&socket_path)
        .expect("uds metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);

    // Write valid change, send SIGHUP, verify reload!
    std::fs::write(
        &config_path,
        "schema = 1\n[defaults]\npreset = \"assisted\"\n[defaults.stages]\ntriage = \"manual\"\n",
    )
    .unwrap();
    let pid = child.id().to_string();
    let status = StdCommand::new("kill")
        .args(["-HUP", &pid])
        .status()
        .expect("send SIGHUP");
    assert!(status.success());

    let mut reloaded = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let cfg: ConfigGetResponse = client.get("/api/v1/config").await.unwrap().json().unwrap();
        if cfg.config.defaults.stages.triage == Some(aw_core::config::AutomationMode::Manual) {
            reloaded = true;
            break;
        }
    }
    assert!(reloaded, "SIGHUP should reload valid daemon.toml");

    // Now write invalid TOML, send SIGHUP, verify last-known-good is preserved!
    std::fs::write(&config_path, "schema = 1\nunknown_bad = true\n").unwrap();
    let status = StdCommand::new("kill")
        .args(["-HUP", &pid])
        .status()
        .expect("send SIGHUP");
    assert!(status.success());

    let mut saw_degraded = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let cfg: ConfigGetResponse = client.get("/api/v1/config").await.unwrap().json().unwrap();
        if cfg.config_status == "degraded" {
            assert_eq!(
                cfg.config.defaults.stages.triage,
                Some(aw_core::config::AutomationMode::Manual),
                "must keep last-known-good config on invalid SIGHUP reload"
            );
            saw_degraded = true;
            break;
        }
    }
    assert!(
        saw_degraded,
        "SIGHUP on invalid TOML should report degraded while keeping last-known-good"
    );

    // Send SIGTERM and verify graceful shutdown + socket removal
    let status = StdCommand::new("kill")
        .args(["-TERM", &pid])
        .status()
        .expect("send SIGTERM");
    assert!(status.success());

    let exit_status = child.wait().expect("wait daemon child");
    assert!(
        exit_status.success(),
        "SIGTERM should exit cleanly: {exit_status}"
    );
    assert!(!socket_path.exists(), "socket file removed on SIGTERM");
}
