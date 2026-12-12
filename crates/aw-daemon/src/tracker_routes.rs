use std::sync::Arc;

use aw_core::tracker::{
    ActorRef, CommentId, CreateCommentInput, CreateIssueInput, EditCommentInput, IssueFilter,
    IssueRef, LifecycleCategory, Tracker, TrackerError, UpdateIssueInput, WorkflowRole,
};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;

use crate::api::{
    AddBlockerRequest, ApiErrorBody, CommentListResponse, CommentResponse, CreateCommentRequest,
    CreateIssueRequest, EditCommentRequest, IssueDetailResponse, IssueListResponse,
    StatusListResponse, TrackerExportResponse, TrackerImportRequest, TrackerImportResponse,
    TriageIssueRequest, UpdateIssueRequest,
};
use crate::auth::{OperatorPrincipal, RequestOrigin};
use crate::state::{DaemonApiError, DaemonState};

pub fn tracker_routes() -> Router<Arc<DaemonState>> {
    Router::new()
        .route("/api/v1/projects/{id}/statuses", get(handle_list_statuses))
        .route(
            "/api/v1/projects/{id}/issues",
            get(handle_list_issues).post(handle_create_issue),
        )
        .route(
            "/api/v1/projects/{id}/issues/search",
            get(handle_search_issues),
        )
        .route(
            "/api/v1/projects/{id}/issues/{key}",
            get(handle_get_issue).patch(handle_update_issue),
        )
        .route(
            "/api/v1/projects/{id}/issues/{key}/triage",
            post(handle_triage_issue),
        )
        .route(
            "/api/v1/projects/{id}/issues/{key}/comments",
            get(handle_list_comments).post(handle_post_comment),
        )
        .route(
            "/api/v1/projects/{id}/issues/{key}/comments/{comment_id}",
            patch(handle_edit_comment),
        )
        .route(
            "/api/v1/projects/{id}/issues/{key}/blockers",
            post(handle_add_blocker),
        )
        .route(
            "/api/v1/projects/{id}/issues/{key}/blockers/{blocker_key}",
            delete(handle_remove_blocker),
        )
        .route(
            "/api/v1/projects/{id}/tracker/export",
            get(handle_tracker_export),
        )
        .route(
            "/api/v1/projects/{id}/tracker/import",
            post(handle_tracker_import),
        )
}

#[derive(Debug, Default, Deserialize)]
struct ListIssuesQuery {
    lifecycle: Option<String>,
    status: Option<String>,
    role: Option<String>,
    label: Option<String>,
    parent: Option<String>,
    unblocked: Option<bool>,
    q: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct SearchIssuesQuery {
    q: String,
    limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct ExportQuery {
    format: Option<String>,
}

fn resolve_actor(
    principal: &OperatorPrincipal,
    origin: RequestOrigin,
    headers: &HeaderMap,
) -> ActorRef {
    match principal {
        OperatorPrincipal::Authenticated(name) => ActorRef::human(name.clone()),
        OperatorPrincipal::LocalHost => {
            if origin == RequestOrigin::LocalUds
                && let Some(raw) = headers
                    .get("x-aw-operator")
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                && !raw.is_empty()
            {
                return ActorRef::human(raw.to_string());
            }
            let fallback = std::env::var("USER")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "local-operator".to_string());
            ActorRef::human(fallback)
        }
        OperatorPrincipal::RemoteAnonymousLoopback => ActorRef::human("local-operator"),
    }
}

async fn handle_list_statuses(
    State(state): State<Arc<DaemonState>>,
    AxumPath(project_id): AxumPath<String>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    match tracker.list_statuses().await {
        Ok(statuses) => (StatusCode::OK, Json(StatusListResponse { statuses })).into_response(),
        Err(err) => tracker_error_response(err),
    }
}

async fn handle_list_issues(
    State(state): State<Arc<DaemonState>>,
    AxumPath(project_id): AxumPath<String>,
    Query(query): Query<ListIssuesQuery>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };

    let lifecycle = match query.lifecycle {
        Some(raw) => match raw.parse::<LifecycleCategory>() {
            Ok(cat) => Some(cat),
            Err(msg) => return tracker_error_response(TrackerError::Validation(msg)),
        },
        None => None,
    };
    let role = match query.role {
        Some(raw) => match raw.parse::<WorkflowRole>() {
            Ok(r) => Some(r),
            Err(msg) => return tracker_error_response(TrackerError::Validation(msg)),
        },
        None => None,
    };

    let filter = IssueFilter {
        lifecycle,
        status_key: query.status,
        role,
        label: query.label,
        parent_key: query.parent.map(IssueRef::new),
        only_unblocked: query.unblocked.unwrap_or(false),
        search_query: query.q,
        limit: query.limit,
    };

    match tracker.list_issues(filter).await {
        Ok(issues) => (StatusCode::OK, Json(IssueListResponse { issues })).into_response(),
        Err(err) => tracker_error_response(err),
    }
}

async fn handle_search_issues(
    State(state): State<Arc<DaemonState>>,
    AxumPath(project_id): AxumPath<String>,
    Query(query): Query<SearchIssuesQuery>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    match tracker.search_issues(&query.q, query.limit).await {
        Ok(issues) => (StatusCode::OK, Json(IssueListResponse { issues })).into_response(),
        Err(err) => tracker_error_response(err),
    }
}

async fn handle_create_issue(
    State(state): State<Arc<DaemonState>>,
    Extension(origin): Extension<RequestOrigin>,
    Extension(principal): Extension<OperatorPrincipal>,
    AxumPath(project_id): AxumPath<String>,
    headers: HeaderMap,
    Json(req): Json<CreateIssueRequest>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    let actor = resolve_actor(&principal, origin, &headers);
    let input = CreateIssueInput {
        title: req.title,
        description_md: req.description_md,
        status_key: req.status_key,
        priority: req.priority,
        roles: req.roles,
        labels: req.labels,
        parent_key: req.parent_key,
        assignee: req.assignee_handle.map(ActorRef::human),
        actor,
    };

    match tracker.create_issue(input).await {
        Ok(issue) => {
            let is_spec = issue.is_spec();
            (
                StatusCode::CREATED,
                Json(IssueDetailResponse {
                    issue,
                    comments: vec![],
                    is_spec,
                }),
            )
                .into_response()
        }
        Err(err) => tracker_error_response(err),
    }
}

async fn handle_get_issue(
    State(state): State<Arc<DaemonState>>,
    AxumPath((project_id, key)): AxumPath<(String, String)>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    let issue_ref = IssueRef::new(key);
    let issue = match tracker.get_issue(&issue_ref).await {
        Ok(i) => i,
        Err(err) => return tracker_error_response(err),
    };
    let comments = match tracker.list_comments(&issue_ref).await {
        Ok(c) => c,
        Err(err) => return tracker_error_response(err),
    };
    let is_spec = issue.is_spec();
    (
        StatusCode::OK,
        Json(IssueDetailResponse {
            issue,
            comments,
            is_spec,
        }),
    )
        .into_response()
}

async fn handle_update_issue(
    State(state): State<Arc<DaemonState>>,
    Extension(origin): Extension<RequestOrigin>,
    Extension(principal): Extension<OperatorPrincipal>,
    AxumPath((project_id, key)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<UpdateIssueRequest>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    let actor = resolve_actor(&principal, origin, &headers);
    let issue_ref = IssueRef::new(key);
    let patch = UpdateIssueInput {
        title: req.title,
        description_md: req.description_md,
        status_key: req.status_key,
        lifecycle: req.lifecycle,
        priority: req.priority,
        add_labels: req.add_labels,
        remove_labels: req.remove_labels,
        parent_key: req.parent_key,
        assignee: req
            .assignee_handle
            .map(|opt| opt.map(ActorRef::human)),
        expected_revision: req.expected_revision,
        actor: Some(actor),
    };

    let issue = match tracker.update_issue(&issue_ref, patch).await {
        Ok(i) => i,
        Err(err) => return tracker_error_response(err),
    };
    let comments = match tracker.list_comments(&issue_ref).await {
        Ok(c) => c,
        Err(err) => return tracker_error_response(err),
    };
    let is_spec = issue.is_spec();
    (
        StatusCode::OK,
        Json(IssueDetailResponse {
            issue,
            comments,
            is_spec,
        }),
    )
        .into_response()
}

async fn handle_triage_issue(
    State(state): State<Arc<DaemonState>>,
    Extension(origin): Extension<RequestOrigin>,
    Extension(principal): Extension<OperatorPrincipal>,
    AxumPath((project_id, key)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<TriageIssueRequest>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    let actor = resolve_actor(&principal, origin, &headers);
    let issue_ref = IssueRef::new(key);

    if (!req.add_roles.is_empty() || !req.remove_roles.is_empty())
        && let Err(err) = tracker
            .set_workflow_roles(&issue_ref, &req.add_roles, &req.remove_roles, &actor)
            .await
    {
        return tracker_error_response(err);
    }

    if req.status_key.is_some() || req.lifecycle.is_some() {
        let patch = UpdateIssueInput {
            status_key: req.status_key,
            lifecycle: req.lifecycle,
            actor: Some(actor),
            ..Default::default()
        };
        if let Err(err) = tracker.update_issue(&issue_ref, patch).await {
            return tracker_error_response(err);
        }
    }

    let issue = match tracker.get_issue(&issue_ref).await {
        Ok(i) => i,
        Err(err) => return tracker_error_response(err),
    };
    let comments = match tracker.list_comments(&issue_ref).await {
        Ok(c) => c,
        Err(err) => return tracker_error_response(err),
    };
    let is_spec = issue.is_spec();
    (
        StatusCode::OK,
        Json(IssueDetailResponse {
            issue,
            comments,
            is_spec,
        }),
    )
        .into_response()
}

async fn handle_list_comments(
    State(state): State<Arc<DaemonState>>,
    AxumPath((project_id, key)): AxumPath<(String, String)>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    match tracker.list_comments(&IssueRef::new(key)).await {
        Ok(comments) => (StatusCode::OK, Json(CommentListResponse { comments })).into_response(),
        Err(err) => tracker_error_response(err),
    }
}

async fn handle_post_comment(
    State(state): State<Arc<DaemonState>>,
    Extension(origin): Extension<RequestOrigin>,
    Extension(principal): Extension<OperatorPrincipal>,
    AxumPath((project_id, key)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<CreateCommentRequest>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    let actor = resolve_actor(&principal, origin, &headers);
    let input = CreateCommentInput {
        body_md: req.body_md,
        parent_id: req.parent_id,
        actor,
    };
    match tracker.post_comment(&IssueRef::new(key), input).await {
        Ok(comment) => (StatusCode::CREATED, Json(CommentResponse { comment })).into_response(),
        Err(err) => tracker_error_response(err),
    }
}

async fn handle_edit_comment(
    State(state): State<Arc<DaemonState>>,
    Extension(origin): Extension<RequestOrigin>,
    Extension(principal): Extension<OperatorPrincipal>,
    AxumPath((project_id, _key, comment_id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
    Json(req): Json<EditCommentRequest>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    let editor = resolve_actor(&principal, origin, &headers);
    let input = EditCommentInput {
        body_md: req.body_md,
        editor,
    };
    match tracker.edit_comment(&CommentId::new(comment_id), input).await {
        Ok(comment) => (StatusCode::OK, Json(CommentResponse { comment })).into_response(),
        Err(err) => tracker_error_response(err),
    }
}

async fn handle_add_blocker(
    State(state): State<Arc<DaemonState>>,
    Extension(origin): Extension<RequestOrigin>,
    Extension(principal): Extension<OperatorPrincipal>,
    AxumPath((project_id, key)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(req): Json<AddBlockerRequest>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    let actor = resolve_actor(&principal, origin, &headers);
    let issue_ref = IssueRef::new(key);
    if let Err(err) = tracker.add_blocker(&issue_ref, &req.blocked_by, &actor).await {
        return tracker_error_response(err);
    }
    let issue = match tracker.get_issue(&issue_ref).await {
        Ok(i) => i,
        Err(err) => return tracker_error_response(err),
    };
    let comments = match tracker.list_comments(&issue_ref).await {
        Ok(c) => c,
        Err(err) => return tracker_error_response(err),
    };
    let is_spec = issue.is_spec();
    (
        StatusCode::OK,
        Json(IssueDetailResponse {
            issue,
            comments,
            is_spec,
        }),
    )
        .into_response()
}

async fn handle_remove_blocker(
    State(state): State<Arc<DaemonState>>,
    Extension(origin): Extension<RequestOrigin>,
    Extension(principal): Extension<OperatorPrincipal>,
    AxumPath((project_id, key, blocker_key)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    let actor = resolve_actor(&principal, origin, &headers);
    let issue_ref = IssueRef::new(key);
    if let Err(err) = tracker
        .remove_blocker(&issue_ref, &IssueRef::new(blocker_key), &actor)
        .await
    {
        return tracker_error_response(err);
    }
    let issue = match tracker.get_issue(&issue_ref).await {
        Ok(i) => i,
        Err(err) => return tracker_error_response(err),
    };
    let comments = match tracker.list_comments(&issue_ref).await {
        Ok(c) => c,
        Err(err) => return tracker_error_response(err),
    };
    let is_spec = issue.is_spec();
    (
        StatusCode::OK,
        Json(IssueDetailResponse {
            issue,
            comments,
            is_spec,
        }),
    )
        .into_response()
}

async fn handle_tracker_export(
    State(state): State<Arc<DaemonState>>,
    AxumPath(project_id): AxumPath<String>,
    Query(query): Query<ExportQuery>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    let fmt = query
        .format
        .unwrap_or_else(|| "json".to_string())
        .to_ascii_lowercase();
    match fmt.as_str() {
        "json" => match tracker.export_json() {
            Ok(bundle) => (
                StatusCode::OK,
                Json(TrackerExportResponse {
                    format: "json".to_string(),
                    json: Some(bundle),
                    markdown: None,
                }),
            )
                .into_response(),
            Err(err) => tracker_error_response(err),
        },
        "markdown" | "md" => match tracker.export_markdown() {
            Ok(md) => (
                StatusCode::OK,
                Json(TrackerExportResponse {
                    format: "markdown".to_string(),
                    json: None,
                    markdown: Some(md),
                }),
            )
                .into_response(),
            Err(err) => tracker_error_response(err),
        },
        other => tracker_error_response(TrackerError::Validation(format!(
            "unsupported export format '{other}'; expected 'json' or 'markdown'"
        ))),
    }
}

async fn handle_tracker_import(
    State(state): State<Arc<DaemonState>>,
    AxumPath(project_id): AxumPath<String>,
    Json(req): Json<TrackerImportRequest>,
) -> Response {
    let tracker = match state.local_tracker_for_project(&project_id) {
        Ok(t) => t,
        Err(err) => return daemon_api_error_response(err),
    };
    let fmt = req.format.to_ascii_lowercase();
    let res = match fmt.as_str() {
        "json" => match req.json {
            Some(bundle) => tracker.import_json(&bundle),
            None => Err(TrackerError::Validation(
                "missing 'json' bundle payload for format='json'".to_string(),
            )),
        },
        "markdown" | "md" => match req.markdown {
            Some(md) => tracker.import_markdown(&md),
            None => Err(TrackerError::Validation(
                "missing 'markdown' payload for format='markdown'".to_string(),
            )),
        },
        other => Err(TrackerError::Validation(format!(
            "unsupported import format '{other}'; expected 'json' or 'markdown'"
        ))),
    };

    match res {
        Ok(imported_count) => (
            StatusCode::OK,
            Json(TrackerImportResponse { imported_count }),
        )
            .into_response(),
        Err(err) => tracker_error_response(err),
    }
}

fn tracker_error_response(err: TrackerError) -> Response {
    let (status, code) = match &err {
        TrackerError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
        TrackerError::Validation(_) => (StatusCode::UNPROCESSABLE_ENTITY, "validation_error"),
        TrackerError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
        TrackerError::SelfBlock(_) => (StatusCode::UNPROCESSABLE_ENTITY, "self_block"),
        TrackerError::CycleDetected { .. } => (StatusCode::UNPROCESSABLE_ENTITY, "cycle_detected"),
        TrackerError::AncestorDescendantBlock { .. } => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "ancestor_descendant_block",
        ),
        TrackerError::HierarchyDepthExceeded { .. } => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "hierarchy_depth_exceeded",
        ),
        TrackerError::UnsupportedCapability(_) => {
            (StatusCode::NOT_IMPLEMENTED, "unsupported_capability")
        }
        TrackerError::Storage(_) | TrackerError::External(_) => {
            (StatusCode::INTERNAL_SERVER_ERROR, "tracker_error")
        }
    };
    (
        status,
        Json(ApiErrorBody {
            code: code.to_string(),
            error: err.to_string(),
        }),
    )
        .into_response()
}

fn daemon_api_error_response(err: DaemonApiError) -> Response {
    let (status, code) = match &err {
        DaemonApiError::MissingIfMatch => (StatusCode::PRECONDITION_REQUIRED, "missing_if_match"),
        DaemonApiError::PreconditionFailed { .. } => {
            (StatusCode::PRECONDITION_FAILED, "etag_mismatch")
        }
        DaemonApiError::Forbidden(_) => (StatusCode::FORBIDDEN, "remote_mutation_forbidden"),
        DaemonApiError::Validation(_) => (StatusCode::UNPROCESSABLE_ENTITY, "validation_error"),
        DaemonApiError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
        DaemonApiError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
    };
    (
        status,
        Json(ApiErrorBody {
            code: code.to_string(),
            error: err.to_string(),
        }),
    )
        .into_response()
}
