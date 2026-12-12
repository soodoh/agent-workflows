use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::api::ApiErrorBody;
use crate::state::DaemonState;

/// Transport origin of an incoming HTTP/WS request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestOrigin {
    /// Local `0600` Unix Domain Socket connection.
    LocalUds,
    /// Remote TCP/HTTP connection (behind external TLS termination per ADR-0005).
    RemoteHttp,
}

/// Authenticated Operator principal attached to each request (ADR-0005).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperatorPrincipal {
    LocalHost,
    RemoteAnonymousLoopback,
    Authenticated(String),
}

/// Computes lowercase hex SHA-256 digest of a Bearer token for storage in
/// `daemon.toml` `[[daemon.operators]]`.
pub fn hash_operator_token(raw_token: &str) -> String {
    hex::encode(Sha256::digest(raw_token.as_bytes()))
}

/// Pluggable Tower/Axum auth middleware resolving an [`OperatorPrincipal`] from
/// local UDS or per-Operator SHA-256-hashed Bearer tokens on remote listeners.
pub async fn operator_auth_middleware(
    State(state): State<std::sync::Arc<DaemonState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let origin = req
        .extensions()
        .get::<RequestOrigin>()
        .copied()
        .unwrap_or(RequestOrigin::RemoteHttp);

    if origin == RequestOrigin::LocalUds {
        req.extensions_mut().insert(OperatorPrincipal::LocalHost);
        return next.run(req).await;
    }

    // Health endpoint stays accessible without auth for container probes.
    if req.uri().path() == "/healthz" {
        req.extensions_mut()
            .insert(OperatorPrincipal::RemoteAnonymousLoopback);
        return next.run(req).await;
    }

    let operators = state.current_operators();
    if operators.is_empty() {
        req.extensions_mut()
            .insert(OperatorPrincipal::RemoteAnonymousLoopback);
        return next.run(req).await;
    }

    let auth_header = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v: &HeaderValue| v.to_str().ok());

    let Some(token) = auth_header.and_then(|h| h.strip_prefix("Bearer ")) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(ApiErrorBody {
                code: "unauthorized".to_string(),
                error: "missing or invalid Bearer token".to_string(),
            }),
        )
            .into_response();
    };

    let candidate_hash = hash_operator_token(token);
    let candidate_bytes = candidate_hash.as_bytes();

    for op in &operators {
        let expected = op.token_sha256.to_ascii_lowercase();
        let expected_bytes = expected.as_bytes();
        if candidate_bytes.len() == expected_bytes.len()
            && bool::from(candidate_bytes.ct_eq(expected_bytes))
        {
            req.extensions_mut()
                .insert(OperatorPrincipal::Authenticated(op.name.clone()));
            return next.run(req).await;
        }
    }

    (
        StatusCode::UNAUTHORIZED,
        Json(ApiErrorBody {
            code: "unauthorized".to_string(),
            error: "invalid Operator Bearer token".to_string(),
        }),
    )
        .into_response()
}
