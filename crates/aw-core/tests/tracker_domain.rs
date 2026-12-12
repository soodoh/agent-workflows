use std::collections::BTreeMap;

use aw_core::tracker::{
    ActorKind, Comment, CommentId, Issue, IssuePriority, IssueRef, LifecycleCategory,
    RoleProvenance, TrustPolicy, TrustViolation, WorkflowRole, is_spec_body, is_spec_issue,
};
use chrono::Utc;

#[test]
fn lifecycle_categories_and_workflow_roles_cover_canonical_two_axis_vocabulary() {
    let categories = [
        (LifecycleCategory::Unstarted, "unstarted"),
        (LifecycleCategory::Started, "started"),
        (LifecycleCategory::Done, "done"),
        (LifecycleCategory::Canceled, "canceled"),
    ];
    assert_eq!(LifecycleCategory::ALL.len(), 4);
    for (cat, expected) in categories {
        assert_eq!(cat.as_str(), expected);
        assert_eq!(expected.parse::<LifecycleCategory>().unwrap(), cat);
        let json = serde_json::to_string(&cat).unwrap();
        assert_eq!(json, format!("\"{expected}\""));
        assert_eq!(
            serde_json::from_str::<LifecycleCategory>(&json).unwrap(),
            cat
        );
    }

    let roles = [
        (WorkflowRole::NeedsTriage, "needs-triage"),
        (WorkflowRole::NeedsInfo, "needs-info"),
        (WorkflowRole::ReadyForAgent, "ready-for-agent"),
        (WorkflowRole::ReadyForHuman, "ready-for-human"),
        (WorkflowRole::AgentWorking, "agent-working"),
        (WorkflowRole::AgentWaiting, "agent-waiting"),
        (WorkflowRole::Wontfix, "wontfix"),
    ];
    assert_eq!(WorkflowRole::ALL.len(), 7);
    for (role, expected) in roles {
        assert_eq!(role.as_str(), expected);
        assert_eq!(expected.parse::<WorkflowRole>().unwrap(), role);
        let json = serde_json::to_string(&role).unwrap();
        assert_eq!(json, format!("\"{expected}\""));
        assert_eq!(serde_json::from_str::<WorkflowRole>(&json).unwrap(), role);
    }
}

#[test]
fn fence_aware_spec_detection_ignores_code_blocks_and_honors_spec_tag() {
    // Both Problem Statement + User Stories -> spec
    let full_spec = "# Feature\n\n## Problem Statement\nPain.\n\n## User Stories\n1. Do X.\n";
    assert!(is_spec_body(full_spec));
    assert!(is_spec_issue(full_spec, &[]));

    // Only one of the pair -> not a spec
    assert!(!is_spec_body("## Problem Statement\nOnly half.\n"));
    assert!(!is_spec_body("## User Stories\nOnly other half.\n"));

    // Out of Scope / Non-Goals (case-insensitive, with suffix) -> spec
    assert!(is_spec_body("## Out of Scope\n- Foo\n"));
    assert!(is_spec_body("## non-goals for v1\n- Bar\n"));

    // Headings inside backtick code fences MUST NOT trigger spec detection!
    let backtick_fenced = r#"Regular ticket describing a parser bug:

```markdown
## Problem Statement
Fake spec inside example block.

## User Stories
- Fake story

## Out of Scope
- Fake out of scope
```

Done!
"#;
    assert!(!is_spec_body(backtick_fenced));
    assert!(!is_spec_issue(backtick_fenced, &[]));

    // Headings inside tilde code fences MUST NOT trigger spec detection!
    let tilde_fenced = "Example:\n\n~~~md\n## Non-Goals\nInside tilde fence\n~~~\n";
    assert!(!is_spec_body(tilde_fenced));

    // Quadruple backtick fence containing triple backticks stays fenced until 4+ backticks!
    let nested_fence = "````md\n```\n## Out of Scope\nStill fenced!\n````\n";
    assert!(!is_spec_body(nested_fence));

    // Heading AFTER a properly closed fence DOES trigger spec detection!
    let after_fence = "```\nnot a heading\n```\n\n## Out of Scope\nReal heading.\n";
    assert!(is_spec_body(after_fence));

    // Explicit `spec` tag/label opts in regardless of body headings!
    assert!(is_spec_issue("Short prose spec without headings.", &["spec".to_string()]));
    assert!(is_spec_issue("Short prose spec.", &["SPEC".to_string()]));
    assert!(!is_spec_issue("Short ticket.", &["bug".to_string()]));
}

fn sample_issue(
    author_kind: ActorKind,
    author_handle: &str,
    ready_by: Option<(ActorKind, &str)>,
) -> Issue {
    let now = Utc::now();
    let mut roles = Vec::new();
    let mut role_provenance = BTreeMap::new();
    if let Some((kind, handle)) = ready_by {
        roles.push(WorkflowRole::ReadyForAgent);
        role_provenance.insert(
            WorkflowRole::ReadyForAgent,
            RoleProvenance {
                role: WorkflowRole::ReadyForAgent,
                set_by_kind: kind,
                set_by_handle: handle.to_string(),
                set_at: now,
            },
        );
    }
    Issue {
        id: "01900000-0000-7000-8000-000000000001".to_string(),
        project_id: "demo".to_string(),
        key: IssueRef::new("DEMO-1"),
        number: 1,
        title: "Test".to_string(),
        description_md: String::new(),
        status_key: "todo".to_string(),
        lifecycle: LifecycleCategory::Unstarted,
        roles,
        role_provenance,
        labels: vec![],
        priority: IssuePriority::None,
        author_kind,
        author_handle: author_handle.to_string(),
        assignee_kind: None,
        assignee_handle: None,
        parent_key: None,
        blocked_by: vec![],
        blocks: vec![],
        sub_issue_count: 0,
        revision: 1,
        started_at: None,
        completed_at: None,
        canceled_at: None,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn trust_policy_enforces_multi_operator_comment_and_ready_for_agent_provenance() {
    let policy = TrustPolicy::new(
        vec!["Alice".to_string(), "bob".to_string()],
        vec!["soodoh-agent[bot]".to_string()],
    );

    assert!(policy.is_trusted_operator("alice"));
    assert!(policy.is_trusted_operator("BOB"));
    assert!(!policy.is_trusted_operator("mallory"));
    assert!(policy.is_trusted_actor(ActorKind::Agent, "soodoh-agent[bot]"));

    let now = Utc::now();
    let verified_comment = Comment {
        id: CommentId::new("c1"),
        issue_key: IssueRef::new("DEMO-1"),
        parent_id: None,
        author_kind: ActorKind::Human,
        author_handle: "ALICE".to_string(),
        edited_by_handle: Some("alice".to_string()),
        edited_by_other: false,
        body_md: "Proceed".to_string(),
        created_at: now,
        updated_at: now,
    };
    assert!(policy.is_verified_operator_comment(&verified_comment));

    // Comment edited by another actor fails trust verification even if originally by Alice!
    let tampered_comment = Comment {
        edited_by_handle: Some("bob".to_string()),
        edited_by_other: true,
        ..verified_comment.clone()
    };
    assert!(!policy.is_verified_operator_comment(&tampered_comment));

    // Agent comment is never a verified human operator comment.
    let agent_comment = Comment {
        author_kind: ActorKind::Agent,
        author_handle: "soodoh-agent[bot]".to_string(),
        ..verified_comment.clone()
    };
    assert!(!policy.is_verified_operator_comment(&agent_comment));

    // ReadyForAgent provenance rules:
    // 1. Missing ReadyForAgent role -> refused
    let no_role = sample_issue(ActorKind::Human, "alice", None);
    assert_eq!(
        policy.can_trigger_ready_for_agent(&no_role),
        Err(TrustViolation::NotReadyForAgent)
    );

    // 2. Untrusted issue author + agent applied ReadyForAgent -> refused!
    let external_by_agent = sample_issue(
        ActorKind::Human,
        "external-contrib",
        Some((ActorKind::Agent, "soodoh-agent[bot]")),
    );
    assert!(matches!(
        policy.can_trigger_ready_for_agent(&external_by_agent),
        Err(TrustViolation::UntrustedAuthorRequiresOperator { .. })
    ));

    // 3. Untrusted issue author + trusted human Operator applied ReadyForAgent -> ALLOWED!
    let external_by_operator = sample_issue(
        ActorKind::Human,
        "external-contrib",
        Some((ActorKind::Human, "bob")),
    );
    assert_eq!(policy.can_trigger_ready_for_agent(&external_by_operator), Ok(()));

    // 4. Trusted author + trusted agent applied ReadyForAgent -> ALLOWED!
    let trusted_by_agent = sample_issue(
        ActorKind::Human,
        "alice",
        Some((ActorKind::Agent, "soodoh-agent[bot]")),
    );
    assert_eq!(policy.can_trigger_ready_for_agent(&trusted_by_agent), Ok(()));

    // 5. Untrusted actor applied ReadyForAgent -> refused!
    let untrusted_labeler = sample_issue(
        ActorKind::Human,
        "alice",
        Some((ActorKind::Human, "mallory")),
    );
    assert!(matches!(
        policy.can_trigger_ready_for_agent(&untrusted_labeler),
        Err(TrustViolation::UntrustedRoleActor { .. })
    ));
}
