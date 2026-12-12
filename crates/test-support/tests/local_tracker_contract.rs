use std::sync::Arc;

use aw_core::tracker::{
    ActorRef, CreateCommentInput, CreateIssueInput, EditCommentInput, IssuePriority,
    LifecycleCategory, LocalSqliteTracker, LocalTrackerStore, Tracker, TrackerError,
    UpdateIssueInput, WorkflowRole,
};
use tempfile::TempDir;
use test_support::{FakeClock, run_tracker_contract_suite};

#[tokio::test]
async fn local_sqlite_tracker_passes_shared_tracker_contract_suite_on_tempdir_wal() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("daemon.sqlite");
    let backup_dir = dir.path().join("backups");
    let clock = Arc::new(FakeClock::default());

    let store = LocalTrackerStore::open(&db_path, &backup_dir, clock)
        .expect("open migrated local tracker store");
    let tracker = store
        .project_tracker("openfit", Some("FIT"))
        .expect("openfit local tracker");

    run_tracker_contract_suite(&tracker).await;
}

#[tokio::test]
async fn local_tracker_enforces_per_project_prefixes_revisions_and_export_import_roundtrip() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("daemon.sqlite");
    let backup_dir = dir.path().join("backups");
    let clock = Arc::new(FakeClock::default());

    let store = LocalTrackerStore::open(&db_path, &backup_dir, clock).expect("open store");
    let proj_a = store.project_tracker("alpha", Some("ALP")).unwrap();
    let proj_b = store.project_tracker("beta", Some("BET")).unwrap();

    // Explicit duplicate prefix across projects is rejected cleanly.
    let dup_err = store.project_tracker("gamma", Some("ALP"));
    assert!(matches!(dup_err, Err(TrackerError::Validation(_))));

    let alice = ActorRef::human("alice");
    let bob = ActorRef::human("bob");

    let a1 = proj_a
        .create_issue(CreateIssueInput {
            title: "Alpha root".to_string(),
            description_md: "## Problem Statement\nNeed X\n\n## User Stories\n- Y".to_string(),
            status_key: Some("backlog".to_string()),
            priority: IssuePriority::Urgent,
            roles: vec![WorkflowRole::ReadyForAgent],
            labels: vec!["spec".to_string(), "core".to_string()],
            parent_key: None,
            assignee: Some(alice.clone()),
            actor: alice.clone(),
        })
        .await
        .unwrap();
    assert_eq!(a1.key.as_str(), "ALP-1");

    let a2 = proj_a
        .create_issue(CreateIssueInput {
            title: "Alpha child".to_string(),
            description_md: "Child work".to_string(),
            status_key: None,
            priority: IssuePriority::High,
            roles: vec![WorkflowRole::NeedsTriage],
            labels: vec![],
            parent_key: Some(a1.key.clone()),
            assignee: None,
            actor: alice.clone(),
        })
        .await
        .unwrap();
    assert_eq!(a2.key.as_str(), "ALP-2");

    let a3 = proj_a
        .create_issue(CreateIssueInput {
            title: "Alpha dependent".to_string(),
            description_md: "Blocked by ALP-2".to_string(),
            status_key: None,
            priority: IssuePriority::Medium,
            roles: vec![],
            labels: vec![],
            parent_key: None,
            assignee: None,
            actor: alice.clone(),
        })
        .await
        .unwrap();
    assert_eq!(a3.key.as_str(), "ALP-3");
    proj_a.add_blocker(&a3.key, &a2.key, &alice).await.unwrap();

    let comment = proj_a
        .post_comment(
            &a1.key,
            CreateCommentInput {
                body_md: "Looks solid".to_string(),
                parent_id: None,
                actor: alice.clone(),
            },
        )
        .await
        .unwrap();
    proj_a
        .edit_comment(
            &comment.id,
            EditCommentInput {
                body_md: "Edited by Bob".to_string(),
                editor: bob.clone(),
            },
        )
        .await
        .unwrap();

    // Optimistic revision check rejects stale updates.
    let stale_err = proj_a
        .update_issue(
            &a1.key,
            UpdateIssueInput {
                title: Some("Stale".to_string()),
                expected_revision: Some(999),
                actor: Some(alice.clone()),
                ..Default::default()
            },
        )
        .await
        .expect_err("stale revision must fail with Conflict");
    assert!(matches!(stale_err, TrackerError::Conflict(_)));

    // Project B starts its own independent monotonic sequence at BET-1.
    let b1 = proj_b
        .create_issue(CreateIssueInput {
            title: "Beta one".to_string(),
            description_md: String::new(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![],
            labels: vec![],
            parent_key: None,
            assignee: None,
            actor: alice.clone(),
        })
        .await
        .unwrap();
    assert_eq!(b1.key.as_str(), "BET-1");

    // Export alpha to JSON and import into a fresh project (JSON round-trip).
    let bundle = proj_a.export_json().expect("export json");
    assert_eq!(bundle.issues.len(), 3);

    let dir2 = TempDir::new().expect("tempdir2");
    let store2 = LocalTrackerStore::open(
        &dir2.path().join("daemon.sqlite"),
        &dir2.path().join("backups"),
        Arc::new(FakeClock::default()),
    )
    .expect("open store2");
    let imported_json_proj: LocalSqliteTracker = store2
        .project_tracker("alpha-copy", Some("ALP"))
        .expect("alpha-copy");
    let imported_count = imported_json_proj
        .import_json(&bundle)
        .expect("import json bundle");
    assert_eq!(imported_count, 3);

    let fetched_a1 = imported_json_proj.get_issue(&a1.key).await.unwrap();
    assert_eq!(fetched_a1.title, "Alpha root");
    assert_eq!(fetched_a1.status_key, "backlog");
    assert!(fetched_a1.has_role(WorkflowRole::ReadyForAgent));
    assert!(fetched_a1.is_spec());
    let imported_comments = imported_json_proj.list_comments(&a1.key).await.unwrap();
    assert_eq!(imported_comments.len(), 1);
    assert!(imported_comments[0].edited_by_other);

    let fetched_a3 = imported_json_proj.get_issue(&a3.key).await.unwrap();
    assert_eq!(fetched_a3.blocked_by, vec![a2.key.clone()]);

    // Next created issue after import must allocate ALP-4 (never collide with ALP-1..3)!
    let a4 = imported_json_proj
        .create_issue(CreateIssueInput {
            title: "After import".to_string(),
            description_md: String::new(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![],
            labels: vec![],
            parent_key: None,
            assignee: None,
            actor: alice.clone(),
        })
        .await
        .unwrap();
    assert_eq!(a4.key.as_str(), "ALP-4");

    // Markdown export + import round-trip into a third database!
    let md = proj_a.export_markdown().expect("export markdown");
    assert!(md.contains("ALP-1"));
    assert!(md.contains("Alpha root"));
    assert!(md.contains("Edited by Bob"));

    let dir3 = TempDir::new().expect("tempdir3");
    let store3 = LocalTrackerStore::open(
        &dir3.path().join("daemon.sqlite"),
        &dir3.path().join("backups"),
        Arc::new(FakeClock::default()),
    )
    .expect("open store3");
    let imported_md_proj = store3
        .project_tracker("alpha-md", Some("ALP"))
        .expect("alpha-md");
    let md_count = imported_md_proj
        .import_markdown(&md)
        .expect("import markdown");
    assert_eq!(md_count, 3);

    let md_a3 = imported_md_proj.get_issue(&a3.key).await.unwrap();
    assert_eq!(md_a3.blocked_by, vec![a2.key.clone()]);
    assert_eq!(md_a3.lifecycle, LifecycleCategory::Unstarted);
}

#[tokio::test]
async fn local_tracker_dag_stress_never_admits_cycles_or_ancestor_descendant_blocks() {
    let dir = TempDir::new().expect("tempdir");
    let store = LocalTrackerStore::open(
        &dir.path().join("daemon.sqlite"),
        &dir.path().join("backups"),
        Arc::new(FakeClock::default()),
    )
    .expect("open store");
    let tracker = store.project_tracker("stress", Some("STR")).unwrap();
    let human = ActorRef::human("alice");

    // Create 12 issues with a mix of parent-child trees.
    let mut keys: Vec<aw_core::tracker::IssueRef> = Vec::new();
    for i in 0..12usize {
        let parent = match i {
            1 => Some(keys[0].clone()),
            2 => Some(keys[1].clone()),
            4 => Some(keys[3].clone()),
            _ => None,
        };
        let issue = tracker
            .create_issue(CreateIssueInput {
                title: format!("Node {i}"),
                description_md: String::new(),
                status_key: None,
                priority: IssuePriority::None,
                roles: vec![],
                labels: vec![],
                parent_key: parent,
                assignee: None,
                actor: human.clone(),
            })
            .await
            .unwrap();
        keys.push(issue.key);
    }

    // Deterministically attempt every pair (i, j) in scrambled order.
    let mut state: u64 = 0x5EED_CAFE_1234_5678;
    for _ in 0..200 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let a = ((state >> 32) as usize) % keys.len();
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let b = ((state >> 32) as usize) % keys.len();
        let _ = tracker.add_blocker(&keys[a], &keys[b], &human).await;
    }

    // Verify graph invariant: build adjacency from public get_issue() and assert zero cycles
    // and zero ancestor/descendant blocking edges!
    let mut edges = std::collections::BTreeMap::new();
    let mut parents = std::collections::BTreeMap::new();
    for k in &keys {
        let issue = tracker.get_issue(k).await.unwrap();
        edges.insert(k.clone(), issue.blocked_by.clone());
        parents.insert(k.clone(), issue.parent_key.clone());
    }

    // Check cycle-freedom via DFS 3-color marking.
    let mut color = std::collections::BTreeMap::new(); // 1=visiting, 2=done
    fn dfs(
        node: &aw_core::tracker::IssueRef,
        edges: &std::collections::BTreeMap<
            aw_core::tracker::IssueRef,
            Vec<aw_core::tracker::IssueRef>,
        >,
        color: &mut std::collections::BTreeMap<aw_core::tracker::IssueRef, u8>,
    ) {
        color.insert(node.clone(), 1);
        if let Some(neighbors) = edges.get(node) {
            for next in neighbors {
                match color.get(next).copied().unwrap_or(0) {
                    1 => panic!("cycle detected involving {node} -> {next}"),
                    0 => dfs(next, edges, color),
                    _ => {}
                }
            }
        }
        color.insert(node.clone(), 2);
    }
    for k in &keys {
        if color.get(k).copied().unwrap_or(0) == 0 {
            dfs(k, &edges, &mut color);
        }
    }

    // Check zero ancestor/descendant edges.
    let is_ancestor = |anc: &aw_core::tracker::IssueRef,
                       desc: &aw_core::tracker::IssueRef|
     -> bool {
        let mut cur = parents.get(desc).and_then(|p| p.as_ref());
        while let Some(p) = cur {
            if p == anc {
                return true;
            }
            cur = parents.get(p).and_then(|gp| gp.as_ref());
        }
        false
    };
    for (issue, blockers) in &edges {
        for blocker in blockers {
            assert_ne!(issue, blocker, "self-edge found on {issue}");
            assert!(
                !is_ancestor(issue, blocker) && !is_ancestor(blocker, issue),
                "ancestor/descendant edge found between {issue} and {blocker}"
            );
        }
    }
}
