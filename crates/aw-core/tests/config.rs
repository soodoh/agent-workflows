use aw_core::config::{
    AutomationMode, AutomationPreset, ClientConfig, ConfigLayerKind, ConfigSource, DaemonConfig,
    MergePolicy, PolicyLayer, RepoConfig, StagePoliciesLayer, config_schema_json,
    resolve_project_policy,
};

#[test]
fn all_three_layers_require_schema_1_and_deny_unknown_fields() {
    // Missing schema fails
    assert!(DaemonConfig::from_toml_str("[daemon]\n").is_err());
    assert!(ClientConfig::from_toml_str("[tui]\n").is_err());
    assert!(RepoConfig::from_toml_str("preset = \"assisted\"\n").is_err());

    // Wrong schema version fails
    assert!(DaemonConfig::from_toml_str("schema = 2\n").is_err());
    assert!(ClientConfig::from_toml_str("schema = 99\n").is_err());
    assert!(RepoConfig::from_toml_str("schema = 0\n").is_err());

    // Unknown fields fail closed on all three layers
    assert!(DaemonConfig::from_toml_str("schema = 1\nunknown_top = true\n").is_err());
    assert!(ClientConfig::from_toml_str("schema = 1\n[tui]\nfake_opt = 1\n").is_err());
    assert!(RepoConfig::from_toml_str("schema = 1\n[stages]\nbogus_stage = \"auto\"\n").is_err());

    // Valid minimal configs succeed
    let daemon = DaemonConfig::from_toml_str("schema = 1\n").expect("valid daemon config");
    assert_eq!(daemon.schema, 1);

    let client = ClientConfig::from_toml_str("schema = 1\n").expect("valid client config");
    assert_eq!(client.schema, 1);

    let repo = RepoConfig::from_toml_str("schema = 1\n").expect("valid repo config");
    assert_eq!(repo.schema, 1);
}

#[test]
fn rejects_inline_plaintext_secrets_in_toml() {
    let bad_daemon = r#"
schema = 1

[gateways.anthropic_direct]
mode = "direct_api"
base_url = "https://api.anthropic.com"
api_key = "sk-ant-api03-RAW-PLAINTEXT-SECRET"
"#;
    let err = DaemonConfig::from_toml_str(bad_daemon).expect_err("must reject plaintext secret");
    let msg = err.to_string();
    assert!(
        msg.contains("plaintext") || msg.contains("SecretRef"),
        "unexpected error: {msg}"
    );

    let bad_client = r#"
schema = 1

[profiles.prod]
endpoint = "https://daemon.example.com"
auth_token = "raw-bearer-token-no-prefix"
"#;
    assert!(ClientConfig::from_toml_str(bad_client).is_err());
}

#[test]
fn merges_tables_field_by_field_with_exact_precedence_and_provenance() {
    let daemon_toml = r#"
schema = 1

[defaults]
preset = "assisted"

[defaults.stages]
triage = "auto"
review = "auto"
implement = "confirm"

[defaults.budgets]
review_rounds = 4
ci_fix_attempts = 3

[projects.openfit]
path = "/tmp/openfit"

[projects.openfit.stages]
triage = "manual"

[projects.openfit.budgets]
ci_fix_attempts = 5
"#;

    let repo_toml = r#"
schema = 1

[stages]
implement = "auto"
fix = "confirm"

[budgets]
conflict_attempts = 6
"#;

    let daemon = DaemonConfig::from_toml_str(daemon_toml).expect("daemon config");
    let repo = RepoConfig::from_toml_str(repo_toml).expect("repo config");

    let env_override = PolicyLayer {
        stages: StagePoliciesLayer {
            fix: Some(AutomationMode::Auto),
            ..Default::default()
        },
        ..Default::default()
    };
    let cli_override = PolicyLayer {
        merge_policy: Some(MergePolicy::Auto),
        ..Default::default()
    };

    let proj_layer = daemon.projects.get("openfit").map(|p| p.to_policy_layer());
    let resolved = resolve_project_policy(
        Some("openfit"),
        &daemon.defaults,
        Some(&repo),
        proj_layer.as_ref(),
        Some(&env_override),
        Some(&cli_override),
    )
    .expect("resolve merged policy");

    // CLI > env > daemon [projects.<id>] > repo > daemon [defaults] > built-in
    // Field-by-field merge inside [stages]:
    assert_eq!(resolved.stages.triage.value, AutomationMode::Manual);
    assert_eq!(
        resolved.stages.triage.source,
        ConfigSource::DaemonProject("openfit".to_string())
    );

    assert_eq!(resolved.stages.implement.value, AutomationMode::Auto);
    assert_eq!(resolved.stages.implement.source, ConfigSource::RepoConfig);

    assert_eq!(resolved.stages.review.value, AutomationMode::Auto);
    assert_eq!(resolved.stages.review.source, ConfigSource::DaemonDefaults);

    assert_eq!(resolved.stages.fix.value, AutomationMode::Auto);
    assert_eq!(resolved.stages.fix.source, ConfigSource::Env);

    // Preset from daemon.defaults ("assisted") fills to_tickets = confirm
    assert_eq!(resolved.stages.to_tickets.value, AutomationMode::Confirm);
    assert_eq!(
        resolved.stages.to_tickets.source,
        ConfigSource::DaemonDefaults
    );

    // CLI sets merge_policy = auto (allowed because effective review == auto)
    assert_eq!(resolved.merge_policy.value, MergePolicy::Auto);
    assert_eq!(resolved.merge_policy.source, ConfigSource::Cli);

    // Field-by-field merge inside [budgets]:
    assert_eq!(resolved.budgets.review_rounds.value, 4);
    assert_eq!(
        resolved.budgets.review_rounds.source,
        ConfigSource::DaemonDefaults
    );
    assert_eq!(resolved.budgets.ci_fix_attempts.value, 5);
    assert_eq!(
        resolved.budgets.ci_fix_attempts.source,
        ConfigSource::DaemonProject("openfit".to_string())
    );
    assert_eq!(resolved.budgets.conflict_attempts.value, 6);
    assert_eq!(
        resolved.budgets.conflict_attempts.source,
        ConfigSource::RepoConfig
    );
    // Built-in default preserved for untouched field
    assert!(resolved.budgets.crash_lease_attempts.value > 0);
    assert_eq!(
        resolved.budgets.crash_lease_attempts.source,
        ConfigSource::BuiltIn
    );
}

#[test]
fn refuses_auto_merge_when_review_stage_is_not_auto() {
    let bad_repo = RepoConfig::from_toml_str(
        r#"
schema = 1
merge_policy = "auto"

[stages]
review = "manual"
"#,
    )
    .expect("parse repo");

    let defaults = PolicyLayer {
        preset: Some(AutomationPreset::Assisted),
        ..Default::default()
    };

    let err = resolve_project_policy(None, &defaults, Some(&bad_repo), None, None, None)
        .expect_err("must refuse merge_policy=auto when review!=auto");
    assert!(
        err.to_string().contains("merge_policy") && err.to_string().contains("review"),
        "unexpected error: {err}"
    );
}

#[test]
fn generates_valid_json_schema_for_all_three_layers() {
    for layer in [
        ConfigLayerKind::Daemon,
        ConfigLayerKind::Client,
        ConfigLayerKind::Repo,
    ] {
        let json_str = config_schema_json(layer).expect("schema json");
        let parsed: serde_json::Value = serde_json::from_str(&json_str).expect("valid json");
        assert!(parsed.get("$schema").is_some());
        assert!(parsed.get("properties").is_some());
    }
}

#[test]
fn loads_repo_config_strictly_from_trusted_base_branch_ignoring_untrusted_working_tree() {
    use std::process::Command;
    use tempfile::TempDir;

    let dir = TempDir::new().expect("tempdir");
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);

    std::fs::create_dir_all(dir.path().join(".agent-workflows")).unwrap();
    std::fs::write(
        dir.path().join(".agent-workflows/config.toml"),
        "schema = 1\nmerge_policy = \"manual\"\n[stages]\nreview = \"auto\"\n",
    )
    .unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "trusted base config"]);

    // Tamper with working tree (simulating an untrusted PR head)
    std::fs::write(
        dir.path().join(".agent-workflows/config.toml"),
        "schema = 1\nmerge_policy = \"auto\"\n[stages]\nreview = \"off\"\n",
    )
    .unwrap();

    let trusted = RepoConfig::from_trusted_git_ref(dir.path(), "main")
        .expect("load trusted base")
        .expect("repo config exists on main");
    assert_eq!(trusted.merge_policy, Some(MergePolicy::Manual));
    assert_eq!(trusted.stages.review, Some(AutomationMode::Auto));
}

#[test]
fn repo_config_forbids_daemon_only_sections() {
    assert!(
        RepoConfig::from_toml_str("schema = 1\n[harnesses.claude]\nbinary = \"/bin/sh\"\n")
            .is_err()
    );
    assert!(
        RepoConfig::from_toml_str("schema = 1\n[retro]\nautomation_target = \"org/repo\"\n")
            .is_err()
    );
}
