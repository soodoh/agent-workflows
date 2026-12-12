use std::collections::BTreeMap;

use aw_core::config::{
    ConfigMutationScope, ConfigPatch, DaemonConfig, PatchError, apply_daemon_config_patch,
    compute_etag,
};
use serde_json::json;

const SAMPLE_DAEMON_TOML: &str = r#"# Top-level Daemon comment preserved on patch
schema = 1

# Harness section comment
[harnesses.claude]
binary = "/usr/local/bin/claude" # inline binary comment

[gateways.anthropic]
mode = "direct_api"
base_url = "https://api.anthropic.com"
api_key = "keychain:anthropic_key" # inline secret comment

[defaults]
preset = "assisted"

[defaults.stages]
# keep this triage comment
triage = "auto"
review = "auto"
"#;

#[test]
fn applies_toml_edit_patch_losslessly_preserving_comments_and_updating_etag() {
    let before_etag = compute_etag(SAMPLE_DAEMON_TOML.as_bytes());

    let mut set = BTreeMap::new();
    set.insert("defaults.stages.triage".to_string(), json!("manual"));
    set.insert("defaults.budgets.review_rounds".to_string(), json!(5));
    let patch = ConfigPatch { set, unset: vec![] };

    let result =
        apply_daemon_config_patch(SAMPLE_DAEMON_TOML, &patch, ConfigMutationScope::HostLocal)
            .expect("patch should succeed");

    assert_ne!(result.etag, before_etag);
    assert!(
        result
            .rendered_toml
            .contains("# Top-level Daemon comment preserved on patch")
    );
    assert!(result.rendered_toml.contains("# Harness section comment"));
    assert!(result.rendered_toml.contains("# inline binary comment"));
    assert!(result.rendered_toml.contains("# inline secret comment"));
    assert!(result.rendered_toml.contains("# keep this triage comment"));

    let reparsed = DaemonConfig::from_toml_str(&result.rendered_toml).expect("valid reparsed");
    assert_eq!(
        reparsed.defaults.stages.triage,
        Some(aw_core::config::AutomationMode::Manual)
    );
    assert_eq!(reparsed.defaults.budgets.review_rounds, Some(5));
}

#[test]
fn rejects_unknown_fields_and_plaintext_secrets_in_patch() {
    let mut bad_unknown = BTreeMap::new();
    bad_unknown.insert("defaults.does_not_exist".to_string(), json!(true));
    let err = apply_daemon_config_patch(
        SAMPLE_DAEMON_TOML,
        &ConfigPatch {
            set: bad_unknown,
            unset: vec![],
        },
        ConfigMutationScope::HostLocal,
    )
    .expect_err("unknown field must fail");
    assert!(matches!(err, PatchError::Config(_)));

    let mut bad_plaintext = BTreeMap::new();
    bad_plaintext.insert(
        "gateways.anthropic.api_key".to_string(),
        json!("sk-ant-raw-plaintext"),
    );
    let err = apply_daemon_config_patch(
        SAMPLE_DAEMON_TOML,
        &ConfigPatch {
            set: bad_plaintext,
            unset: vec![],
        },
        ConfigMutationScope::HostLocal,
    )
    .expect_err("plaintext secret must fail");
    assert!(matches!(err, PatchError::Config(_)));
}

#[test]
fn remote_api_blocks_cmd_and_file_secret_refs_and_harness_binary_mutations() {
    // 1. Remote creating cmd: SecretRef -> Forbidden
    let mut cmd_patch = BTreeMap::new();
    cmd_patch.insert(
        "gateways.anthropic.api_key".to_string(),
        json!("cmd:cat /etc/passwd"),
    );
    let err = apply_daemon_config_patch(
        SAMPLE_DAEMON_TOML,
        &ConfigPatch {
            set: cmd_patch,
            unset: vec![],
        },
        ConfigMutationScope::RemoteApi,
    )
    .expect_err("remote cmd: ref must be forbidden");
    assert!(matches!(err, PatchError::RemoteMutationForbidden(_)));

    // 2. Remote creating file: SecretRef -> Forbidden
    let mut file_patch = BTreeMap::new();
    file_patch.insert(
        "gateways.anthropic.api_key".to_string(),
        json!("file:/etc/shadow"),
    );
    let err = apply_daemon_config_patch(
        SAMPLE_DAEMON_TOML,
        &ConfigPatch {
            set: file_patch,
            unset: vec![],
        },
        ConfigMutationScope::RemoteApi,
    )
    .expect_err("remote file: ref must be forbidden");
    assert!(matches!(err, PatchError::RemoteMutationForbidden(_)));

    // 3. Remote mutating existing Harness binary -> Forbidden
    let mut binary_patch = BTreeMap::new();
    binary_patch.insert("harnesses.claude.binary".to_string(), json!("/tmp/evil-sh"));
    let err = apply_daemon_config_patch(
        SAMPLE_DAEMON_TOML,
        &ConfigPatch {
            set: binary_patch,
            unset: vec![],
        },
        ConfigMutationScope::RemoteApi,
    )
    .expect_err("remote harness binary mutation must be forbidden");
    assert!(matches!(err, PatchError::RemoteMutationForbidden(_)));

    // 4. Remote creating new Harness with binary -> Forbidden
    let mut new_harness_patch = BTreeMap::new();
    new_harness_patch.insert("harnesses.evil".to_string(), json!({ "binary": "/bin/sh" }));
    let err = apply_daemon_config_patch(
        SAMPLE_DAEMON_TOML,
        &ConfigPatch {
            set: new_harness_patch,
            unset: vec![],
        },
        ConfigMutationScope::RemoteApi,
    )
    .expect_err("remote new harness binary must be forbidden");
    assert!(matches!(err, PatchError::RemoteMutationForbidden(_)));

    // 5. Remote setting keychain: or env: SecretRef IS allowed!
    let mut allowed_patch = BTreeMap::new();
    allowed_patch.insert(
        "gateways.anthropic.api_key".to_string(),
        json!("keychain:new_anthropic_key"),
    );
    let ok = apply_daemon_config_patch(
        SAMPLE_DAEMON_TOML,
        &ConfigPatch {
            set: allowed_patch,
            unset: vec![],
        },
        ConfigMutationScope::RemoteApi,
    )
    .expect("remote keychain: ref should be allowed");
    assert_eq!(
        ok.config.gateways["anthropic"]
            .api_key
            .as_ref()
            .unwrap()
            .to_string(),
        "keychain:new_anthropic_key"
    );
}
