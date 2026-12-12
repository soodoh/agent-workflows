use std::os::unix::fs::PermissionsExt;

use assert_cmd::Command;
use aw_core::tracker::{LifecycleCategory, WorkflowRole};
use aw_daemon::api::{
    CommentResponse, IssueDetailResponse, IssueListResponse, TrackerImportResponse,
};
use predicates::prelude::*;
use tempfile::TempDir;
use test_support::TestDaemon;

fn aw_cmd() -> Command {
    Command::new(assert_cmd::cargo::cargo_bin!("agent-workflows"))
}

fn write_executable_script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod +x");
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_issues_and_tracker_commands_operate_strictly_over_daemon_api_with_editor_support() {
    let work = TempDir::new().expect("work tempdir");
    let repo_a = work.path().join("repo-a");
    let repo_b = work.path().join("repo-b");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();

    let daemon_toml = format!(
        r#"schema = 1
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

    let daemon = TestDaemon::start_with_toml(&daemon_toml, false).await;
    let sock = daemon.socket_path().to_str().unwrap().to_string();

    // 1. `issues create` with $EDITOR support
    let fake_create_editor = write_executable_script(
        work.path(),
        "fake-create-editor.sh",
        r#"#!/bin/sh
cat <<'EOF' > "$1"
# Editor Authored Spec

## Problem Statement
Need local CLI authoring over Daemon API.

## User Stories
- As an Operator I can write issues in $EDITOR.
EOF
"#,
    );
    let sock_c = sock.clone();
    let ed_c = fake_create_editor.clone();
    let create1_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .env_remove("VISUAL")
            .env("EDITOR", ed_c)
            .args([
                "issues",
                "create",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
                "--editor",
                "--role",
                "needs-triage",
                "--label",
                "cli",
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
    let created1: IssueDetailResponse = serde_json::from_slice(&create1_out).unwrap();
    assert_eq!(created1.issue.key.as_str(), "ALP-1");
    assert_eq!(created1.issue.title, "Editor Authored Spec");
    assert!(created1.is_spec);
    assert!(created1.issue.has_role(WorkflowRole::NeedsTriage));

    // 2. `issues create` via flags (child issue ALP-2 and independent ALP-3)
    let sock_c = sock.clone();
    let create2_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "create",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
                "--title",
                "Implement FTS5 search",
                "--body",
                "Index obsidian quartz notes",
                "--parent",
                "ALP-1",
                "--priority",
                "high",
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
    let created2: IssueDetailResponse = serde_json::from_slice(&create2_out).unwrap();
    assert_eq!(created2.issue.key.as_str(), "ALP-2");
    assert_eq!(
        created2.issue.parent_key.as_ref().map(|k| k.as_str()),
        Some("ALP-1")
    );

    let sock_c = sock.clone();
    tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "create",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
                "--title",
                "Downstream task",
                "--body",
                "Depends on search",
            ])
            .assert()
            .success()
            .stdout(predicate::str::contains("ALP-3"));
    })
    .await
    .unwrap();

    // 3. `issues block` (valid blocker + cycle rejection + remove)
    let sock_c = sock.clone();
    tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "block",
                "ALP-3",
                "--by",
                "ALP-2",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
            ])
            .assert()
            .success();
    })
    .await
    .unwrap();

    // Cycle attempt (ALP-2 blocked by ALP-3) MUST fail non-zero!
    let sock_c = sock.clone();
    tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "block",
                "ALP-2",
                "--by",
                "ALP-3",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
            ])
            .assert()
            .failure()
            .stderr(predicate::str::contains("cycle"));
    })
    .await
    .unwrap();

    // 4. `issues list --unblocked` excludes ALP-3 while ALP-2 is open
    let sock_c = sock.clone();
    let list_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "list",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
                "--unblocked",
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
    let listed: IssueListResponse = serde_json::from_slice(&list_out).unwrap();
    assert!(listed.issues.iter().any(|i| i.key.as_str() == "ALP-1"));
    assert!(listed.issues.iter().any(|i| i.key.as_str() == "ALP-2"));
    assert!(!listed.issues.iter().any(|i| i.key.as_str() == "ALP-3"));

    // 4b. `issues block --remove` unblocks ALP-3 (then re-block to verify export preserves it)
    let sock_c = sock.clone();
    tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "block",
                "ALP-3",
                "--by",
                "ALP-2",
                "--remove",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
            ])
            .assert()
            .success();
    })
    .await
    .unwrap();

    let sock_c = sock.clone();
    tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "block",
                "ALP-3",
                "--by",
                "ALP-2",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
            ])
            .assert()
            .success();
    })
    .await
    .unwrap();

    // 5. `issues triage` transitions role + lifecycle
    let sock_c = sock.clone();
    let triage_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "triage",
                "ALP-1",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
                "--add-role",
                "ready-for-agent",
                "--remove-role",
                "needs-triage",
                "--lifecycle",
                "started",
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
    let triaged: IssueDetailResponse = serde_json::from_slice(&triage_out).unwrap();
    assert!(triaged.issue.has_role(WorkflowRole::ReadyForAgent));
    assert!(!triaged.issue.has_role(WorkflowRole::NeedsTriage));
    assert_eq!(triaged.issue.lifecycle, LifecycleCategory::Started);

    // 6. `issues edit` using $EDITOR round-trip (preserves/edits pre-populated issue)
    let fake_edit_editor = write_executable_script(
        work.path(),
        "fake-edit-editor.sh",
        r#"#!/bin/sh
# Verify the pre-populated file contains current title before rewriting
grep -q "Implement FTS5 search" "$1" || exit 42
cat <<'EOF' > "$1"
# Implement FTS5 search v2

Updated obsidian sapphire notes
EOF
"#,
    );
    let sock_c = sock.clone();
    let ed_c = fake_edit_editor.clone();
    let edit_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .env_remove("VISUAL")
            .env("EDITOR", ed_c)
            .args([
                "issues",
                "edit",
                "ALP-2",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
                "--editor",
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
    let edited: IssueDetailResponse = serde_json::from_slice(&edit_out).unwrap();
    assert_eq!(edited.issue.title, "Implement FTS5 search v2");
    assert!(edited.issue.description_md.contains("sapphire"));

    // 7. `issues search` hits FTS5 over Daemon API
    let sock_c = sock.clone();
    let search_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "search",
                "sapphire",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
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
    let searched: IssueListResponse = serde_json::from_slice(&search_out).unwrap();
    assert_eq!(searched.issues.len(), 1);
    assert_eq!(searched.issues[0].key.as_str(), "ALP-2");

    // 8. `issues comment` (create as alice, edit as bob -> edited_by_other = true) + `issues view`
    let sock_c = sock.clone();
    let c_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "comment",
                "ALP-1",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
                "--operator",
                "alice",
                "--body",
                "Approved for implementation",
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
    let posted_comment: CommentResponse = serde_json::from_slice(&c_out).unwrap();
    assert!(!posted_comment.comment.edited_by_other);

    let sock_c = sock.clone();
    let cid = posted_comment.comment.id.to_string();
    let c_edit_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "comment",
                "ALP-1",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
                "--operator",
                "bob",
                "--edit",
                &cid,
                "--body",
                "Edited by Bob",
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
    let edited_comment: CommentResponse = serde_json::from_slice(&c_edit_out).unwrap();
    assert!(edited_comment.comment.edited_by_other);

    let sock_c = sock.clone();
    tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "view",
                "ALP-1",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
            ])
            .assert()
            .success()
            .stdout(predicate::str::contains("ALP-1"))
            .stdout(predicate::str::contains("Editor Authored Spec"))
            .stdout(predicate::str::contains("Edited by Bob"));
    })
    .await
    .unwrap();

    // 9. `tracker export` (JSON + Markdown) and `tracker import` into project `beta`
    let export_json_path = work.path().join("alpha-export.json");
    let export_md_path = work.path().join("alpha-export.md");

    let sock_c = sock.clone();
    let ejp = export_json_path.clone();
    tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "tracker",
                "export",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
                "--format",
                "json",
                "--output",
                ejp.to_str().unwrap(),
            ])
            .assert()
            .success();
    })
    .await
    .unwrap();

    let sock_c = sock.clone();
    let emp = export_md_path.clone();
    tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "tracker",
                "export",
                "--project",
                "alpha",
                "--socket",
                &sock_c,
                "--format",
                "markdown",
                "--output",
                emp.to_str().unwrap(),
            ])
            .assert()
            .success();
    })
    .await
    .unwrap();
    let md_text = std::fs::read_to_string(&export_md_path).unwrap();
    assert!(md_text.contains("ALP-1"));
    assert!(md_text.contains("Implement FTS5 search v2"));

    let sock_c = sock.clone();
    let ejp = export_json_path.clone();
    let imp_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "tracker",
                "import",
                "--project",
                "beta",
                "--socket",
                &sock_c,
                "--format",
                "json",
                "--input",
                ejp.to_str().unwrap(),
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
    let imp_res: TrackerImportResponse = serde_json::from_slice(&imp_out).unwrap();
    assert_eq!(imp_res.imported_count, 3);

    // Verify beta received the imported issues strictly over API!
    let sock_c = sock.clone();
    let beta_out = tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "list",
                "--project",
                "beta",
                "--socket",
                &sock_c,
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
    let beta_list: IssueListResponse = serde_json::from_slice(&beta_out).unwrap();
    assert_eq!(beta_list.issues.len(), 3);
    assert_eq!(beta_list.issues[0].key.as_str(), "BET-1");

    // 10. Verify CLI fails cleanly when Daemon socket does not exist (never opens SQLite directly).
    let missing_sock = work.path().join("does-not-exist.sock");
    tokio::task::spawn_blocking(move || {
        aw_cmd()
            .args([
                "issues",
                "list",
                "--project",
                "alpha",
                "--socket",
                missing_sock.to_str().unwrap(),
            ])
            .assert()
            .failure();
    })
    .await
    .unwrap();

    daemon.shutdown().await;
}
