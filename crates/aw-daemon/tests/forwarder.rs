use std::sync::{Arc, RwLock};
use std::time::Duration;

use aw_core::config::GatewayMode;
use aw_core::{Clock, SecretValue};
use aw_daemon::forwarder::{ForwarderTokenRequest, LoopbackGatewayForwarder};
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header as wm_header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[derive(Debug, Clone)]
struct TestClock(Arc<RwLock<DateTime<Utc>>>);

impl TestClock {
    fn new(ts: &str) -> Self {
        let parsed = DateTime::parse_from_rfc3339(ts)
            .unwrap()
            .with_timezone(&Utc);
        Self(Arc::new(RwLock::new(parsed)))
    }

    fn advance_secs(&self, secs: i64) {
        let mut g = self.0.write().unwrap();
        *g += chrono::Duration::seconds(secs);
    }
}

impl Clock for TestClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.read().unwrap()
    }
}

#[tokio::test]
async fn forwarder_accepts_ephemeral_token_injects_upstream_secret_and_enforces_revocation_and_ttl()
{
    aw_core::init_tls_provider();
    let upstream = MockServer::start().await;
    let raw_upstream_key = "sk-real-upstream-secret-never-in-child-env";

    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(wm_header("x-api-key", raw_upstream_key))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(r#"{"id":"msg_1","ok":true}"#),
        )
        .expect(2)
        .mount(&upstream)
        .await;

    let clock = TestClock::new("2026-06-01T12:00:00Z");
    let cancel = CancellationToken::new();
    let forwarder = LoopbackGatewayForwarder::start(Arc::new(clock.clone()), cancel.clone())
        .await
        .expect("start loopback forwarder");

    assert!(forwarder.addr().ip().is_loopback());

    // Mint ephemeral per-Stage-Run token
    let issued = forwarder.mint_token(ForwarderTokenRequest {
        stage_run_id: "stage-run-42".to_string(),
        gateway_name: "anthropic_direct".to_string(),
        gateway_mode: GatewayMode::DirectApi,
        protocol: "anthropic".to_string(),
        upstream_base_url: upstream.uri(),
        upstream_api_key: SecretValue::new(raw_upstream_key),
        expires_at: Some(clock.now() + chrono::Duration::seconds(60)),
    });

    // Harness env vars use ephemeral token + loopback URL, NEVER the raw upstream key!
    assert_ne!(issued.token, raw_upstream_key);
    let child_env = issued.harness_env_vars();
    assert_eq!(
        child_env.get("ANTHROPIC_BASE_URL").map(String::as_str),
        Some(issued.base_url.as_str())
    );
    assert_eq!(
        child_env.get("ANTHROPIC_API_KEY").map(String::as_str),
        Some(issued.token.as_str())
    );
    for v in child_env.values() {
        assert!(
            !v.contains(raw_upstream_key),
            "raw upstream key must never enter child Harness env"
        );
    }

    let client = reqwest::Client::new();
    let url = format!("{}/v1/messages", issued.base_url);

    // 1. Missing token -> 401
    let unauth = client.post(&url).body("{}").send().await.unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 2. Wrong token -> 401
    let wrong = client
        .post(&url)
        .header("x-api-key", "aw_gw_wrong")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

    // 3. Valid ephemeral token via x-api-key -> 200, upstream received raw_upstream_key
    let ok1 = client
        .post(&url)
        .header("x-api-key", &issued.token)
        .header("content-type", "application/json")
        .body(r#"{"model":"claude-sonnet-5-5"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(ok1.status(), StatusCode::OK);
    assert_eq!(ok1.text().await.unwrap(), r#"{"id":"msg_1","ok":true}"#);

    // 4. Valid ephemeral token via Authorization: Bearer -> 200
    let ok2 = client
        .post(&url)
        .header("authorization", format!("Bearer {}", issued.token))
        .header("content-type", "application/json")
        .body(r#"{"model":"claude-sonnet-5-5"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(ok2.status(), StatusCode::OK);

    // Verify wiremock never saw the ephemeral token in any header
    let received = upstream.received_requests().await.unwrap();
    assert_eq!(received.len(), 2);
    for req in &received {
        for (k, v) in &req.headers {
            let val = v.to_str().unwrap_or("");
            assert!(
                !val.contains(&issued.token),
                "ephemeral token leaked upstream in header {k}"
            );
        }
    }

    // 5. Expiry via injected clock -> 401
    clock.advance_secs(61);
    let expired = client
        .post(&url)
        .header("x-api-key", &issued.token)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);

    // 6. Explicit revocation -> 401 immediately
    let issued2 = forwarder.mint_token(ForwarderTokenRequest {
        stage_run_id: "stage-run-43".to_string(),
        gateway_name: "anthropic_direct".to_string(),
        gateway_mode: GatewayMode::DirectApi,
        protocol: "anthropic".to_string(),
        upstream_base_url: upstream.uri(),
        upstream_api_key: SecretValue::new(raw_upstream_key),
        expires_at: None,
    });
    assert!(forwarder.revoke_stage_run("stage-run-43"));
    let revoked = client
        .post(&url)
        .header("x-api-key", &issued2.token)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);

    cancel.cancel();
    forwarder.shutdown().await;
}

#[tokio::test]
async fn forwarder_streams_sse_chunks_incrementally_without_buffering() {
    aw_core::init_tls_provider();

    let raw_upstream_key = "sk-proxy-stream-secret";
    let release_second_chunk = Arc::new(Notify::new());
    let release_for_server = release_second_chunk.clone();

    let upstream_app = Router::new().route(
        "/v1/messages",
        post(move |headers: HeaderMap| {
            let notify = release_for_server.clone();
            async move {
                let auth_ok = headers
                    .get("x-api-key")
                    .and_then(|v| v.to_str().ok())
                    == Some(raw_upstream_key);
                if !auth_ok {
                    return StatusCode::UNAUTHORIZED.into_response();
                }

                let (tx, rx) = tokio::sync::mpsc::channel::<Result<String, std::io::Error>>(4);
                tokio::spawn(async move {
                    let _ = tx.send(Ok("data: {\"chunk\":1}\n\n".to_string())).await;
                    // Hold stream open until test confirms chunk 1 arrived through forwarder!
                    notify.notified().await;
                    let _ = tx.send(Ok("data: {\"chunk\":2}\n\n".to_string())).await;
                });

                let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|item| (item, rx))
                });
                let mut resp_headers = HeaderMap::new();
                resp_headers.insert(
                    header::CONTENT_TYPE,
                    "text/event-stream".parse().unwrap(),
                );
                (StatusCode::OK, resp_headers, Body::from_stream(stream)).into_response()
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    let upstream_cancel = CancellationToken::new();
    let uc = upstream_cancel.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, upstream_app)
            .with_graceful_shutdown(async move { uc.cancelled().await })
            .await;
    });

    let clock = TestClock::new("2026-06-01T12:00:00Z");
    let cancel = CancellationToken::new();
    let forwarder = LoopbackGatewayForwarder::start(Arc::new(clock), cancel.clone())
        .await
        .expect("start forwarder");

    let issued = forwarder.mint_token(ForwarderTokenRequest {
        stage_run_id: "stage-stream-1".to_string(),
        gateway_name: "cliproxyapi".to_string(),
        gateway_mode: GatewayMode::Proxy,
        protocol: "anthropic".to_string(),
        upstream_base_url: format!("http://{upstream_addr}"),
        upstream_api_key: SecretValue::new(raw_upstream_key),
        expires_at: None,
    });

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("{}/v1/messages", issued.base_url))
        .header("x-api-key", &issued.token)
        .body("{}")
        .send()
        .await
        .expect("send streaming request");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );

    let mut stream = resp.bytes_stream();
    // Chunk 1 MUST arrive BEFORE we release chunk 2 (proves non-buffered streaming!)
    let first = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .expect("chunk 1 timed out — forwarder buffered response!")
        .expect("chunk 1 present")
        .expect("chunk 1 ok");
    assert_eq!(String::from_utf8_lossy(&first), "data: {\"chunk\":1}\n\n");

    release_second_chunk.notify_one();

    let second = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .expect("chunk 2 timed out")
        .expect("chunk 2 present")
        .expect("chunk 2 ok");
    assert_eq!(String::from_utf8_lossy(&second), "data: {\"chunk\":2}\n\n");

    upstream_cancel.cancel();
    cancel.cancel();
    forwarder.shutdown().await;
}

#[tokio::test]
async fn forwarder_strips_gemini_query_key_and_injects_goog_api_key_server_side() {
    aw_core::init_tls_provider();
    let upstream = MockServer::start().await;
    let raw_gemini_key = "AIzaSyRealSecretUpstreamGeminiKey";

    Mock::given(method("POST"))
        .and(path("/v1beta/models/gemini-4-neon:generateContent"))
        .and(wm_header("x-goog-api-key", raw_gemini_key))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"candidates":[]}"#))
        .expect(1)
        .mount(&upstream)
        .await;

    let clock = TestClock::new("2026-06-01T12:00:00Z");
    let cancel = CancellationToken::new();
    let forwarder = LoopbackGatewayForwarder::start(Arc::new(clock), cancel.clone())
        .await
        .unwrap();

    let issued = forwarder.mint_token(ForwarderTokenRequest {
        stage_run_id: "stage-gemini-1".to_string(),
        gateway_name: "gemini_direct".to_string(),
        gateway_mode: GatewayMode::DirectApi,
        protocol: "gemini".to_string(),
        upstream_base_url: upstream.uri(),
        upstream_api_key: SecretValue::new(raw_gemini_key),
        expires_at: None,
    });

    let env = issued.harness_env_vars();
    assert_eq!(env.get("GEMINI_API_KEY").map(String::as_str), Some(issued.token.as_str()));
    assert_eq!(
        env.get("GOOGLE_GEMINI_BASE_URL").map(String::as_str),
        Some(issued.base_url.as_str())
    );

    let client = reqwest::Client::new();
    let resp = client
        .post(format!(
            "{}/v1beta/models/gemini-4-neon:generateContent?key={}&alt=sse",
            issued.base_url, issued.token
        ))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let received = upstream.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].url.query(), Some("alt=sse"));

    cancel.cancel();
    forwarder.shutdown().await;
}
