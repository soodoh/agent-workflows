use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};

use aw_core::config::GatewayMode;
use aw_core::{Clock, SecretValue};
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use rand::Rng;
use serde_json::json;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Error)]
pub enum ForwarderError {
    #[error("failed binding loopback gateway forwarder on 127.0.0.1:0: {0}")]
    Bind(#[source] std::io::Error),
    #[error("failed constructing upstream HTTP client: {0}")]
    Client(#[source] reqwest::Error),
}

#[derive(Debug, Clone)]
pub struct ForwarderTokenRequest {
    pub stage_run_id: String,
    pub gateway_name: String,
    pub gateway_mode: GatewayMode,
    pub protocol: String,
    pub upstream_base_url: String,
    pub upstream_api_key: SecretValue,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct IssuedForwarderToken {
    pub token: String,
    pub base_url: String,
    pub stage_run_id: String,
    pub gateway_name: String,
    pub protocol: String,
    pub expires_at: Option<DateTime<Utc>>,
}

impl IssuedForwarderToken {
    /// Returns the scrubbed child Harness environment variables pointing to the
    /// Daemon-local loopback forwarder with the ephemeral per-Stage-Run token.
    /// Raw upstream credentials NEVER appear in this map (ADR-0007).
    pub fn harness_env_vars(&self) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        match self.protocol.to_ascii_lowercase().as_str() {
            "anthropic" => {
                env.insert("ANTHROPIC_BASE_URL".to_string(), self.base_url.clone());
                env.insert("ANTHROPIC_API_KEY".to_string(), self.token.clone());
            }
            "gemini" => {
                env.insert("GOOGLE_GEMINI_BASE_URL".to_string(), self.base_url.clone());
                env.insert("GEMINI_API_KEY".to_string(), self.token.clone());
            }
            "openai" => {
                env.insert("OPENAI_BASE_URL".to_string(), self.base_url.clone());
                env.insert("OPENAI_API_KEY".to_string(), self.token.clone());
            }
            _ => {
                env.insert("AW_GATEWAY_BASE_URL".to_string(), self.base_url.clone());
                env.insert("AW_GATEWAY_TOKEN".to_string(), self.token.clone());
            }
        }
        env
    }
}

#[derive(Clone)]
struct ForwarderLease {
    token_hash: [u8; 32],
    stage_run_id: String,
    gateway_name: String,
    gateway_mode: GatewayMode,
    protocol: String,
    upstream_base_url: String,
    upstream_api_key: SecretValue,
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Default)]
struct TokenRegistry {
    by_hash: HashMap<[u8; 32], ForwarderLease>,
    hash_by_stage_run: HashMap<String, [u8; 32]>,
}

struct ForwarderState {
    clock: Arc<dyn Clock>,
    client: reqwest::Client,
    registry: RwLock<TokenRegistry>,
}

/// Daemon-local loopback HTTP Gateway forwarder (ADR-0007).
///
/// Binds strictly to `127.0.0.1:0`, authenticates child Harness requests using
/// ephemeral per-Stage-Run tokens, strips client auth headers, injects the real
/// upstream credential server-side, and streams responses incrementally (SSE/chunked).
pub struct LoopbackGatewayForwarder {
    addr: SocketAddr,
    state: Arc<ForwarderState>,
    shutdown: CancellationToken,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl LoopbackGatewayForwarder {
    pub async fn start(
        clock: Arc<dyn Clock>,
        shutdown: CancellationToken,
    ) -> Result<Self, ForwarderError> {
        aw_core::init_tls_provider();

        let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(ForwarderError::Bind)?;
        let addr = listener.local_addr().map_err(ForwarderError::Bind)?;

        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(ForwarderError::Client)?;

        let state = Arc::new(ForwarderState {
            clock,
            client,
            registry: RwLock::new(TokenRegistry::default()),
        });

        let router = Router::new()
            .fallback(handle_forward)
            .with_state(state.clone());

        let task_cancel = shutdown.clone();
        let handle = tokio::spawn(async move {
            let server = axum::serve(listener, router)
                .with_graceful_shutdown(async move { task_cancel.cancelled().await });
            if let Err(err) = server.await {
                tracing::error!(error = %err, "loopback gateway forwarder exited with error");
            }
        });

        Ok(Self {
            addr,
            state,
            shutdown,
            task: Mutex::new(Some(handle)),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Mints a new ephemeral per-Stage-Run token backed by the given upstream Gateway credentials.
    /// Replacing an existing token for the same `stage_run_id` automatically revokes the old one.
    pub fn mint_token(&self, req: ForwarderTokenRequest) -> IssuedForwarderToken {
        let mut raw_bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut raw_bytes);
        let token = format!("aw_gw_{}", hex::encode(raw_bytes));
        let token_hash = sha256_bytes(token.as_bytes());

        let lease = ForwarderLease {
            token_hash,
            stage_run_id: req.stage_run_id.clone(),
            gateway_name: req.gateway_name.clone(),
            gateway_mode: req.gateway_mode,
            protocol: req.protocol.clone(),
            upstream_base_url: req.upstream_base_url.trim_end_matches('/').to_string(),
            upstream_api_key: req.upstream_api_key,
            expires_at: req.expires_at,
        };

        let mut reg = self.state.registry.write().expect("forwarder registry lock");
        if let Some(old_hash) = reg.hash_by_stage_run.remove(&req.stage_run_id) {
            reg.by_hash.remove(&old_hash);
        }
        reg.hash_by_stage_run
            .insert(req.stage_run_id.clone(), token_hash);
        reg.by_hash.insert(token_hash, lease);

        IssuedForwarderToken {
            token,
            base_url: self.base_url(),
            stage_run_id: req.stage_run_id,
            gateway_name: req.gateway_name,
            protocol: req.protocol,
            expires_at: req.expires_at,
        }
    }

    /// Immediately revokes the ephemeral token bound to `stage_run_id`.
    pub fn revoke_stage_run(&self, stage_run_id: &str) -> bool {
        let mut reg = self.state.registry.write().expect("forwarder registry lock");
        if let Some(hash) = reg.hash_by_stage_run.remove(stage_run_id) {
            reg.by_hash.remove(&hash);
            true
        } else {
            false
        }
    }

    pub fn active_token_count(&self) -> usize {
        self.state
            .registry
            .read()
            .expect("forwarder registry lock")
            .by_hash
            .len()
    }

    pub async fn shutdown(&self) {
        self.shutdown.cancel();
        if let Some(handle) = self.task.lock().await.take() {
            let _ = handle.await;
        }
    }
}

fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(input);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn extract_ephemeral_token(headers: &HeaderMap, query: Option<&str>) -> Option<String> {
    if let Some(val) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(val) = headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(val) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = val.trim();
        if let Some(rest) = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
        {
            let tok = rest.trim();
            if !tok.is_empty() {
                return Some(tok.to_string());
            }
        }
    }
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some(val) = pair.strip_prefix("key=")
                && !val.is_empty()
            {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn strip_key_from_query(query: Option<&str>) -> Option<String> {
    let q = query?;
    let filtered: Vec<&str> = q
        .split('&')
        .filter(|pair| !pair.is_empty() && !pair.starts_with("key="))
        .collect();
    if filtered.is_empty() {
        None
    } else {
        Some(filtered.join("&"))
    }
}

fn is_hop_by_hop_or_auth_header(name: &HeaderName) -> bool {
    let s = name.as_str();
    matches!(
        s,
        "host"
            | "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
            | "authorization"
            | "x-api-key"
            | "x-goog-api-key"
    )
}

fn is_response_hop_by_hop(name: &HeaderName) -> bool {
    let s = name.as_str();
    matches!(
        s,
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
    )
}

async fn handle_forward(State(state): State<Arc<ForwarderState>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let Some(presented) = extract_ephemeral_token(&parts.headers, parts.uri.query()) else {
        return unauthorized("missing ephemeral gateway token");
    };

    let presented_hash = sha256_bytes(presented.as_bytes());
    let lease = {
        let reg = state.registry.read().expect("forwarder registry lock");
        reg.by_hash
            .get(&presented_hash)
            .filter(|l| bool::from(l.token_hash.ct_eq(&presented_hash)))
            .cloned()
    };

    let Some(lease) = lease else {
        return unauthorized("invalid or revoked ephemeral gateway token");
    };

    if let Some(exp) = lease.expires_at
        && state.clock.now() > exp
    {
        return unauthorized("ephemeral gateway token expired");
    }

    let path = parts.uri.path();
    let clean_query = strip_key_from_query(parts.uri.query());
    let target_url = match clean_query {
        Some(q) => format!("{}{}?{}", lease.upstream_base_url, path, q),
        None => format!("{}{}", lease.upstream_base_url, path),
    };

    let method = match reqwest::Method::from_bytes(parts.method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => return bad_gateway("unsupported HTTP method"),
    };

    let mut upstream_req = state.client.request(method, &target_url);

    let mut has_anthropic_version = false;
    for (name, value) in &parts.headers {
        if is_hop_by_hop_or_auth_header(name) {
            continue;
        }
        if name.as_str() == "anthropic-version" {
            has_anthropic_version = true;
        }
        if let (Ok(rn), Ok(rv)) = (
            reqwest::header::HeaderName::from_bytes(name.as_str().as_bytes()),
            reqwest::header::HeaderValue::from_bytes(value.as_bytes()),
        ) {
            upstream_req = upstream_req.header(rn, rv);
        }
    }

    // Inject real upstream credentials strictly server-side
    let raw_key = lease.upstream_api_key.expose();
    match lease.gateway_mode {
        GatewayMode::Proxy => {
            upstream_req = upstream_req
                .header(reqwest::header::AUTHORIZATION, format!("Bearer {raw_key}"))
                .header("x-api-key", raw_key)
                .header("x-goog-api-key", raw_key);
        }
        GatewayMode::DirectApi => match lease.protocol.to_ascii_lowercase().as_str() {
            "anthropic" => {
                upstream_req = upstream_req.header("x-api-key", raw_key);
                if !has_anthropic_version {
                    upstream_req = upstream_req.header("anthropic-version", "2023-06-01");
                }
            }
            "gemini" => {
                upstream_req = upstream_req.header("x-goog-api-key", raw_key);
            }
            _ => {
                upstream_req =
                    upstream_req.header(reqwest::header::AUTHORIZATION, format!("Bearer {raw_key}"));
            }
        },
        GatewayMode::NativeAuth => {}
    }

    let req_body = reqwest::Body::wrap_stream(body.into_data_stream());
    let upstream_resp = match upstream_req.body(req_body).send().await {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(
                stage_run_id = %lease.stage_run_id,
                gateway = %lease.gateway_name,
                error = %err,
                "loopback gateway forwarder failed reaching upstream"
            );
            return bad_gateway("upstream gateway unreachable");
        }
    };

    let status = StatusCode::from_u16(upstream_resp.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    let mut resp_headers = HeaderMap::new();
    for (name, value) in upstream_resp.headers() {
        if let Ok(hn) = HeaderName::from_bytes(name.as_str().as_bytes())
            && !is_response_hop_by_hop(&hn)
            && let Ok(hv) = HeaderValue::from_bytes(value.as_bytes())
        {
            resp_headers.append(hn, hv);
        }
    }

    // Stream response chunks incrementally without buffering the full payload
    let stream_body = Body::from_stream(upstream_resp.bytes_stream());
    (status, resp_headers, stream_body).into_response()
}

fn unauthorized(msg: &str) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(json!({
            "code": "unauthorized_gateway_token",
            "error": msg,
        })),
    )
        .into_response()
}

fn bad_gateway(msg: &str) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        axum::Json(json!({
            "code": "bad_gateway",
            "error": msg,
        })),
    )
        .into_response()
}
