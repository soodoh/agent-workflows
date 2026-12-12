use std::future::Future;
use std::pin::Pin;

use crate::config::TrackerKind;
use crate::tracker::{
    ActorRef, Comment, CommentId, CreateCommentInput, CreateIssueInput, EditCommentInput, Issue,
    IssueFilter, IssueRef, IssueStatus, LifecycleCategory, SyncCursor, TrackerCapabilities,
    TrackerError, TrackerEvent, UpdateIssueInput, WorkflowRole,
};

pub type TrackerFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, TrackerError>> + Send + 'a>>;

/// Thin, capability-gated, object-safe two-axis issue Tracker interface (ADR-0010).
///
/// Implemented uniformly by the built-in Local SQLite Tracker, GitHub Issues (#300),
/// Linear (#302), and validated against Jira Cloud v3.
pub trait Tracker: Send + Sync {
    fn kind(&self) -> TrackerKind;
    fn project_id(&self) -> &str;
    fn capabilities(&self) -> TrackerCapabilities;

    fn list_statuses(&self) -> TrackerFuture<'_, Vec<IssueStatus>>;

    fn create_issue(&self, input: CreateIssueInput) -> TrackerFuture<'_, Issue>;
    fn get_issue(&self, key: &IssueRef) -> TrackerFuture<'_, Issue>;
    fn list_issues(&self, filter: IssueFilter) -> TrackerFuture<'_, Vec<Issue>>;
    fn update_issue(&self, key: &IssueRef, patch: UpdateIssueInput) -> TrackerFuture<'_, Issue>;

    fn set_workflow_roles(
        &self,
        key: &IssueRef,
        add: &[WorkflowRole],
        remove: &[WorkflowRole],
        actor: &ActorRef,
    ) -> TrackerFuture<'_, Issue>;

    fn transition_lifecycle(
        &self,
        key: &IssueRef,
        target: LifecycleCategory,
        actor: &ActorRef,
    ) -> TrackerFuture<'_, Issue>;

    fn list_comments(&self, key: &IssueRef) -> TrackerFuture<'_, Vec<Comment>>;
    fn post_comment(
        &self,
        key: &IssueRef,
        input: CreateCommentInput,
    ) -> TrackerFuture<'_, Comment>;
    fn edit_comment(
        &self,
        comment_id: &CommentId,
        input: EditCommentInput,
    ) -> TrackerFuture<'_, Comment>;

    fn add_blocker(
        &self,
        issue: &IssueRef,
        blocked_by: &IssueRef,
        actor: &ActorRef,
    ) -> TrackerFuture<'_, ()>;
    fn remove_blocker(
        &self,
        issue: &IssueRef,
        blocked_by: &IssueRef,
        actor: &ActorRef,
    ) -> TrackerFuture<'_, ()>;
    fn count_open_blockers(&self, issue: &IssueRef) -> TrackerFuture<'_, usize>;

    fn search_issues(&self, query: &str, limit: Option<usize>) -> TrackerFuture<'_, Vec<Issue>>;

    fn poll_events(
        &self,
        cursor: Option<&SyncCursor>,
    ) -> TrackerFuture<'_, (Vec<TrackerEvent>, SyncCursor)>;
}
