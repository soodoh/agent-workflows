use aw_core::sqlite::{CURRENT_SCHEMA_VERSION, SqliteError, open_wal_database};
use aw_core::tracker::{IssuePriority, LifecycleCategory, WorkflowRole};
use aw_daemon::api::{
    AddBlockerRequest, ApiErrorBody, CommentResponse, CreateCommentRequest, CreateIssueRequest,
    EditCommentRequest, IssueDetailResponse, IssueListResponse, StatusListResponse,
    TrackerExportResponse, TrackerImportRequest, TrackerImportResponse, TriageIssueRequest,
    UpdateIssueRequest,
};
use aw_daemon::{Daemon, DaemonClient, DaemonError, DaemonLaunchOptions, hash_operator_token};
use http::StatusCode;
use tempfile::TempDir;

#[tokio::test]
async fn daemon_refuses_to_boot_when_sqlite_schema_is_newer_than_binary() {
    let dir = TempDir::new().expect("tempdir");
    let config_path = dir.path().join("daemon.toml");
    let data_dir = dir.path().join("data");
    let socket_path = dir.path().join("d.sock");
    std::fs::write(&config_path, "schema = 1\n[defaults]\npreset = \"assisted\"\n").unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    // Seed daemon.sqlite with a future schema version.
    let db_path = data_dir.join("daemon.sqlite");
    let conn = open_wal_database(&db_path).unwrap();
    let future_ver = CURRENT_SCHEMA_VERSION + 2;
    conn.execute_batch(&format!("PRAGMA user_version = {future_ver};"))
        .unwrap();
    drop(conn);

    let mut opts = DaemonLaunchOptions::new(config_path, socket_path, data_dir);
    opts.headless_secrets_only = true;
    opts.enable_signals = false;
    opts.enable_file_watch = false;

    let err = match Daemon::start(opts).await {
        Ok(_) => panic!("daemon must refuse to boot against newer SQLite schema"),
        Err(err) => err,
    };
    assert!(
        matches!(
            err,
            DaemonError::Sqlite(SqliteError::SchemaVersionTooNew {
                db_version,
                binary_version,
            }) if db_version == future_ver && binary_version == CURRENT_SCHEMA_VERSION
        ),
        "unexpected error: {err:?}"
    );
}

#[tokio::test]
async fn daemon_tracker_api_supports_full_issue_lifecycle_provenance_dag_fts_and_export_import() {
    let dir = TempDir::new().expect("tempdir");
    let repo_a = dir.path().join("repo-a");
    let repo_b = dir.path().join("repo-b");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();

    let alice_token = "alice-secret-token";
    let bob_token = "bob-secret-token";
    let alice_hash = hash_operator_token(alice_token);
    let bob_hash = hash_operator_token(bob_token);

    let daemon_toml = format!(
        r#"schema = 1

[[daemon.operators]]
name = "alice"
token_sha256 = "{alice_hash}"

[[daemon.operators]]
name = "bob"
token_sha256 = "{bob_hash}"

[defaults]
preset = "assisted"

[projects.alpha]
path = "{}"
[projects.alpha.tracker]
kind = "local"
prefix = "ALP"

[projects.beta]
path = "{}"
[projects.beta.tracker]
kind = "local"
prefix = "BET"
"#,
        repo_a.display(),
        repo_b.display()
    );

    let config_path = dir.path().join("daemon.toml");
    std::fs::write(&config_path, daemon_toml).unwrap();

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
    let alice = DaemonClient::http(format!("http://{tcp_addr}")).with_bearer_token(alice_token);
    let bob = DaemonClient::http(format!("http://{tcp_addr}")).with_bearer_token(bob_token);

    // 1. Seeded statuses
    let statuses_resp = alice.get("/api/v1/projects/alpha/statuses").await.unwrap();
    assert_eq!(statuses_resp.status, StatusCode::OK);
    let statuses: StatusListResponse = statuses_resp.json().unwrap();
    assert_eq!(statuses.statuses.len(), 5);

    // Unregistered project -> 404
    let missing_proj = alice.get("/api/v1/projects/unknown/issues").await.unwrap();
    assert_eq!(missing_proj.status, StatusCode::NOT_FOUND);

    // 2. Create two issues (one spec, one child)
    let create1 = alice
        .post_json(
            "/api/v1/projects/alpha/issues",
            &CreateIssueRequest {
                title: "Auth architecture spec".to_string(),
                description_md: "## Problem Statement\nNeed auth\n\n## User Stories\n- Login"
                    .to_string(),
                status_key: None,
                priority: IssuePriority::High,
                roles: vec![WorkflowRole::NeedsTriage],
                labels: vec!["security".to_string()],
                parent_key: None,
                assignee_handle: Some("alice".to_string()),
            },
        )
        .await
        .unwrap();
    assert_eq!(create1.status, StatusCode::CREATED);
    let i1: IssueDetailResponse = create1.json().unwrap();
    assert_eq!(i1.issue.key.as_str(), "ALP-1");
    assert_eq!(i1.issue.author_handle, "alice");
    assert!(i1.is_spec);

    let create2 = bob
        .post_json(
            "/api/v1/projects/alpha/issues",
            &CreateIssueRequest {
                title: "Implement oauth middleware".to_string(),
                description_md: "Handles bearer tokens and quartz verification".to_string(),
                status_key: None,
                priority: IssuePriority::Medium,
                roles: vec![],
                labels: vec![],
                parent_key: Some(i1.issue.key.clone()),
                assignee_handle: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(create2.status, StatusCode::CREATED);
    let i2: IssueDetailResponse = create2.json().unwrap();
    assert_eq!(i2.issue.key.as_str(), "ALP-2");
    assert_eq!(i2.issue.author_handle, "bob");
    assert!(!i2.is_spec);

    let create3 = alice
        .post_json(
            "/api/v1/projects/alpha/issues",
            &CreateIssueRequest {
                title: "Follow-up task".to_string(),
                description_md: "Depends on ALP-2".to_string(),
                status_key: None,
                priority: IssuePriority::Low,
                roles: vec![],
                labels: vec![],
                parent_key: None,
                assignee_handle: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(create3.status, StatusCode::CREATED);
    let i3: IssueDetailResponse = create3.json().unwrap();
    assert_eq!(i3.issue.key.as_str(), "ALP-3");

    // 3. Blocker DAG rules over HTTP:
    // Ancestor/descendant (ALP-1 blocked by child ALP-2) -> 422
    let anc_err = alice
        .post_json(
            "/api/v1/projects/alpha/issues/ALP-1/blockers",
            &AddBlockerRequest {
                blocked_by: i2.issue.key.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(anc_err.status, StatusCode::UNPROCESSABLE_ENTITY);
    let anc_body: ApiErrorBody = anc_err.json().unwrap();
    assert_eq!(anc_body.code, "ancestor_descendant_block");

    // Valid blocker: ALP-3 blocked by ALP-2
    let blk_ok = alice
        .post_json(
            "/api/v1/projects/alpha/issues/ALP-3/blockers",
            &AddBlockerRequest {
                blocked_by: i2.issue.key.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(blk_ok.status, StatusCode::OK);

    // Cycle: ALP-2 blocked by ALP-3 -> 422 cycle_detected
    let cyc_err = alice
        .post_json(
            "/api/v1/projects/alpha/issues/ALP-2/blockers",
            &AddBlockerRequest {
                blocked_by: i3.issue.key.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(cyc_err.status, StatusCode::UNPROCESSABLE_ENTITY);
    let cyc_body: ApiErrorBody = cyc_err.json().unwrap();
    assert_eq!(cyc_body.code, "cycle_detected");

    // 4. Triage role + provenance attributed to authenticated Operator (`bob`)
    let triage_resp = bob
        .post_json(
            "/api/v1/projects/alpha/issues/ALP-1/triage",
            &TriageIssueRequest {
                add_roles: vec![WorkflowRole::ReadyForAgent],
                remove_roles: vec![WorkflowRole::NeedsTriage],
                lifecycle: Some(LifecycleCategory::Started),
                status_key: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(triage_resp.status, StatusCode::OK);
    let triaged: IssueDetailResponse = triage_resp.json().unwrap();
    assert_eq!(triaged.issue.lifecycle, LifecycleCategory::Started);
    assert!(triaged.issue.has_role(WorkflowRole::ReadyForAgent));
    assert_eq!(
        triaged
            .issue
            .role_provenance
            .get(&WorkflowRole::ReadyForAgent)
            .unwrap()
            .set_by_handle,
        "bob"
    );

    // 5. Comments + edited_by_other across Alice -> Bob
    let c_resp = alice
        .post_json(
            "/api/v1/projects/alpha/issues/ALP-1/comments",
            &CreateCommentRequest {
                body_md: "Ship it".to_string(),
                parent_id: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(c_resp.status, StatusCode::CREATED);
    let comment: CommentResponse = c_resp.json().unwrap();
    assert_eq!(comment.comment.author_handle, "alice");
    assert!(!comment.comment.edited_by_other);

    let edit_resp = bob
        .patch_json(
            &format!(
                "/api/v1/projects/alpha/issues/ALP-1/comments/{}",
                comment.comment.id
            ),
            &EditCommentRequest {
                body_md: "Modified by Bob".to_string(),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(edit_resp.status, StatusCode::OK);
    let edited: CommentResponse = edit_resp.json().unwrap();
    assert!(edited.comment.edited_by_other);
    assert_eq!(edited.comment.edited_by_handle.as_deref(), Some("bob"));

    // 6. Edit issue + FTS5 search
    let patch_resp = alice
        .patch_json(
            "/api/v1/projects/alpha/issues/ALP-2",
            &UpdateIssueRequest {
                title: Some("Implement oauth2 middleware".to_string()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(patch_resp.status, StatusCode::OK);

    let search_resp = alice
        .get("/api/v1/projects/alpha/issues/search?q=quartz")
        .await
        .unwrap();
    assert_eq!(search_resp.status, StatusCode::OK);
    let found: IssueListResponse = search_resp.json().unwrap();
    assert_eq!(found.issues.len(), 1);
    assert_eq!(found.issues[0].key.as_str(), "ALP-2");

    // 7. Export JSON & Markdown from alpha, import into beta!
    let export_resp = alice
        .get("/api/v1/projects/alpha/tracker/export?format=json")
        .await
        .unwrap();
    assert_eq!(export_resp.status, StatusCode::OK);
    let exported: TrackerExportResponse = export_resp.json().unwrap();
    assert_eq!(exported.format, "json");
    let bundle = exported.json.expect("json bundle");
    assert_eq!(bundle.issues.len(), 3);

    let import_resp = alice
        .post_json(
            "/api/v1/projects/beta/tracker/import",
            &TrackerImportRequest {
                format: "json".to_string(),
                json: Some(bundle),
                markdown: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(import_resp.status, StatusCode::OK);
    let imported: TrackerImportResponse = import_resp.json().unwrap();
    assert_eq!(imported.imported_count, 3);

    let beta_issues: IssueListResponse = alice
        .get("/api/v1/projects/beta/issues")
        .await
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(beta_issues.issues.len(), 3);
    assert_eq!(beta_issues.issues[0].key.as_str(), "BET-1");
    assert_eq!(beta_issues.issues[2].blocked_by[0].as_str(), "BET-2");

    // Markdown export also works over API
    let md_resp = alice
        .get("/api/v1/projects/alpha/tracker/export?format=markdown")
        .await
        .unwrap();
    assert_eq!(md_resp.status, StatusCode::OK);
    let md_exported: TrackerExportResponse = md_resp.json().unwrap();
    assert!(md_exported.markdown.unwrap().contains("ALP-1"));

    daemon.shutdown().await;
}
