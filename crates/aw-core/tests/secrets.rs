use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::str::FromStr;
use std::sync::Arc;

use aw_core::secrets::{
    FileSecretStore, KeychainWithFallbackStore, SecretRef, SecretResolver, SecretStore,
};
use tempfile::TempDir;

#[test]
fn rejects_inline_plaintext_secrets_and_parses_all_four_schemes() {
    assert!(SecretRef::from_str("sk-ant-api03-plaintext").is_err());
    assert!(SecretRef::from_str("ghp_1234567890abcdef").is_err());
    assert!(SecretRef::from_str("").is_err());
    assert!(SecretRef::from_str("env:").is_err());
    assert!(SecretRef::from_str("keychain:   ").is_err());
    assert!(SecretRef::from_str("file:").is_err());
    assert!(SecretRef::from_str("cmd:").is_err());

    let k = SecretRef::from_str("keychain:github_token").expect("keychain ref");
    assert_eq!(k.to_string(), "keychain:github_token");
    assert!(!k.is_host_only_scheme());

    let e = SecretRef::from_str("env:ANTHROPIC_API_KEY").expect("env ref");
    assert_eq!(e.to_string(), "env:ANTHROPIC_API_KEY");
    assert!(!e.is_host_only_scheme());

    let f = SecretRef::from_str("file:/run/secrets/api_key").expect("file ref");
    assert_eq!(f.to_string(), "file:/run/secrets/api_key");
    assert!(f.is_host_only_scheme());

    let c = SecretRef::from_str("cmd:op read op://vault/item/key").expect("cmd ref");
    assert_eq!(c.to_string(), "cmd:op read op://vault/item/key");
    assert!(c.is_host_only_scheme());
}

#[test]
fn resolves_env_file_cmd_and_keychain_fallback_with_0600_perms_and_redacted_debug() {
    let dir = TempDir::new().expect("tempdir");

    // 1. Headless 0600 fallback store for keychain:
    let secrets_file = dir.path().join("secrets.toml");
    let store = Arc::new(KeychainWithFallbackStore::headless_only(
        FileSecretStore::new(secrets_file.clone()),
    ));
    store
        .set("provider_key", "super-secret-keychain-val")
        .expect("store secret");

    let mode = std::fs::metadata(&secrets_file)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "headless secrets file must be 0600");
    assert_eq!(
        store.list_names().expect("list"),
        vec!["provider_key".to_string()]
    );

    // 2. File secret
    let token_file = dir.path().join("token.txt");
    std::fs::write(&token_file, "file-secret-value\n").expect("write token file");

    // 3. Injected env map
    let mut env_map = HashMap::new();
    env_map.insert("AW_TEST_TOKEN".to_string(), "env-secret-value".to_string());

    let resolver = SecretResolver::with_env(store.clone(), move |k| env_map.get(k).cloned());

    let val_keychain = resolver
        .resolve(&SecretRef::from_str("keychain:provider_key").unwrap())
        .expect("resolve keychain");
    assert_eq!(val_keychain.expose(), "super-secret-keychain-val");
    assert!(!format!("{val_keychain:?}").contains("super-secret-keychain-val"));
    assert!(!format!("{val_keychain}").contains("super-secret-keychain-val"));

    let val_env = resolver
        .resolve(&SecretRef::from_str("env:AW_TEST_TOKEN").unwrap())
        .expect("resolve env");
    assert_eq!(val_env.expose(), "env-secret-value");

    let val_file = resolver
        .resolve(&SecretRef::from_str(&format!("file:{}", token_file.display())).unwrap())
        .expect("resolve file");
    assert_eq!(val_file.expose(), "file-secret-value");

    let val_cmd = resolver
        .resolve(&SecretRef::from_str("cmd:printf 'cmd-secret-value\\n'").unwrap())
        .expect("resolve cmd");
    assert_eq!(val_cmd.expose(), "cmd-secret-value");

    // Delete works and subsequent resolve fails cleanly
    assert!(store.delete("provider_key").expect("delete"));
    assert!(
        resolver
            .resolve(&SecretRef::from_str("keychain:provider_key").unwrap())
            .is_err()
    );
}

#[test]
fn headless_secrets_file_rejects_world_or_group_readable_permissions() {
    let dir = TempDir::new().expect("tempdir");
    let secrets_file = dir.path().join("secrets.toml");
    let store = FileSecretStore::new(secrets_file.clone());
    store.set("api_key", "secret-val").expect("write secret");

    // Relax permissions to 0644 -> reads must fail closed
    std::fs::set_permissions(&secrets_file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let err = store
        .get("api_key")
        .expect_err("must reject 0644 secrets file");
    assert!(
        err.to_string().contains("insecure permissions"),
        "unexpected error: {err}"
    );
}
