use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aw_core::config::{ConfigMutationScope, ConfigPatch, explain_config, resolve_project_policy};
use aw_core::secrets::{
    FileSecretStore, KeychainWithFallbackStore, SecretError, SecretStore, validate_secret_name,
};
use aw_core::{Clock, SystemClock};
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router, middleware};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::net::{TcpListener, UnixListener};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::trace::TraceLayer;

use crate::API_VERSION;
use crate::api::{
    ApiErrorBody, AttentionListResponse, ConfigGetResponse, ConfigReloadResponse, HealthResponse,
    ProjectConfigGetResponse, PutSecretRequest, ResolveRouteRequest, ResolveRouteResponse,
    RoutingStatusResponse, SecretDeleteResponse, SecretListEntry, SecretListResponse,
    SecretMetadataResponse, SmokeRequest, StatusResponse,
};
use crate::auth::{RequestOrigin, operator_auth_middleware};
use crate::forwarder::LoopbackGatewayForwarder;
use crate::state::{DaemonApiError, DaemonError, DaemonState};

pub struct DaemonLaunchOptions {
    pub config_path: PathBuf,
    pub socket_path: PathBuf,
    pub data_dir: PathBuf,
    pub listen_tcp: Option<SocketAddr>,
    pub clock: Arc<dyn Clock>,
    pub secret_store: Option<Arc<dyn SecretStore>>,
    pub headless_secrets_only: bool,
    pub enable_signals: bool,
    pub enable_file_watch: bool,
    pub watcher_debounce: Duration,
    pub enable_routing_poller: bool,
    pub routing_poll_interval: Option<Duration>,
}

impl DaemonLaunchOptions {
    pub fn new(config_path: PathBuf, socket_path: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            config_path,
            socket_path,
            data_dir,
            listen_tcp: None,
            clock: Arc::new(SystemClock),
            secret_store: None,
            headless_secrets_only: false,
            enable_signals: true,
            enable_file_watch: true,
            watcher_debounce: Duration::from_millis(200),
            enable_routing_poller: true,
            routing_poll_interval: None,
        }
    }
}

pub struct Daemon;

pub struct RunningDaemon {
    state: Arc<DaemonState>,
    socket_path: PathBuf,
    tcp_addr: Option<SocketAddr>,
    forwarder_addr: SocketAddr,
    shutdown: CancellationToken,
    tasks: Vec<JoinHandle<()>>,
    _watcher: Option<RecommendedWatcher>,
}

impl RunningDaemon {
    pub fn state(&self) -> &Arc<DaemonState> {
        &self.state
    }

    pub fn config_path(&self) -> &Path {
        self.state.config_path()
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn tcp_addr(&self) -> Option<SocketAddr> {
        self.tcp_addr
    }

    pub fn forwarder_addr(&self) -> SocketAddr {
        self.forwarder_addr
    }

    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    /// Waits until shutdown is signaled (via `SIGTERM`/`SIGINT` or `shutdown_token`),
    /// then drains tasks and removes the local UDS socket file.
    pub async fn wait_for_shutdown(self) {
        self.shutdown.cancelled().await;
        self.shutdown().await;
    }

    pub async fn shutdown(self) {
        self.shutdown.cancel();
        if let Some(forwarder) = self.state.forwarder() {
            forwarder.shutdown().await;
        }
        for task in self.tasks {
            let _ = task.await;
        }
        drop(self._watcher);
        if self.socket_path.exists() {
            let _ = fs::remove_file(&self.socket_path);
        }
    }
}

impl Daemon {
    /// Boots the headless Axum Daemon on a `0600` local UDS (and optional TCP listener),
    /// returning only once all sockets are bound and accepting connections.
    pub async fn start(options: DaemonLaunchOptions) -> Result<RunningDaemon, DaemonError> {
        aw_core::init_tls_provider();

        let secrets: Arc<dyn SecretStore> = if let Some(custom) = options.secret_store {
            custom
        } else {
            let fallback_path = options.data_dir.join("secrets.toml");
            let file_store = FileSecretStore::new(fallback_path);
            if options.headless_secrets_only {
                Arc::new(KeychainWithFallbackStore::headless_only(file_store))
            } else {
                Arc::new(KeychainWithFallbackStore::new(file_store))
            }
        };

        let state = Arc::new(DaemonState::initialize(
            options.config_path.clone(),
            options.socket_path.clone(),
            options.data_dir.clone(),
            options.clock.clone(),
            secrets,
        )?);

        // Prepare UDS parent directory & remove stale socket
        if let Some(parent) = options.socket_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| DaemonError::Permissions {
                path: parent.display().to_string(),
                source,
            })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        if options.socket_path.exists() {
            let _ = fs::remove_file(&options.socket_path);
        }

        let uds_listener =
            UnixListener::bind(&options.socket_path).map_err(|source| DaemonError::Bind {
                addr: options.socket_path.display().to_string(),
                source,
            })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&options.socket_path, fs::Permissions::from_mode(0o600)).map_err(
                |source| DaemonError::Permissions {
                    path: options.socket_path.display().to_string(),
                    source,
                },
            )?;
        }

        let shutdown = CancellationToken::new();
        let mut tasks = Vec::new();

        // Start Daemon-local loopback Gateway forwarder on 127.0.0.1:0 (ADR-0007)
        let forwarder = Arc::new(
            LoopbackGatewayForwarder::start(options.clock.clone(), shutdown.clone()).await?,
        );
        let forwarder_addr = forwarder.addr();
        state.set_forwarder(forwarder);

        // Optional background routing poller keeping ai-usage & /models warm (ADR-0008)
        if options.enable_routing_poller {
            let state_for_poll = state.clone();
            let handle = state.route_resolver().spawn_poller(
                move || state_for_poll.snapshot().config,
                options.routing_poll_interval,
                shutdown.clone(),
            );
            tasks.push(handle);
        }

        // Spawn UDS Axum server (LocalUds origin)
        let uds_router = build_router(state.clone(), RequestOrigin::LocalUds);
        let uds_cancel = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let server = axum::serve(uds_listener, uds_router)
                .with_graceful_shutdown(async move { uds_cancel.cancelled().await });
            if let Err(err) = server.await {
                tracing::error!(error = %err, "UDS HTTP server exited with error");
            }
        }));

        // Optional TCP Axum server (RemoteHttp origin)
        let tcp_addr = if let Some(addr) = options.listen_tcp {
            let tcp_listener =
                TcpListener::bind(addr)
                    .await
                    .map_err(|source| DaemonError::Bind {
                        addr: addr.to_string(),
                        source,
                    })?;
            let bound = tcp_listener
                .local_addr()
                .map_err(|source| DaemonError::Bind {
                    addr: addr.to_string(),
                    source,
                })?;
            let tcp_router = build_router(state.clone(), RequestOrigin::RemoteHttp);
            let tcp_cancel = shutdown.clone();
            tasks.push(tokio::spawn(async move {
                let server = axum::serve(tcp_listener, tcp_router)
                    .with_graceful_shutdown(async move { tcp_cancel.cancelled().await });
                if let Err(err) = server.await {
                    tracing::error!(error = %err, "TCP HTTP server exited with error");
                }
            }));
            Some(bound)
        } else {
            None
        };

        // Optional debounced file watcher for live config reload
        let watcher = if options.enable_file_watch {
            spawn_config_watcher(
                state.clone(),
                options.watcher_debounce,
                shutdown.clone(),
                &mut tasks,
            )
        } else {
            None
        };

        // Optional Unix signal handlers (SIGHUP reload + SIGTERM/SIGINT graceful shutdown)
        if options.enable_signals {
            spawn_signal_handlers(state.clone(), shutdown.clone(), &mut tasks);
        }

        Ok(RunningDaemon {
            state,
            socket_path: options.socket_path,
            tcp_addr,
            forwarder_addr,
            shutdown,
            tasks,
            _watcher: watcher,
        })
    }
}

fn spawn_config_watcher(
    state: Arc<DaemonState>,
    debounce: Duration,
    shutdown: CancellationToken,
    tasks: &mut Vec<JoinHandle<()>>,
) -> Option<RecommendedWatcher> {
    let config_path = state.config_path().to_path_buf();
    let watch_dir = config_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let target_name = config_path.file_name().map(|n| n.to_os_string());

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();

    let mut watcher = match notify::recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(event) = res {
            let matches_target = event.paths.iter().any(|p| {
                p == &config_path
                    || (target_name.is_some() && p.file_name() == target_name.as_deref())
            });
            if matches_target {
                let _ = tx.send(());
            }
        }
    }) {
        Ok(w) => w,
        Err(err) => {
            tracing::warn!(error = %err, "failed to initialize config file watcher");
            return None;
        }
    };

    if let Err(err) = watcher.watch(&watch_dir, RecursiveMode::NonRecursive) {
        tracing::warn!(
            dir = %watch_dir.display(),
            error = %err,
            "failed watching config directory for live reload"
        );
        return None;
    }

    tasks.push(tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                maybe_evt = rx.recv() => {
                    if maybe_evt.is_none() {
                        break;
                    }
                    // Debounce bursts of editor save / atomic rename events
                    tokio::time::sleep(debounce).await;
                    while rx.try_recv().is_ok() {}
                    state.reload_from_disk();
                }
            }
        }
    }));

    Some(watcher)
}

#[cfg(unix)]
fn spawn_signal_handlers(
    state: Arc<DaemonState>,
    shutdown: CancellationToken,
    tasks: &mut Vec<JoinHandle<()>>,
) {
    use tokio::signal::unix::{SignalKind, signal};

    tasks.push(tokio::spawn(async move {
        let mut sighup = match signal(SignalKind::hangup()) {
            Ok(s) => Some(s),
            Err(err) => {
                tracing::warn!(error = %err, "failed to register SIGHUP handler");
                None
            }
        };
        let mut sigterm = signal(SignalKind::terminate()).ok();

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tokio::signal::ctrl_c() => {
                    tracing::info!("received SIGINT; initiating graceful shutdown");
                    shutdown.cancel();
                    break;
                }
                _ = async {
                    if let Some(s) = sigterm.as_mut() {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    tracing::info!("received SIGTERM; initiating graceful shutdown");
                    shutdown.cancel();
                    break;
                }
                _ = async {
                    if let Some(s) = sighup.as_mut() {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    tracing::info!("received SIGHUP; reloading daemon configuration");
                    state.reload_from_disk();
                }
            }
        }
    }));
}

#[cfg(not(unix))]
fn spawn_signal_handlers(
    _state: Arc<DaemonState>,
    shutdown: CancellationToken,
    tasks: &mut Vec<JoinHandle<()>>,
) {
    tasks.push(tokio::spawn(async move {
        tokio::select! {
            _ = shutdown.cancelled() => {}
            _ = tokio::signal::ctrl_c() => {
                shutdown.cancel();
            }
        }
    }));
}

pub fn build_router(state: Arc<DaemonState>, origin: RequestOrigin) -> Router {
    Router::new()
        .route("/healthz", get(handle_healthz))
        .route("/api/v1/status", get(handle_status))
        .route(
            "/api/v1/config",
            get(handle_get_config).patch(handle_patch_config),
        )
        .route("/api/v1/config/reload", post(handle_reload_config))
        .route(
            "/api/v1/config/projects/{id}",
            get(handle_get_project_config).patch(handle_patch_project_config),
        )
        .route("/api/v1/secrets", get(handle_list_secrets))
        .route(
            "/api/v1/secrets/{name}",
            put(handle_put_secret)
                .delete(handle_delete_secret)
                .get(handle_get_secret_forbidden),
        )
        .merge(crate::tracker_routes::tracker_routes())
        .route("/api/v1/routing/status", get(handle_routing_status))
        .route("/api/v1/routing/resolve", post(handle_routing_resolve))
        .route("/api/v1/attention", get(handle_list_attention))
        .route("/api/v1/smoke", post(handle_smoke))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            operator_auth_middleware,
        ))
        .layer(Extension(origin))
        .layer(RequestBodyLimitLayer::new(2 * 1024 * 1024))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn handle_healthz(State(state): State<Arc<DaemonState>>) -> Json<HealthResponse> {
    let snap = state.snapshot();
    let config_status = if snap.last_reload_error.is_some() {
        "degraded"
    } else {
        "ok"
    };
    Json(HealthResponse {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        config_status: config_status.to_string(),
        config_error: snap.last_reload_error,
    })
}

async fn handle_status(State(state): State<Arc<DaemonState>>) -> Json<StatusResponse> {
    let snap = state.snapshot();
    let now = state.clock().now();
    let uptime = (now - state.started_at()).num_seconds().max(0);
    let config_status = if snap.last_reload_error.is_some() {
        "degraded"
    } else {
        "ok"
    };
    Json(StatusResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
        api_version: API_VERSION.to_string(),
        started_at: state.started_at(),
        now,
        uptime_seconds: uptime,
        socket_path: state.socket_path().display().to_string(),
        config_etag: snap.etag,
        config_status: config_status.to_string(),
        config_error: snap.last_reload_error,
        project_count: snap.config.projects.len(),
        projects: snap.config.projects.keys().cloned().collect(),
        harnesses: snap.config.harnesses.keys().cloned().collect(),
        gateways: snap.config.gateways.keys().cloned().collect(),
        routes: snap.config.routes.keys().cloned().collect(),
    })
}

async fn handle_get_config(State(state): State<Arc<DaemonState>>) -> Response {
    let snap = state.snapshot();
    let config_status = if snap.last_reload_error.is_some() {
        "degraded"
    } else {
        "ok"
    };
    let mut headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(&snap.etag) {
        headers.insert(header::ETAG, val);
    }
    (
        StatusCode::OK,
        headers,
        Json(ConfigGetResponse {
            etag: snap.etag,
            config: snap.config,
            config_status: config_status.to_string(),
            config_error: snap.last_reload_error,
        }),
    )
        .into_response()
}

async fn handle_patch_config(
    State(state): State<Arc<DaemonState>>,
    Extension(origin): Extension<RequestOrigin>,
    headers: HeaderMap,
    Json(patch): Json<ConfigPatch>,
) -> Response {
    let scope = match origin {
        RequestOrigin::LocalUds => ConfigMutationScope::HostLocal,
        RequestOrigin::RemoteHttp => ConfigMutationScope::RemoteApi,
    };
    let if_match = headers.get(header::IF_MATCH).and_then(|v| v.to_str().ok());

    match state.patch_config(if_match, &patch, scope) {
        Ok(applied) => {
            let mut resp_headers = HeaderMap::new();
            if let Ok(val) = HeaderValue::from_str(&applied.etag) {
                resp_headers.insert(header::ETAG, val);
            }
            (
                StatusCode::OK,
                resp_headers,
                Json(ConfigGetResponse {
                    etag: applied.etag,
                    config: applied.config,
                    config_status: "ok".to_string(),
                    config_error: None,
                }),
            )
                .into_response()
        }
        Err(err) => api_error_response(err),
    }
}

async fn handle_get_project_config(
    State(state): State<Arc<DaemonState>>,
    AxumPath(project_id): AxumPath<String>,
) -> Response {
    let snap = state.snapshot();
    let Some(project) = snap.config.projects.get(&project_id) else {
        return api_error_response(DaemonApiError::NotFound(format!(
            "project '{project_id}' is not registered"
        )));
    };
    let repo_cfg = state.load_project_repo_config(&project.path);
    let proj_layer = project.to_policy_layer();

    let resolved = match resolve_project_policy(
        Some(&project_id),
        &snap.config.defaults,
        repo_cfg.as_ref(),
        Some(&proj_layer),
        None,
        None,
    ) {
        Ok(r) => r,
        Err(e) => return api_error_response(DaemonApiError::Validation(e.to_string())),
    };

    let explain = match explain_config(
        &snap.config,
        Some(&project_id),
        repo_cfg.as_ref(),
        None,
        None,
    ) {
        Ok(e) => e,
        Err(e) => return api_error_response(DaemonApiError::Validation(e.to_string())),
    };

    let mut headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(&snap.etag) {
        headers.insert(header::ETAG, val);
    }

    (
        StatusCode::OK,
        headers,
        Json(ProjectConfigGetResponse {
            project_id,
            etag: snap.etag,
            resolved,
            explain,
        }),
    )
        .into_response()
}

async fn handle_patch_project_config(
    State(state): State<Arc<DaemonState>>,
    Extension(origin): Extension<RequestOrigin>,
    AxumPath(project_id): AxumPath<String>,
    headers: HeaderMap,
    Json(patch): Json<ConfigPatch>,
) -> Response {
    if project_id.is_empty() || project_id.contains('.') {
        return api_error_response(DaemonApiError::Validation(format!(
            "invalid project id '{project_id}'"
        )));
    }
    let scope = match origin {
        RequestOrigin::LocalUds => ConfigMutationScope::HostLocal,
        RequestOrigin::RemoteHttp => ConfigMutationScope::RemoteApi,
    };
    let if_match = headers.get(header::IF_MATCH).and_then(|v| v.to_str().ok());

    let mut prefixed_set = BTreeMap::new();
    for (k, v) in patch.set {
        prefixed_set.insert(format!("projects.{project_id}.{k}"), v);
    }
    let prefixed_unset = patch
        .unset
        .into_iter()
        .map(|k| format!("projects.{project_id}.{k}"))
        .collect();
    let scoped_patch = ConfigPatch {
        set: prefixed_set,
        unset: prefixed_unset,
    };

    match state.patch_config(if_match, &scoped_patch, scope) {
        Ok(applied) => {
            let mut resp_headers = HeaderMap::new();
            if let Ok(val) = HeaderValue::from_str(&applied.etag) {
                resp_headers.insert(header::ETAG, val);
            }
            (
                StatusCode::OK,
                resp_headers,
                Json(ConfigGetResponse {
                    etag: applied.etag,
                    config: applied.config,
                    config_status: "ok".to_string(),
                    config_error: None,
                }),
            )
                .into_response()
        }
        Err(err) => api_error_response(err),
    }
}

async fn handle_reload_config(State(state): State<Arc<DaemonState>>) -> Response {
    let outcome = state.reload_from_disk();
    let status = if outcome.reloaded {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    let mut headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(&outcome.etag) {
        headers.insert(header::ETAG, val);
    }
    (
        status,
        headers,
        Json(ConfigReloadResponse {
            reloaded: outcome.reloaded,
            kept_last_known_good: !outcome.reloaded,
            etag: outcome.etag,
            error: outcome.error,
        }),
    )
        .into_response()
}

async fn handle_list_secrets(State(state): State<Arc<DaemonState>>) -> Response {
    match state.secret_store().list_names() {
        Ok(names) => {
            let secrets = names
                .into_iter()
                .map(|name| SecretListEntry {
                    secret_ref: format!("keychain:{name}"),
                    name,
                })
                .collect();
            (StatusCode::OK, Json(SecretListResponse { secrets })).into_response()
        }
        Err(err) => secret_error_response(err),
    }
}

async fn handle_put_secret(
    State(state): State<Arc<DaemonState>>,
    AxumPath(name): AxumPath<String>,
    Json(body): Json<PutSecretRequest>,
) -> Response {
    if let Err(err) = validate_secret_name(&name) {
        return secret_error_response(err);
    }
    if body.value.is_empty() {
        return api_error_response(DaemonApiError::Validation(
            "secret value must not be empty".to_string(),
        ));
    }
    match state.secret_store().set(&name, &body.value) {
        Ok(()) => (
            StatusCode::OK,
            Json(SecretMetadataResponse {
                secret_ref: format!("keychain:{name}"),
                name,
                stored: true,
            }),
        )
            .into_response(),
        Err(err) => secret_error_response(err),
    }
}

async fn handle_delete_secret(
    State(state): State<Arc<DaemonState>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if let Err(err) = validate_secret_name(&name) {
        return secret_error_response(err);
    }
    match state.secret_store().delete(&name) {
        Ok(deleted) => {
            (StatusCode::OK, Json(SecretDeleteResponse { name, deleted })).into_response()
        }
        Err(err) => secret_error_response(err),
    }
}

async fn handle_get_secret_forbidden(AxumPath(name): AxumPath<String>) -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(ApiErrorBody {
            code: "write_only_secret".to_string(),
            error: format!(
                "secret '{name}' is write-only; raw secret values are never returned over the Daemon API"
            ),
        }),
    )
        .into_response()
}

async fn handle_routing_status(State(state): State<Arc<DaemonState>>) -> Json<RoutingStatusResponse> {
    let snap = state.snapshot();
    Json(state.route_resolver().status_snapshot(&snap.config))
}

async fn handle_routing_resolve(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<ResolveRouteRequest>,
) -> Json<ResolveRouteResponse> {
    let snap = state.snapshot();
    let repo_cfg = req
        .project_id
        .as_deref()
        .and_then(|id| snap.config.projects.get(id))
        .and_then(|p| state.load_project_repo_config(&p.path));
    let res = state
        .route_resolver()
        .resolve_for_dequeue(&snap.config, &req, repo_cfg.as_ref())
        .await;
    Json(res)
}

async fn handle_list_attention(State(state): State<Arc<DaemonState>>) -> Json<AttentionListResponse> {
    Json(AttentionListResponse {
        items: state.route_resolver().attention_items(),
    })
}

async fn handle_smoke(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<SmokeRequest>,
) -> Json<aw_core::routing::SmokeReport> {
    let snap = state.snapshot();
    let repo_cfg = req
        .project_id
        .as_deref()
        .and_then(|id| snap.config.projects.get(id))
        .and_then(|p| state.load_project_repo_config(&p.path));
    let report = state
        .route_resolver()
        .run_smoke(&snap.config, &req, repo_cfg.as_ref())
        .await;
    Json(report)
}

fn secret_error_response(err: SecretError) -> Response {
    let status = match &err {
        SecretError::InvalidName(_) | SecretError::InvalidRef { .. } => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(ApiErrorBody {
            code: "secret_error".to_string(),
            error: err.to_string(),
        }),
    )
        .into_response()
}

fn api_error_response(err: DaemonApiError) -> Response {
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
