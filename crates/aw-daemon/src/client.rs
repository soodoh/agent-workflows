use std::path::{Path, PathBuf};

use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::net::UnixStream;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("failed connecting to daemon Unix socket {path}: {source}")]
    UnixConnect {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("HTTP transport error: {0}")]
    Transport(String),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid HTTP header: {0}")]
    Header(String),
}

#[derive(Debug, Clone)]
pub struct DaemonHttpResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl DaemonHttpResponse {
    pub fn etag(&self) -> Option<&str> {
        self.headers.get(header::ETAG).and_then(|v| v.to_str().ok())
    }

    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }
}

#[derive(Debug, Clone)]
enum Endpoint {
    Unix(PathBuf),
    Http(String),
}

/// Typed HTTP client supporting both local `0600` UDS and remote HTTP(S) Daemon endpoints.
#[derive(Debug, Clone)]
pub struct DaemonClient {
    endpoint: Endpoint,
    bearer_token: Option<String>,
    operator_handle: Option<String>,
}

impl DaemonClient {
    pub fn unix(path: impl AsRef<Path>) -> Self {
        Self {
            endpoint: Endpoint::Unix(path.as_ref().to_path_buf()),
            bearer_token: None,
            operator_handle: None,
        }
    }

    pub fn http(base_url: impl Into<String>) -> Self {
        aw_core::init_tls_provider();
        let trimmed = base_url.into().trim_end_matches('/').to_string();
        Self {
            endpoint: Endpoint::Http(trimmed),
            bearer_token: None,
            operator_handle: None,
        }
    }

    pub fn with_bearer_token(mut self, token: impl Into<String>) -> Self {
        self.bearer_token = Some(token.into());
        self
    }

    /// Sets an optional local Operator handle header (`X-AW-Operator`) honored strictly on
    /// local `0600` UDS connections (remote HTTP always uses authenticated Bearer identity).
    pub fn with_operator_handle(mut self, handle: impl Into<String>) -> Self {
        self.operator_handle = Some(handle.into());
        self
    }

    pub async fn get(&self, path: &str) -> Result<DaemonHttpResponse, ClientError> {
        self.request(Method::GET, path, None, None).await
    }

    pub async fn post_empty(&self, path: &str) -> Result<DaemonHttpResponse, ClientError> {
        self.request(Method::POST, path, None, None).await
    }

    pub async fn post_json<T: Serialize>(
        &self,
        path: &str,
        body: &T,
    ) -> Result<DaemonHttpResponse, ClientError> {
        let bytes = serde_json::to_vec(body)?;
        self.request(Method::POST, path, Some(bytes), None).await
    }

    pub async fn delete(&self, path: &str) -> Result<DaemonHttpResponse, ClientError> {
        self.request(Method::DELETE, path, None, None).await
    }

    pub async fn put_json<T: Serialize>(
        &self,
        path: &str,
        body: &T,
    ) -> Result<DaemonHttpResponse, ClientError> {
        let bytes = serde_json::to_vec(body)?;
        self.request(Method::PUT, path, Some(bytes), None).await
    }

    pub async fn patch_json<T: Serialize>(
        &self,
        path: &str,
        body: &T,
        if_match: Option<&str>,
    ) -> Result<DaemonHttpResponse, ClientError> {
        let bytes = serde_json::to_vec(body)?;
        self.request(Method::PATCH, path, Some(bytes), if_match)
            .await
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        json_body: Option<Vec<u8>>,
        if_match: Option<&str>,
    ) -> Result<DaemonHttpResponse, ClientError> {
        match &self.endpoint {
            Endpoint::Unix(sock_path) => {
                self.request_unix(sock_path, method, path, json_body, if_match)
                    .await
            }
            Endpoint::Http(base_url) => {
                self.request_http(base_url, method, path, json_body, if_match)
                    .await
            }
        }
    }

    async fn request_unix(
        &self,
        sock_path: &Path,
        method: Method,
        path: &str,
        json_body: Option<Vec<u8>>,
        if_match: Option<&str>,
    ) -> Result<DaemonHttpResponse, ClientError> {
        let stream =
            UnixStream::connect(sock_path)
                .await
                .map_err(|source| ClientError::UnixConnect {
                    path: sock_path.display().to_string(),
                    source,
                })?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;

        tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "localhost");

        if json_body.is_some() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        if let Some(etag) = if_match {
            builder = builder.header(header::IF_MATCH, etag);
        }
        if let Some(token) = &self.bearer_token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(op) = &self.operator_handle {
            builder = builder.header("x-aw-operator", op);
        }

        let req = builder
            .body(Full::new(Bytes::from(json_body.unwrap_or_default())))
            .map_err(|e| ClientError::Header(e.to_string()))?;

        let resp = sender
            .send_request(req)
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;

        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?
            .to_bytes();

        Ok(DaemonHttpResponse {
            status,
            headers,
            body,
        })
    }

    async fn request_http(
        &self,
        base_url: &str,
        method: Method,
        path: &str,
        json_body: Option<Vec<u8>>,
        if_match: Option<&str>,
    ) -> Result<DaemonHttpResponse, ClientError> {
        let client = reqwest::Client::new();
        let url = format!("{base_url}{path}");
        let mut req = client.request(method, &url);
        if let Some(body) = json_body {
            req = req
                .header(header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        if let Some(etag) = if_match {
            req = req.header(header::IF_MATCH, etag);
        }
        if let Some(token) = &self.bearer_token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }

        let resp = req
            .send()
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;

        let status = resp.status();
        let mut headers = HeaderMap::new();
        for (k, v) in resp.headers() {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_str().as_bytes()),
                HeaderValue::from_bytes(v.as_bytes()),
            ) {
                headers.insert(name, val);
            }
        }
        let body = resp
            .bytes()
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;

        Ok(DaemonHttpResponse {
            status,
            headers,
            body,
        })
    }
}
