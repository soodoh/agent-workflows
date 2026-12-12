use aw_core::tracker::{
    ActorKind, ActorRef, CreateCommentInput, CreateIssueInput, EditCommentInput, IssueFilter,
    IssuePriority, IssueRef, LifecycleCategory, MAX_AGENT_HIERARCHY_DEPTH, Tracker, TrackerError,
    TrustPolicy, TrustViolation, UpdateIssueInput, WorkflowRole,
};

/// Shared parameterized behavioral contract suite for any [`Tracker`] implementation
/// (built-in Local SQLite Tracker, GitHub Issues #300, Linear #302, future Jira).
///
/// Runs capability-gated behavioral assertions at the public [`Tracker`] seam without
/// inspecting backend internals.
pub async fn run_tracker_contract_suite<T: Tracker>(tracker: &T) {
    contract_seeded_statuses_cover_four_lifecycle_categories(tracker).await;
    contract_crud_monotonic_immutable_keys(tracker).await;
    contract_two_axis_orthogonality_and_provenance(tracker).await;
    if tracker.capabilities().native_sub_issues {
        contract_parent_hierarchy_and_agent_depth_cap(tracker).await;
    }
    if tracker.capabilities().native_blocking_edges {
        contract_blocks_dag_invariants(tracker).await;
    }
    contract_comments_and_edited_by_other_provenance(tracker).await;
    contract_fence_aware_spec_detection_and_spec_tag(tracker).await;
    contract_filtering_search_and_events(tracker).await;
}

pub async fn contract_seeded_statuses_cover_four_lifecycle_categories<T: Tracker>(tracker: &T) {
    let statuses = tracker.list_statuses().await.expect("list_statuses");
    assert!(
        statuses.len() >= 4,
        "tracker must expose at least one status per lifecycle category"
    );
    for cat in LifecycleCategory::ALL {
        assert!(
            statuses.iter().any(|s| s.category == cat),
            "missing status for lifecycle category {cat}"
        );
    }
}

pub async fn contract_crud_monotonic_immutable_keys<T: Tracker>(tracker: &T) {
    let alice = ActorRef::human("alice");

    let first = tracker
        .create_issue(CreateIssueInput {
            title: "First issue".to_string(),
            description_md: "Initial description".to_string(),
            status_key: None,
            priority: IssuePriority::Medium,
            roles: vec![WorkflowRole::NeedsTriage],
            labels: vec!["backend".to_string()],
            parent_key: None,
            assignee: Some(alice.clone()),
            actor: alice.clone(),
        })
        .await
        .expect("create first issue");

    let second = tracker
        .create_issue(CreateIssueInput {
            title: "Second issue".to_string(),
            description_md: String::new(),
            status_key: None,
            priority: IssuePriority::Low,
            roles: vec![],
            labels: vec![],
            parent_key: None,
            assignee: None,
            actor: alice.clone(),
        })
        .await
        .expect("create second issue");

    assert_ne!(first.key, second.key);
    assert!(
        second.number > first.number,
        "issue numbers must be strictly monotonic ({} vs {})",
        second.number,
        first.number
    );
    assert_eq!(first.lifecycle, LifecycleCategory::Unstarted);
    assert_eq!(first.priority, IssuePriority::Medium);
    assert_eq!(first.labels, vec!["backend".to_string()]);
    assert_eq!(first.author_handle, "alice");
    assert_eq!(first.assignee_handle.as_deref(), Some("alice"));

    let updated = tracker
        .update_issue(
            &first.key,
            UpdateIssueInput {
                title: Some("First issue (renamed)".to_string()),
                description_md: Some("Updated description".to_string()),
                priority: Some(IssuePriority::High),
                add_labels: vec!["urgent-fix".to_string()],
                remove_labels: vec!["backend".to_string()],
                actor: Some(alice.clone()),
                ..Default::default()
            },
        )
        .await
        .expect("update first issue");

    // Key and number are strictly immutable across edits.
    assert_eq!(updated.key, first.key);
    assert_eq!(updated.number, first.number);
    assert_eq!(updated.title, "First issue (renamed)");
    assert_eq!(updated.description_md, "Updated description");
    assert_eq!(updated.priority, IssuePriority::High);
    assert_eq!(updated.labels, vec!["urgent-fix".to_string()]);
    assert!(updated.revision > first.revision);

    let fetched = tracker.get_issue(&first.key).await.expect("get_issue");
    assert_eq!(fetched.title, "First issue (renamed)");

    let missing = tracker
        .get_issue(&IssueRef::new("NONEXISTENT-999999"))
        .await
        .expect_err("missing issue must return NotFound");
    assert!(matches!(missing, TrackerError::NotFound(_)));
}

pub async fn contract_two_axis_orthogonality_and_provenance<T: Tracker>(tracker: &T) {
    let external = ActorRef::human("external-user");
    let bot = ActorRef::agent("aw-bot");
    let operator = ActorRef::human("alice");

    let issue = tracker
        .create_issue(CreateIssueInput {
            title: "External bug report".to_string(),
            description_md: "Steps to reproduce".to_string(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![WorkflowRole::NeedsTriage],
            labels: vec![],
            parent_key: None,
            assignee: None,
            actor: external.clone(),
        })
        .await
        .expect("create external issue");

    assert_eq!(issue.lifecycle, LifecycleCategory::Unstarted);
    assert_eq!(issue.roles, vec![WorkflowRole::NeedsTriage]);

    // Modifying WorkflowRoles MUST NOT alter LifecycleCategory.
    let role_updated = tracker
        .set_workflow_roles(
            &issue.key,
            &[WorkflowRole::ReadyForAgent],
            &[WorkflowRole::NeedsTriage],
            &bot,
        )
        .await
        .expect("bot sets ready-for-agent");
    assert_eq!(role_updated.lifecycle, LifecycleCategory::Unstarted);
    assert_eq!(role_updated.roles, vec![WorkflowRole::ReadyForAgent]);

    let trust = TrustPolicy::new(vec!["alice".to_string()], vec!["aw-bot".to_string()]);
    assert!(
        matches!(
            trust.can_trigger_ready_for_agent(&role_updated),
            Err(TrustViolation::UntrustedAuthorRequiresOperator { .. })
        ),
        "agent applying ready-for-agent to untrusted-author issue must fail TrustPolicy"
    );

    // Trusted human Operator re-applies ready-for-agent -> now passes TrustPolicy!
    let operator_approved = tracker
        .set_workflow_roles(&issue.key, &[WorkflowRole::ReadyForAgent], &[], &operator)
        .await
        .expect("operator applies ready-for-agent");
    assert_eq!(trust.can_trigger_ready_for_agent(&operator_approved), Ok(()));

    // Transitioning across all 4 LifecycleCategory values preserves orthogonal WorkflowRoles.
    let started = tracker
        .transition_lifecycle(&issue.key, LifecycleCategory::Started, &bot)
        .await
        .expect("transition to Started");
    assert_eq!(started.lifecycle, LifecycleCategory::Started);
    assert!(started.has_role(WorkflowRole::ReadyForAgent));
    assert!(started.started_at.is_some());

    let done = tracker
        .transition_lifecycle(&issue.key, LifecycleCategory::Done, &bot)
        .await
        .expect("transition to Done");
    assert_eq!(done.lifecycle, LifecycleCategory::Done);
    assert!(done.has_role(WorkflowRole::ReadyForAgent));
    assert!(done.completed_at.is_some());

    let canceled = tracker
        .transition_lifecycle(&issue.key, LifecycleCategory::Canceled, &operator)
        .await
        .expect("transition to Canceled");
    assert_eq!(canceled.lifecycle, LifecycleCategory::Canceled);
    assert!(canceled.has_role(WorkflowRole::ReadyForAgent));
    assert!(canceled.canceled_at.is_some());

    // All 7 canonical WorkflowRoles are supported orthogonally.
    let all_roles = tracker
        .set_workflow_roles(&issue.key, &WorkflowRole::ALL, &[], &operator)
        .await
        .expect("apply all 7 workflow roles");
    for role in WorkflowRole::ALL {
        assert!(all_roles.has_role(role), "missing role {role}");
    }
}

pub async fn contract_parent_hierarchy_and_agent_depth_cap<T: Tracker>(tracker: &T) {
    let human = ActorRef::human("alice");
    let agent = ActorRef::agent("aw-bot");

    let root = tracker
        .create_issue(CreateIssueInput {
            title: "Parent epic-like root".to_string(),
            description_md: String::new(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![],
            labels: vec![],
            parent_key: None,
            assignee: None,
            actor: human.clone(),
        })
        .await
        .expect("create root");

    // Agent CAN create depth-2 child under depth-1 root.
    let child_by_agent = tracker
        .create_issue(CreateIssueInput {
            title: "Agent child (depth 2)".to_string(),
            description_md: String::new(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![],
            labels: vec![],
            parent_key: Some(root.key.clone()),
            assignee: None,
            actor: agent.clone(),
        })
        .await
        .expect("agent creates depth-2 child");
    assert_eq!(child_by_agent.parent_key.as_ref(), Some(&root.key));

    // Agent MUST be rejected when trying to create depth-3 grandchild!
    let depth_err = tracker
        .create_issue(CreateIssueInput {
            title: "Agent grandchild (depth 3 - forbidden)".to_string(),
            description_md: String::new(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![],
            labels: vec![],
            parent_key: Some(child_by_agent.key.clone()),
            assignee: None,
            actor: agent.clone(),
        })
        .await
        .expect_err("agent depth-3 creation must be rejected");
    assert!(
        matches!(
            depth_err,
            TrackerError::HierarchyDepthExceeded {
                attempted_depth: 3,
                max_depth: MAX_AGENT_HIERARCHY_DEPTH
            }
        ),
        "expected HierarchyDepthExceeded(3, 2), got {depth_err:?}"
    );

    // Human Operators are uncapped and CAN create depth-3 grandchild.
    let grandchild_by_human = tracker
        .create_issue(CreateIssueInput {
            title: "Human grandchild (depth 3 - allowed)".to_string(),
            description_md: String::new(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![],
            labels: vec![],
            parent_key: Some(child_by_agent.key.clone()),
            assignee: None,
            actor: human.clone(),
        })
        .await
        .expect("human creates depth-3 grandchild");
    assert_eq!(
        grandchild_by_human.parent_key.as_ref(),
        Some(&child_by_agent.key)
    );

    // Agent reparenting an existing standalone issue under a depth-2 child is also rejected.
    let standalone = tracker
        .create_issue(CreateIssueInput {
            title: "Standalone".to_string(),
            description_md: String::new(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![],
            labels: vec![],
            parent_key: None,
            assignee: None,
            actor: agent.clone(),
        })
        .await
        .expect("create standalone");
    let reparent_err = tracker
        .update_issue(
            &standalone.key,
            UpdateIssueInput {
                parent_key: Some(Some(child_by_agent.key.clone())),
                actor: Some(agent.clone()),
                ..Default::default()
            },
        )
        .await
        .expect_err("agent reparenting to depth 3 must fail");
    assert!(matches!(
        reparent_err,
        TrackerError::HierarchyDepthExceeded { .. }
    ));

    let refreshed_root = tracker.get_issue(&root.key).await.expect("get root");
    assert_eq!(refreshed_root.sub_issue_count, 1);
}

pub async fn contract_blocks_dag_invariants<T: Tracker>(tracker: &T) {
    let human = ActorRef::human("alice");

    let mk = |title: &str, parent: Option<IssueRef>| CreateIssueInput {
        title: title.to_string(),
        description_md: String::new(),
        status_key: None,
        priority: IssuePriority::None,
        roles: vec![],
        labels: vec![],
        parent_key: parent,
        assignee: None,
        actor: human.clone(),
    };

    let a = tracker.create_issue(mk("DAG A", None)).await.unwrap();
    let b = tracker.create_issue(mk("DAG B", None)).await.unwrap();
    let c = tracker.create_issue(mk("DAG C", None)).await.unwrap();

    // 1. Self-edge rejected.
    let self_err = tracker
        .add_blocker(&a.key, &a.key, &human)
        .await
        .expect_err("self-block must fail");
    assert!(matches!(self_err, TrackerError::SelfBlock(_)));

    // 2. Valid chain: B blocked by A, C blocked by B.
    tracker
        .add_blocker(&b.key, &a.key, &human)
        .await
        .expect("B blocked by A");
    tracker
        .add_blocker(&c.key, &b.key, &human)
        .await
        .expect("C blocked by B");

    assert_eq!(tracker.count_open_blockers(&b.key).await.unwrap(), 1);
    assert_eq!(tracker.count_open_blockers(&c.key).await.unwrap(), 1);
    assert_eq!(tracker.count_open_blockers(&a.key).await.unwrap(), 0);

    // 3. Direct 2-cycle rejected (A blocked by B).
    let two_cycle = tracker
        .add_blocker(&a.key, &b.key, &human)
        .await
        .expect_err("2-cycle must fail");
    assert!(matches!(two_cycle, TrackerError::CycleDetected { .. }));

    // 4. Transitive 3-cycle rejected (A blocked by C).
    let three_cycle = tracker
        .add_blocker(&a.key, &c.key, &human)
        .await
        .expect_err("3-cycle must fail");
    assert!(matches!(three_cycle, TrackerError::CycleDetected { .. }));

    // 5. Ancestor/descendant edges rejected (both directions and grandparent/grandchild).
    let parent = tracker.create_issue(mk("DAG Parent", None)).await.unwrap();
    let child = tracker
        .create_issue(mk("DAG Child", Some(parent.key.clone())))
        .await
        .unwrap();
    let grandchild = tracker
        .create_issue(mk("DAG Grandchild", Some(child.key.clone())))
        .await
        .unwrap();

    for (issue, blocker) in [
        (&parent.key, &child.key),
        (&child.key, &parent.key),
        (&parent.key, &grandchild.key),
        (&grandchild.key, &parent.key),
    ] {
        let err = tracker
            .add_blocker(issue, blocker, &human)
            .await
            .expect_err("ancestor/descendant block must be rejected");
        assert!(
            matches!(err, TrackerError::AncestorDescendantBlock { .. }),
            "expected AncestorDescendantBlock for ({issue}, {blocker}), got {err:?}"
        );
    }

    // 6. Completing blocker A drops B's open blocker count to 0.
    tracker
        .transition_lifecycle(&a.key, LifecycleCategory::Done, &human)
        .await
        .expect("complete A");
    assert_eq!(tracker.count_open_blockers(&b.key).await.unwrap(), 0);

    // 7. Removing explicit blocker edge removes it from C.
    tracker
        .remove_blocker(&c.key, &b.key, &human)
        .await
        .expect("remove blocker");
    assert_eq!(tracker.count_open_blockers(&c.key).await.unwrap(), 0);
}

pub async fn contract_comments_and_edited_by_other_provenance<T: Tracker>(tracker: &T) {
    let alice = ActorRef::human("alice");
    let bob = ActorRef::human("bob");
    let trust = TrustPolicy::new(vec!["alice".to_string(), "bob".to_string()], vec![]);

    let issue = tracker
        .create_issue(CreateIssueInput {
            title: "Comment trust test".to_string(),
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
        .expect("create issue");

    let comment = tracker
        .post_comment(
            &issue.key,
            CreateCommentInput {
                body_md: "Initial operator approval".to_string(),
                parent_id: None,
                actor: alice.clone(),
            },
        )
        .await
        .expect("post comment");
    assert_eq!(comment.author_kind, ActorKind::Human);
    assert_eq!(comment.author_handle, "alice");
    assert!(!comment.edited_by_other);
    assert!(trust.is_verified_operator_comment(&comment));

    // Same author edits own comment -> edited_by_other remains false.
    let self_edited = tracker
        .edit_comment(
            &comment.id,
            EditCommentInput {
                body_md: "Initial operator approval (typo fixed)".to_string(),
                editor: alice.clone(),
            },
        )
        .await
        .expect("self edit comment");
    assert!(!self_edited.edited_by_other);
    assert!(trust.is_verified_operator_comment(&self_edited));

    // Different actor edits comment -> edited_by_other flips to true!
    let other_edited = tracker
        .edit_comment(
            &comment.id,
            EditCommentInput {
                body_md: "Tampered body".to_string(),
                editor: bob.clone(),
            },
        )
        .await
        .expect("other edit comment");
    assert!(other_edited.edited_by_other);
    assert_eq!(other_edited.edited_by_handle.as_deref(), Some("bob"));
    assert!(!trust.is_verified_operator_comment(&other_edited));

    if tracker.capabilities().threaded_comments {
        let reply = tracker
            .post_comment(
                &issue.key,
                CreateCommentInput {
                    body_md: "Threaded reply".to_string(),
                    parent_id: Some(comment.id.clone()),
                    actor: bob.clone(),
                },
            )
            .await
            .expect("post threaded reply");
        assert_eq!(reply.parent_id, Some(comment.id.clone()));
    }

    let comments = tracker.list_comments(&issue.key).await.expect("list comments");
    assert!(!comments.is_empty());
}

pub async fn contract_fence_aware_spec_detection_and_spec_tag<T: Tracker>(tracker: &T) {
    let human = ActorRef::human("alice");

    let fenced_ticket = tracker
        .create_issue(CreateIssueInput {
            title: "Not a spec".to_string(),
            description_md: "Example:\n```md\n## Out of Scope\nInside fence\n```\n".to_string(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![],
            labels: vec![],
            parent_key: None,
            assignee: None,
            actor: human.clone(),
        })
        .await
        .unwrap();
    assert!(!fenced_ticket.is_spec());

    let tagged_spec = tracker
        .create_issue(CreateIssueInput {
            title: "Tagged spec".to_string(),
            description_md: "Short prose description".to_string(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![],
            labels: vec!["spec".to_string()],
            parent_key: None,
            assignee: None,
            actor: human.clone(),
        })
        .await
        .unwrap();
    assert!(tagged_spec.is_spec());

    let heading_spec = tracker
        .create_issue(CreateIssueInput {
            title: "Heading spec".to_string(),
            description_md: "## Problem Statement\nP\n\n## User Stories\n- U\n".to_string(),
            status_key: None,
            priority: IssuePriority::None,
            roles: vec![],
            labels: vec![],
            parent_key: None,
            assignee: None,
            actor: human,
        })
        .await
        .unwrap();
    assert!(heading_spec.is_spec());
}

pub async fn contract_filtering_search_and_events<T: Tracker>(tracker: &T) {
    let human = ActorRef::human("alice");

    let (_initial_events, cursor1) = tracker.poll_events(None).await.expect("poll_events initial");
    let (empty_events, cursor2) = tracker
        .poll_events(Some(&cursor1))
        .await
        .expect("poll_events at latest cursor");
    assert!(empty_events.is_empty());
    assert_eq!(cursor1, cursor2);

    let needle_issue = tracker
        .create_issue(CreateIssueInput {
            title: "Xylophone indexing widget".to_string(),
            description_md: "Unique quartz telemetry pipeline".to_string(),
            status_key: None,
            priority: IssuePriority::High,
            roles: vec![WorkflowRole::ReadyForHuman],
            labels: vec!["search-tag".to_string()],
            parent_key: None,
            assignee: None,
            actor: human.clone(),
        })
        .await
        .expect("create searchable issue");

    let filtered = tracker
        .list_issues(IssueFilter {
            role: Some(WorkflowRole::ReadyForHuman),
            label: Some("search-tag".to_string()),
            ..Default::default()
        })
        .await
        .expect("list_issues filtered");
    assert!(filtered.iter().any(|i| i.key == needle_issue.key));

    if tracker.capabilities().full_text_search {
        let by_body = tracker
            .search_issues("quartz", Some(10))
            .await
            .expect("search_issues by body");
        assert!(by_body.iter().any(|i| i.key == needle_issue.key));

        let by_key = tracker
            .search_issues(needle_issue.key.as_str(), Some(10))
            .await
            .expect("search_issues by key");
        assert!(by_key.iter().any(|i| i.key == needle_issue.key));

        // Editing title updates the FTS index immediately.
        tracker
            .update_issue(
                &needle_issue.key,
                UpdateIssueInput {
                    title: Some("Zirconium indexing widget".to_string()),
                    actor: Some(human),
                    ..Default::default()
                },
            )
            .await
            .expect("update searchable issue");

        let by_new_title = tracker
            .search_issues("Zirconium", Some(10))
            .await
            .expect("search updated title");
        assert!(by_new_title.iter().any(|i| i.key == needle_issue.key));

        let by_old_title = tracker
            .search_issues("Xylophone", Some(10))
            .await
            .expect("search stale title");
        assert!(!by_old_title.iter().any(|i| i.key == needle_issue.key));
    }

    let (new_events, cursor3) = tracker
        .poll_events(Some(&cursor2))
        .await
        .expect("poll_events after create+update");
    assert!(!new_events.is_empty());
    assert_ne!(cursor2, cursor3);
    assert!(new_events.iter().any(|e| e.issue_key == needle_issue.key));
}
