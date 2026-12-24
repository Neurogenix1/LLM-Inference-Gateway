use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::join_all;
use futures::StreamExt;
use gateway::Config as GatewayConfig;
use mock_backend::Config as MockConfig;
use reqwest::header::RETRY_AFTER;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const DEFAULT_HEADER_TIMEOUT_MS: u64 = 30_000;
const DEFAULT_IDLE_TIMEOUT_MS: u64 = 15_000;

struct TestServer {
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl TestServer {
    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type CapturedRequests = Arc<Mutex<Vec<Value>>>;
type GatedCaptureState = (CapturedRequests, Arc<tokio::sync::Notify>);
type GatedCapturingBackend = (TestServer, CapturedRequests, Arc<tokio::sync::Notify>);

async fn spawn_mock(config: MockConfig) -> TestServer {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind mock-backend");
    let addr = listener.local_addr().expect("mock-backend address");
    let app = mock_backend::router(config);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer { addr, task }
}

/// Backend that accepts TCP connections and closes them immediately, so the
/// gateway's upstream `send()` fails rather than timing out. Keeping the
/// listener bound also prevents its port from being reused by another test.
async fn spawn_closing_backend() -> TestServer {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind closing backend");
    let addr = listener.local_addr().expect("closing backend address");
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            drop(stream);
        }
    });
    TestServer { addr, task }
}

async fn spawn_gateway(
    backend_addr: SocketAddr,
    max_concurrent: usize,
    max_queue: usize,
) -> TestServer {
    spawn_gateway_with_timeouts(
        backend_addr,
        max_concurrent,
        max_queue,
        DEFAULT_HEADER_TIMEOUT_MS,
        DEFAULT_IDLE_TIMEOUT_MS,
    )
    .await
}

#[derive(Debug, Clone)]
struct GatewaySettings {
    max_concurrent: usize,
    max_queue: usize,
    header_timeout_ms: u64,
    idle_timeout_ms: u64,
    queue_wait_timeout_ms: u64,
    scheduler_aging_ms: u64,
    token_budget: u32,
    backend_context_tokens: usize,
    backend_parallel: Option<usize>,
    allow_approx_tokenizer: bool,
    default_max_output_tokens: usize,
    max_output_tokens: usize,
    max_body_bytes: usize,
    nonstream_timeout_ms: u64,
    max_response_bytes: usize,
    tokenizer_path: Option<String>,
    per_message_overhead: usize,
    dashboard: bool,
}

impl Default for GatewaySettings {
    fn default() -> Self {
        Self {
            max_concurrent: 4,
            max_queue: 16,
            header_timeout_ms: DEFAULT_HEADER_TIMEOUT_MS,
            idle_timeout_ms: DEFAULT_IDLE_TIMEOUT_MS,
            queue_wait_timeout_ms: 10_000,
            scheduler_aging_ms: 2_000,
            // Default to slot-only mode so the Stage 1.5 tests keep exercising
            // the exact Stage 1.5 capacity behavior.
            token_budget: 0,
            backend_context_tokens: 0,
            backend_parallel: None,
            // Token-limit tests opt in explicitly with the approximate counter.
            allow_approx_tokenizer: false,
            default_max_output_tokens: 1024,
            max_output_tokens: 2048,
            max_body_bytes: 1024 * 1024,
            nonstream_timeout_ms: 180_000,
            max_response_bytes: 8 * 1024 * 1024,
            tokenizer_path: None,
            per_message_overhead: 4,
            dashboard: false,
        }
    }
}

async fn spawn_gateway_with_timeouts(
    backend_addr: SocketAddr,
    max_concurrent: usize,
    max_queue: usize,
    header_timeout_ms: u64,
    idle_timeout_ms: u64,
) -> TestServer {
    spawn_gateway_with_settings(
        backend_addr,
        GatewaySettings {
            max_concurrent,
            max_queue,
            header_timeout_ms,
            idle_timeout_ms,
            ..GatewaySettings::default()
        },
    )
    .await
}

async fn spawn_gateway_with_settings(
    backend_addr: SocketAddr,
    settings: GatewaySettings,
) -> TestServer {
    let config = GatewayConfig {
        max_concurrent: settings.max_concurrent,
        max_queue: settings.max_queue,
        backend_url: format!("http://{backend_addr}"),
        port: 0,
        header_timeout: Duration::from_millis(settings.header_timeout_ms),
        idle_timeout: Duration::from_millis(settings.idle_timeout_ms),
        queue_wait_timeout: Duration::from_millis(settings.queue_wait_timeout_ms),
        scheduler_aging: Duration::from_millis(settings.scheduler_aging_ms),
        token_budget: settings.token_budget,
        backend_context_tokens: settings.backend_context_tokens,
        backend_parallel: settings.backend_parallel,
        allow_approx_tokenizer: settings.allow_approx_tokenizer,
        default_max_output_tokens: settings.default_max_output_tokens,
        max_output_tokens: settings.max_output_tokens,
        max_body_bytes: settings.max_body_bytes,
        nonstream_timeout: Duration::from_millis(settings.nonstream_timeout_ms),
        max_response_bytes: settings.max_response_bytes,
        tokenizer_path: settings.tokenizer_path,
        per_message_overhead: settings.per_message_overhead,
        dashboard: settings.dashboard,
    };
    let app = gateway::router(config).expect("build gateway router");
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind gateway");
    let addr = listener.local_addr().expect("gateway address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer { addr, task }
}

fn chat_body(token_delay_ms: u64, token_count: usize) -> Value {
    json!({
        "model": "mock-model",
        "messages": [{ "role": "user", "content": "hello" }],
        "stream": true,
        "token_delay_ms": token_delay_ms,
        "token_count": token_count
    })
}

fn faulted_chat_body(
    token_delay_ms: u64,
    token_count: usize,
    header_delay_ms: Option<u64>,
    stall_after_tokens: Option<usize>,
) -> Value {
    let mut body = chat_body(token_delay_ms, token_count);
    if let Some(delay) = header_delay_ms {
        body["header_delay_ms"] = json!(delay);
    }
    if let Some(stall) = stall_after_tokens {
        body["stall_after_tokens"] = json!(stall);
    }
    body
}

/// Reads a response stream until it errors or reaches EOF, returning the text
/// received so far and the stream error message if one occurred.
async fn drain_until_error(response: reqwest::Response) -> (String, Option<String>) {
    let mut stream = response.bytes_stream();
    let mut text = String::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(bytes) => text.push_str(&String::from_utf8_lossy(&bytes)),
            Err(error) => return (text, Some(error.to_string())),
        }
    }
    (text, None)
}

async fn send_chat(
    client: &Client,
    url: &str,
    token_delay_ms: u64,
    token_count: usize,
) -> (StatusCode, String) {
    let response = client
        .post(url)
        .json(&chat_body(token_delay_ms, token_count))
        .send()
        .await
        .expect("chat request should be sent");
    let status = response.status();
    let body = response.text().await.expect("chat body should be readable");
    (status, body)
}

fn spawn_chat(
    client: &Client,
    url: &str,
    token_delay_ms: u64,
    token_count: usize,
) -> JoinHandle<(StatusCode, String)> {
    let client = client.clone();
    let url = url.to_string();
    tokio::spawn(async move { send_chat(&client, &url, token_delay_ms, token_count).await })
}

fn chat_body_with_content(
    content: &str,
    max_tokens: Option<u64>,
    token_delay_ms: u64,
    token_count: usize,
) -> Value {
    let mut body = json!({
        "model": "mock-model",
        "messages": [{ "role": "user", "content": content }],
        "stream": true,
        "token_delay_ms": token_delay_ms,
        "token_count": token_count
    });
    if let Some(max_tokens) = max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    body
}

/// Body whose reservation with ApproxCounter and the default 4-token message
/// overhead is exactly 400 tokens: 1184 chars -> ceil(1184/4) = 296 prompt
/// tokens + 4 overhead = 300, plus max_tokens=100 -> output cap 100.
fn reservation_400_body(token_delay_ms: u64, token_count: usize) -> Value {
    chat_body_with_content(&"x".repeat(1184), Some(100), token_delay_ms, token_count)
}

/// Body whose reservation is exactly 200 tokens: 384 chars ->
/// ceil(384/4) = 96 prompt tokens + 4 overhead = 100, plus max_tokens=100.
fn reservation_200_body(token_delay_ms: u64, token_count: usize) -> Value {
    chat_body_with_content(&"x".repeat(384), Some(100), token_delay_ms, token_count)
}

/// Reservation exactly 100: 380 chars -> 95 + 4 overhead = 99, max_tokens=1.
fn reservation_100_body(token_delay_ms: u64, token_count: usize) -> Value {
    chat_body_with_content(&"x".repeat(380), Some(1), token_delay_ms, token_count)
}

/// Reservation exactly 500: 1584 chars -> 396 + 4 overhead = 400,
/// max_tokens=100.
fn reservation_500_body(token_delay_ms: u64, token_count: usize) -> Value {
    chat_body_with_content(&"x".repeat(1584), Some(100), token_delay_ms, token_count)
}

/// Reservation exactly 600: 1984 chars -> 496 + 4 overhead = 500,
/// max_tokens=100.
fn reservation_600_body(token_delay_ms: u64, token_count: usize) -> Value {
    chat_body_with_content(&"x".repeat(1984), Some(100), token_delay_ms, token_count)
}

/// Reservation exactly 800: 2784 chars -> 696 + 4 overhead = 700,
/// max_tokens=100.
fn reservation_800_body(token_delay_ms: u64, token_count: usize) -> Value {
    chat_body_with_content(&"x".repeat(2784), Some(100), token_delay_ms, token_count)
}

/// Body without `token_count`, so the mock uses the forwarded `max_tokens` as
/// its emitted token count. This lets tests observe the gateway's enforced cap.
fn cap_probe_body(
    content: &str,
    max_tokens: Option<u64>,
    max_completion_tokens: Option<u64>,
) -> Value {
    let mut body = json!({
        "model": "mock-model",
        "messages": [{ "role": "user", "content": content }],
        "stream": true,
        "token_delay_ms": 0
    });
    if let Some(max_tokens) = max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(max_completion_tokens) = max_completion_tokens {
        body["max_completion_tokens"] = json!(max_completion_tokens);
    }
    body
}

/// Counts SSE chunks that carry a non-empty `choices[0].delta.content` string,
/// i.e. the completion tokens emitted by the mock.
fn emitted_token_count(body: &str) -> usize {
    body.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]")
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .filter(|chunk| chunk["choices"][0]["delta"]["content"].is_string())
        .count()
}

async fn send_body(client: &Client, url: &str, body: &Value) -> (StatusCode, String) {
    let response = client
        .post(url)
        .json(body)
        .send()
        .await
        .expect("request should be sent");
    let status = response.status();
    let body = response
        .text()
        .await
        .expect("response body should be readable");
    (status, body)
}

fn spawn_body_request(client: &Client, url: &str, body: Value) -> JoinHandle<(StatusCode, String)> {
    let client = client.clone();
    let url = url.to_string();
    tokio::spawn(async move { send_body(&client, &url, &body).await })
}

/// Minimal backend that streams a content chunk, a malformed data line, and
/// `[DONE]` without any usage object. Used to exercise `usage_missing_total`
/// and best-effort usage parsing without changing the mock-backend contract.
async fn spawn_usage_less_backend() -> TestServer {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind usage-less backend");
    let addr = listener.local_addr().expect("usage-less backend address");
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            (
                [("content-type", "text/event-stream")],
                "data: {\"choices\":[{\"delta\":{\"content\":\"hi \"}}]}\n\ndata: {not-json}\n\ndata: [DONE]\n\n",
            )
        }),
    );
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer { addr, task }
}

/// Non-streaming request body (`stream: false`) with explicit mock token
/// count and delay.
fn nonstream_chat_body(content: &str, token_delay_ms: u64, token_count: usize) -> Value {
    json!({
        "model": "mock-model",
        "messages": [{ "role": "user", "content": content }],
        "stream": false,
        "token_delay_ms": token_delay_ms,
        "token_count": token_count
    })
}

const CAPTURED_USAGE_JSON_BODY: &str = r#"{"id":"fixed","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":4}}"#;

const USAGE_LESS_JSON_BODY: &str = r#"{"id":"no-usage","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}]}"#;

/// Backend that records every forwarded JSON body and returns one fixed
/// non-streaming completion with a 2xx status, a custom content type, and
/// usage. Used to verify non-streaming header/status/body passthrough and that
/// the gateway does not add `stream_options` to non-streaming requests.
async fn json_capture_request(
    axum::extract::State(captured): axum::extract::State<Arc<Mutex<Vec<Value>>>>,
    axum::Json(body): axum::Json<Value>,
) -> impl axum::response::IntoResponse {
    captured.lock().expect("capture lock").push(body);
    (
        axum::http::StatusCode::CREATED,
        [("content-type", "application/json; charset=utf-8")],
        CAPTURED_USAGE_JSON_BODY,
    )
}

async fn spawn_json_capturing_backend() -> (TestServer, Arc<Mutex<Vec<Value>>>) {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind JSON capturing backend");
    let addr = listener
        .local_addr()
        .expect("JSON capturing backend address");
    let app = axum::Router::new()
        .route(
            "/v1/chat/completions",
            axum::routing::post(json_capture_request),
        )
        .with_state(captured.clone());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (TestServer { addr, task }, captured)
}

async fn spawn_usage_less_json_backend() -> TestServer {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind usage-less JSON backend");
    let addr = listener
        .local_addr()
        .expect("usage-less JSON backend address");
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            ([("content-type", "application/json")], USAGE_LESS_JSON_BODY)
        }),
    );
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer { addr, task }
}

async fn capture_request(
    axum::extract::State(captured): axum::extract::State<Arc<Mutex<Vec<Value>>>>,
    axum::Json(body): axum::Json<Value>,
) -> impl axum::response::IntoResponse {
    captured.lock().expect("capture lock").push(body);
    (
        [("content-type", "text/event-stream")],
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok \"}}]}\n\ndata: [DONE]\n\n",
    )
}

/// Backend that records every forwarded JSON body before returning a minimal
/// SSE stream, used to inspect the gateway's request rewriting.
async fn spawn_capturing_backend() -> (TestServer, Arc<Mutex<Vec<Value>>>) {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind capturing backend");
    let addr = listener.local_addr().expect("capturing backend address");
    let app = axum::Router::new()
        .route("/v1/chat/completions", axum::routing::post(capture_request))
        .with_state(captured.clone());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (TestServer { addr, task }, captured)
}

async fn gated_capture_request(
    axum::extract::State((captured, gate)): axum::extract::State<GatedCaptureState>,
    axum::Json(body): axum::Json<Value>,
) -> impl axum::response::IntoResponse {
    captured.lock().expect("capture lock").push(body);
    // Hold response headers until the test has inspected the in-flight token
    // reservation, avoiding timing-dependent sleeps.
    gate.notified().await;
    (
        [("content-type", "text/event-stream")],
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok \"}}]}\n\ndata: [DONE]\n\n",
    )
}

/// Backend that accepts any JSON body, records it, and waits for the test to
/// release the response headers. Used when the mock backend's typed message
/// shape (string-only content) would reject a valid OpenAI content array.
async fn spawn_gated_capturing_backend() -> GatedCapturingBackend {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind gated capturing backend");
    let addr = listener
        .local_addr()
        .expect("gated capturing backend address");
    let app = axum::Router::new()
        .route(
            "/v1/chat/completions",
            axum::routing::post(gated_capture_request),
        )
        .with_state((captured.clone(), gate.clone()));
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (TestServer { addr, task }, captured, gate)
}

async fn get_json(client: &Client, url: &str) -> Value {
    let response = client
        .get(url)
        .send()
        .await
        .unwrap_or_else(|error| panic!("GET {url} failed: {error}"));
    assert_eq!(response.status(), StatusCode::OK, "GET {url}");
    response
        .json::<Value>()
        .await
        .unwrap_or_else(|error| panic!("GET {url} did not return JSON: {error}"))
}

async fn wait_for_json<F>(client: &Client, url: &str, predicate: F) -> Value
where
    F: Fn(&Value) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let value = get_json(client, url).await;
        if predicate(&value) {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for condition at {url}; last value: {value}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_metrics<F>(client: &Client, gateway: &TestServer, predicate: F) -> Value
where
    F: Fn(&Value) -> bool,
{
    wait_for_json(client, &gateway.url("/metrics"), predicate).await
}

async fn wait_for_mock_stats<F>(client: &Client, mock: &TestServer, predicate: F) -> Value
where
    F: Fn(&Value) -> bool,
{
    wait_for_json(client, &mock.url("/stats"), predicate).await
}

fn counter(metrics: &Value, name: &str) -> u64 {
    metrics[name]
        .as_u64()
        .unwrap_or_else(|| panic!("{name} should be a non-negative integer in {metrics}"))
}

/// The four terminal outcomes must partition all slot releases.
fn outcome_sum(metrics: &Value) -> u64 {
    [
        "completed_total",
        "cancelled_total",
        "upstream_error_total",
        "timeout_total",
    ]
    .iter()
    .map(|name| counter(metrics, name))
    .sum()
}

#[tokio::test]
async fn healthz_and_metrics_start_in_a_clean_state() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway(mock.addr, 2, 3).await;
    let client = Client::new();

    let health = get_json(&client, &gateway.url("/healthz")).await;
    assert_eq!(health["status"], "ok");

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(
        metrics,
        json!({
            "in_flight": 0,
            "queued": 0,
            "rejected_total": 0,
            "queue_timeout_total": 0,
            "skipped_ahead_total": 0,
            "aged_barrier_total": 0,
            "admission_wait_ms_sum": 0,
            "admission_wait_count": 0,
            "admission_wait_ms_max": 0,
            "completed_total": 0,
            "cancelled_total": 0,
            "upstream_error_total": 0,
            "timeout_total": 0,
            "tokens_reserved": 0,
            "tokens_available": 0,
            "oversize_rejected_total": 0,
            "context_rejected_total": 0,
            "prompt_estimate_error_count": 0,
            "prompt_estimate_error_sum": 0,
            "prompt_estimate_error_abs_sum": 0,
            "reservation_waste_total": 0,
            "usage_missing_total": 0,
            "max_concurrent": 2,
            "max_queue": 3,
            "token_budget": 0,
            "backend_context_tokens": 0
        })
    );
}

#[tokio::test]
async fn dashboard_is_404_when_disabled_and_200_when_enabled() {
    let mock = spawn_mock(MockConfig::default()).await;
    let client = Client::new();

    let disabled = spawn_gateway(mock.addr, 2, 3).await;
    let response = client
        .get(disabled.url("/dashboard"))
        .send()
        .await
        .expect("disabled dashboard request");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let enabled = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            dashboard: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let response = client
        .get(enabled.url("/dashboard"))
        .send()
        .await
        .expect("enabled dashboard request");
    assert_eq!(response.status(), StatusCode::OK);
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .expect("dashboard content-type")
        .to_str()
        .expect("ASCII content-type");
    assert!(
        content_type.starts_with("text/html"),
        "unexpected dashboard content-type: {content_type}"
    );
    let body = response.text().await.expect("dashboard HTML body");
    assert!(body.contains("<!doctype html>"), "missing doctype");
    assert!(
        body.contains("id=\"history-chart\""),
        "missing history chart"
    );
    assert!(
        body.contains(">10 small</button>"),
        "missing 10 small button"
    );
    assert!(body.contains(">3 large</button>"), "missing 3 large button");
    assert!(
        body.contains(">1 oversize</button>"),
        "missing 1 oversize button"
    );
    assert!(
        body.contains("fetch(\"/metrics\""),
        "dashboard must poll /metrics"
    );
}

#[tokio::test]
async fn metrics_reports_configured_limits() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 5,
            token_budget: 4096,
            backend_context_tokens: 2048,
            allow_approx_tokenizer: true,
            dashboard: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["max_concurrent"], 2);
    assert_eq!(metrics["max_queue"], 5);
    assert_eq!(metrics["token_budget"], 4096);
    assert_eq!(metrics["backend_context_tokens"], 2048);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 4096);
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_concurrent_requests_never_exceed_four_upstream_streams() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway(mock.addr, 4, 20).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let requests = (0..20).map(|_| {
        let client = client.clone();
        let url = url.clone();
        async move {
            let response = client
                .post(&url)
                .json(&chat_body(60, 3))
                .send()
                .await
                .expect("request should be sent");
            let status = response.status();
            let content_type = response.headers().get("content-type").cloned();
            let body = response.text().await.expect("response body");
            (status, content_type, body)
        }
    });
    let results = join_all(requests).await;

    for (status, content_type, body) in results {
        assert_eq!(
            status,
            StatusCode::OK,
            "all 20 admitted requests should succeed"
        );
        let content_type = content_type.expect("content-type header");
        assert!(
            content_type
                .to_str()
                .expect("ASCII content-type")
                .starts_with("text/event-stream"),
            "unexpected content-type: {content_type:?}"
        );
        assert!(
            body.contains("data: [DONE]"),
            "stream should terminate with [DONE]"
        );
        for token_index in 0..3 {
            assert!(
                body.contains(&format!("tok{token_index} ")),
                "missing token {token_index} in body: {body}"
            );
        }
    }

    let stats = get_json(&client, &mock.url("/stats")).await;
    let max_observed = stats["max_observed"]
        .as_u64()
        .expect("max_observed should be a number");
    assert!(
        max_observed <= 4,
        "mock-backend observed {max_observed} concurrent streams, cap is 4"
    );
    assert_eq!(
        max_observed, 4,
        "all four slots should have been used during the burst"
    );

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["completed_total"], 20);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 20);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queue_overflow_returns_429_with_retry_after_immediately() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway(mock.addr, 1, 2).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Fill the single slot, then both wait-queue spots, one step at a time so
    // the setup does not depend on how concurrently spawned tasks are polled.
    let first = spawn_chat(&client, &url, 200, 4);
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 0
    })
    .await;

    let second = spawn_chat(&client, &url, 200, 4);
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 1
    })
    .await;

    let third = spawn_chat(&client, &url, 200, 4);
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 2
    })
    .await;

    let rejection_started = Instant::now();
    let response = client
        .post(&url)
        .json(&chat_body(200, 4))
        .send()
        .await
        .expect("overflow request should get a response");
    let rejection_elapsed = rejection_started.elapsed();
    let status = response.status();
    let retry_after = response.headers().get(RETRY_AFTER).cloned();
    let error_body: Value = response.json().await.expect("429 body should be JSON");

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let retry_after = retry_after.expect("429 must include Retry-After");
    let retry_after_seconds: u64 = retry_after
        .to_str()
        .expect("Retry-After should be ASCII")
        .parse()
        .expect("Retry-After should be delay-seconds");
    assert!(
        retry_after_seconds >= 1,
        "Retry-After should be a positive delay"
    );
    assert!(
        rejection_elapsed < Duration::from_millis(500),
        "rejection took {rejection_elapsed:?}; it must not wait for a slot (backend stream is ~800ms)"
    );
    assert_eq!(error_body["error"]["type"], "rate_limit_error");
    assert_eq!(error_body["error"]["code"], "queue_full");
    assert!(
        error_body["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "error body should contain a message: {error_body}"
    );

    let during = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(during["in_flight"], 1);
    assert_eq!(during["queued"], 2);
    assert_eq!(during["rejected_total"], 1);
    assert_eq!(during["completed_total"], 0);
    assert_eq!(outcome_sum(&during), 0);

    for handle in [first, second, third] {
        let (status, body) = handle.await.expect("admitted request task");
        assert_eq!(
            status,
            StatusCode::OK,
            "admitted requests should still finish"
        );
        assert!(body.contains("data: [DONE]"));
    }

    let after = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(after["in_flight"], 0);
    assert_eq!(after["queued"], 0);
    assert_eq!(after["rejected_total"], 1);
    assert_eq!(after["completed_total"], 3);
    assert_eq!(after["cancelled_total"], 0);
    assert_eq!(after["upstream_error_total"], 0);
    assert_eq!(after["timeout_total"], 0);
    assert_eq!(outcome_sum(&after), 3);

    let stats = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(stats["current"], 0);
    assert_eq!(stats["max_observed"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_disconnect_releases_slot_and_cancels_upstream_request() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway(mock.addr, 1, 1).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let response = client
        .post(&url)
        .json(&chat_body(100, 100))
        .send()
        .await
        .expect("streaming request should connect");
    assert_eq!(response.status(), StatusCode::OK);

    let mut stream = response.bytes_stream();
    let first_chunk = stream
        .next()
        .await
        .expect("stream should yield a first chunk")
        .expect("first chunk should be readable");
    assert!(
        String::from_utf8_lossy(&first_chunk).contains("tok0"),
        "unexpected first chunk: {:?}",
        String::from_utf8_lossy(&first_chunk)
    );

    let active = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(active["in_flight"], 1, "stream should hold the only slot");
    assert_eq!(active["queued"], 0);
    let mock_active = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(
        mock_active["current"], 1,
        "upstream stream should be active"
    );

    // Simulate the downstream client going away mid-stream. Dropping the
    // response stream closes its HTTP connection to the gateway.
    drop(stream);

    let released = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["queued"] == 0
    })
    .await;
    assert_eq!(
        released["completed_total"], 0,
        "a disconnected request must not be counted as completed"
    );
    assert_eq!(
        released["cancelled_total"], 1,
        "a disconnected request must be counted as cancelled"
    );
    assert_eq!(released["upstream_error_total"], 0);
    assert_eq!(released["timeout_total"], 0);
    assert_eq!(outcome_sum(&released), 1);

    let mock_cancelled = wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;
    assert_eq!(
        mock_cancelled["current"], 0,
        "gateway should have cancelled the upstream request"
    );
    assert_eq!(mock_cancelled["max_observed"], 1);

    // With MAX_CONCURRENT=1 and MAX_QUEUE=1, this request can finish promptly
    // only if the disconnected request's slot was actually returned.
    let fresh = tokio::time::timeout(Duration::from_secs(2), send_chat(&client, &url, 5, 2))
        .await
        .expect("fresh request should not wait for the cancelled 10s stream");
    assert_eq!(fresh.0, StatusCode::OK);
    assert!(fresh.1.contains("data: [DONE]"));

    let final_metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(final_metrics["in_flight"], 0);
    assert_eq!(final_metrics["queued"], 0);
    assert_eq!(final_metrics["rejected_total"], 0);
    assert_eq!(final_metrics["completed_total"], 1);
    assert_eq!(final_metrics["cancelled_total"], 1);
    assert_eq!(final_metrics["upstream_error_total"], 0);
    assert_eq!(final_metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&final_metrics), 2);

    let final_stats = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(final_stats["current"], 0);
    assert_eq!(final_stats["max_observed"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tokens_arrive_incrementally_instead_of_buffered_at_the_end() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway(mock.addr, 1, 2).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let started = Instant::now();
    let response = client
        .post(&url)
        .json(&chat_body(120, 5))
        .send()
        .await
        .expect("streaming request should connect");
    assert_eq!(response.status(), StatusCode::OK);

    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let mut token_arrivals: Vec<(Instant, String)> = Vec::new();
    let mut done_at: Option<Instant> = None;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.expect("SSE chunk should be readable");
        buffer.push_str(std::str::from_utf8(&bytes).expect("SSE should be UTF-8"));

        while let Some(event_end) = buffer.find("\n\n") {
            let event: String = buffer.drain(..event_end + 2).collect();
            let Some(data) = event.trim_end().strip_prefix("data: ") else {
                continue;
            };

            if data == "[DONE]" {
                done_at = Some(Instant::now());
                continue;
            }

            let chunk: Value = serde_json::from_str(data).expect("SSE data should be JSON");
            if let Some(content) = chunk["choices"][0]["delta"]["content"].as_str() {
                token_arrivals.push((Instant::now(), content.to_string()));
            }
        }
    }

    let done_at = done_at.expect("stream should end with data: [DONE]");
    let tokens: Vec<&str> = token_arrivals
        .iter()
        .map(|(_, content)| content.as_str())
        .collect();
    assert_eq!(tokens, ["tok0 ", "tok1 ", "tok2 ", "tok3 ", "tok4 "]);

    let first_at = token_arrivals.first().expect("at least one token").0;
    let last_at = token_arrivals.last().expect("at least one token").0;
    let spread = last_at.duration_since(first_at);
    let total = done_at.duration_since(started);

    // Five tokens with a 120ms delay should be spread over roughly 480ms. If
    // the gateway buffered the upstream response until EOF, every token would
    // be observed at nearly the same instant after the full stream completed.
    assert!(
        spread >= Duration::from_millis(300),
        "tokens arrived as a batch (first-to-last spread {spread:?}); total stream time {total:?}"
    );
    assert!(
        total >= Duration::from_millis(550),
        "mock-backend delays were not honored; total stream time {total:?}"
    );

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["completed_total"], 1);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queue_spot_is_released_as_soon_as_a_waiter_gets_a_slot() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway(mock.addr, 1, 1).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // First request takes the only slot.
    let first = spawn_chat(&client, &url, 150, 3);
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 0
    })
    .await;

    // Second request takes the only queue spot and waits for the slot.
    let second = spawn_chat(&client, &url, 300, 4);
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 1
    })
    .await;

    // Once the first finishes, the second is granted the slot and must leave
    // the wait queue even though its stream is still running.
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 0
    })
    .await;

    // A third request therefore finds a free queue spot instead of a 429. The
    // queued gauge reaching 1 while the second stream is still in flight proves
    // the queue spot was freed at admission, not at stream end.
    let third = spawn_chat(&client, &url, 5, 2);
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 1
    })
    .await;

    let third_result = tokio::time::timeout(Duration::from_secs(3), third)
        .await
        .expect("third request should finish after the second stream")
        .expect("third request task");
    assert_eq!(
        third_result.0,
        StatusCode::OK,
        "queue spot must be released when the waiter acquires a slot"
    );
    assert!(third_result.1.contains("data: [DONE]"));

    for (name, handle) in [("first", first), ("second", second)] {
        let (status, body) = handle.await.expect("admitted request task");
        assert_eq!(status, StatusCode::OK, "{name} request should succeed");
        assert!(body.contains("data: [DONE]"));
    }

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["completed_total"], 3);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn header_timeout_returns_504_releases_slot_and_cancels_upstream() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_timeouts(mock.addr, 1, 0, 60, 5_000).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let started = Instant::now();
    let response = client
        .post(&url)
        .json(&faulted_chat_body(1, 1, Some(500), None))
        .send()
        .await
        .expect("header timeout should return a response");
    let elapsed = started.elapsed();

    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    let body: Value = response.json().await.expect("504 body should be JSON");
    assert_eq!(body["error"]["type"], "timeout_error");
    assert_eq!(body["error"]["code"], "backend_timeout");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "error body should contain a message: {body}"
    );
    assert!(
        elapsed >= Duration::from_millis(40),
        "504 arrived after {elapsed:?}, before the 60ms header timeout"
    );
    assert!(
        elapsed < Duration::from_millis(400),
        "504 took {elapsed:?}; it must fire at the header timeout, not wait for the 500ms backend delay"
    );

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["timeout_total"] == 1
    })
    .await;
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["completed_total"], 0);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 1);
    assert_eq!(outcome_sum(&metrics), 1);

    // The timed-out upstream request must be cancelled rather than left
    // sleeping in the mock for the full header delay.
    let cancelled_at = Instant::now();
    let stats = wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;
    assert_eq!(stats["current"], 0);
    assert!(
        cancelled_at.elapsed() < Duration::from_millis(300),
        "mock still held the timed-out request after {:?}; upstream was not cancelled promptly",
        cancelled_at.elapsed()
    );

    // The single slot must be reusable immediately (MAX_QUEUE=0 would reject
    // otherwise).
    let (status, body) =
        tokio::time::timeout(Duration::from_secs(2), send_chat(&client, &url, 1, 2))
            .await
            .expect("fresh request should not wait for the timed-out request");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let final_metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(final_metrics["in_flight"], 0);
    assert_eq!(final_metrics["completed_total"], 1);
    assert_eq!(final_metrics["timeout_total"], 1);
    assert_eq!(outcome_sum(&final_metrics), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_timeout_ends_stream_with_error_and_releases_slot() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_timeouts(mock.addr, 1, 0, 5_000, 60).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let response = client
        .post(&url)
        .json(&faulted_chat_body(1, 5, None, Some(1)))
        .send()
        .await
        .expect("headers should arrive before the idle timeout");
    assert_eq!(response.status(), StatusCode::OK);

    let started = Instant::now();
    let (text, stream_error) = drain_until_error(response).await;
    let elapsed = started.elapsed();

    assert!(
        text.contains("tok0"),
        "first token should be forwarded before the stall: {text:?}"
    );
    assert!(
        stream_error.is_some(),
        "an idle upstream must end the stream with an error, not a clean EOF: {text:?}"
    );
    assert!(
        !text.contains("data: [DONE]"),
        "stalled stream must not look completed: {text:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(40),
        "stream errored after {elapsed:?}, before the 60ms idle timeout"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "idle timeout took {elapsed:?}; it should fire shortly after the 60ms idle window"
    );

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["timeout_total"] == 1
    })
    .await;
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["completed_total"], 0);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 1);
    assert_eq!(outcome_sum(&metrics), 1);

    let stats = wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;
    assert_eq!(
        stats["current"], 0,
        "gateway should have cancelled the stalled upstream stream"
    );

    // The slot must be reusable after the idle timeout.
    let (status, body) =
        tokio::time::timeout(Duration::from_secs(2), send_chat(&client, &url, 1, 2))
            .await
            .expect("fresh request should not wait for the stalled stream");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let final_metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(final_metrics["in_flight"], 0);
    assert_eq!(final_metrics["completed_total"], 1);
    assert_eq!(final_metrics["timeout_total"], 1);
    assert_eq!(outcome_sum(&final_metrics), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disconnect_while_queued_frees_queue_spot_without_slot_release() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway(mock.addr, 1, 1).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Hold the only slot for roughly 2 seconds.
    let first = spawn_chat(&client, &url, 200, 10);
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 0
    })
    .await;

    // Fill the only queue spot, then abort the client while it is waiting.
    let queued = spawn_chat(&client, &url, 10, 2);
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 1
    })
    .await;

    let aborted_at = Instant::now();
    queued.abort();
    assert!(
        queued
            .await
            .expect_err("task should be cancelled")
            .is_cancelled(),
        "queued client task should have been cancelled"
    );

    // The queued gauge must drop promptly while the first stream still holds
    // the slot, proving the queued handler was cancelled rather than waiting
    // for a slot.
    let freed = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 0
    })
    .await;
    assert!(
        aborted_at.elapsed() < Duration::from_millis(500),
        "queued request took {:?} to be removed after its client disconnected",
        aborted_at.elapsed()
    );
    assert_eq!(
        outcome_sum(&freed),
        0,
        "a queued request never held a slot and must not count as a slot release"
    );

    // A new request can take the freed queue spot and completes once the first
    // stream releases the slot.
    let replacement = spawn_chat(&client, &url, 5, 2);
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 1
    })
    .await;

    let (first_status, first_body) = first.await.expect("first request task");
    assert_eq!(first_status, StatusCode::OK);
    assert!(first_body.contains("data: [DONE]"));

    let (replacement_status, replacement_body) =
        replacement.await.expect("replacement request task");
    assert_eq!(replacement_status, StatusCode::OK);
    assert!(replacement_body.contains("data: [DONE]"));

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["completed_total"], 2);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mixed_outcomes_partition_slot_releases() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_timeouts(mock.addr, 1, 1, 60, 150).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // 1. Normal success -> completed_total.
    let (status, body) = send_chat(&client, &url, 1, 2).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    // 2. Client disconnect mid-stream -> cancelled_total. Tokens arrive every
    // 20ms, well inside the 150ms idle timeout.
    let response = client
        .post(&url)
        .json(&chat_body(20, 100))
        .send()
        .await
        .expect("streaming request should connect");
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.bytes_stream();
    let first_chunk = stream
        .next()
        .await
        .expect("stream should yield a first chunk")
        .expect("first chunk should be readable");
    assert!(String::from_utf8_lossy(&first_chunk).contains("tok0"));
    drop(stream);
    let after_disconnect = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["cancelled_total"] == 1
    })
    .await;
    assert_eq!(after_disconnect["completed_total"], 1);
    wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;

    // 3. Header timeout -> timeout_total.
    let response = client
        .post(&url)
        .json(&faulted_chat_body(1, 1, Some(500), None))
        .send()
        .await
        .expect("header timeout should return a response");
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    let error: Value = response.json().await.expect("504 body should be JSON");
    assert_eq!(error["error"]["code"], "backend_timeout");
    let after_header_timeout = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["timeout_total"] == 1
    })
    .await;
    assert_eq!(after_header_timeout["cancelled_total"], 1);
    wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;

    // 4. Idle timeout -> timeout_total.
    let response = client
        .post(&url)
        .json(&faulted_chat_body(1, 5, None, Some(1)))
        .send()
        .await
        .expect("headers should arrive before the idle timeout");
    assert_eq!(response.status(), StatusCode::OK);
    let (_text, stream_error) = drain_until_error(response).await;
    assert!(stream_error.is_some(), "stalled stream should error");
    let after_idle_timeout = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["timeout_total"] == 2
    })
    .await;
    assert_eq!(after_idle_timeout["completed_total"], 1);
    assert_eq!(after_idle_timeout["cancelled_total"], 1);
    wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;

    // 5. Another success -> completed_total, confirming the slot is healthy.
    let (status, body) = send_chat(&client, &url, 1, 2).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 2
            && metrics["cancelled_total"] == 1
            && metrics["timeout_total"] == 2
    })
    .await;
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["completed_total"], 2);
    assert_eq!(metrics["cancelled_total"], 1);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 2);
    assert_eq!(
        outcome_sum(&metrics),
        5,
        "five admitted requests (2 success, 1 disconnect, 2 timeouts) must map to exactly five slot releases"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failing_upstream_returns_502_and_counts_upstream_error() {
    let backend = spawn_closing_backend().await;
    let gateway = spawn_gateway_with_timeouts(backend.addr, 1, 0, 2_000, 2_000).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let response = client
        .post(&url)
        .json(&chat_body(1, 1))
        .send()
        .await
        .expect("502 response should be returned");
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body: Value = response.json().await.expect("502 body should be JSON");
    assert_eq!(body["error"]["type"], "upstream_error");
    assert_eq!(body["error"]["code"], "backend_unavailable");

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["upstream_error_total"] == 1
    })
    .await;
    assert_eq!(metrics["completed_total"], 0);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 1);

    // The failed slot was released, so a second attempt also returns 502
    // promptly instead of waiting behind a leaked permit.
    let response = tokio::time::timeout(
        Duration::from_secs(2),
        client.post(&url).json(&chat_body(1, 1)).send(),
    )
    .await
    .expect("second request should not wait for a leaked slot")
    .expect("second 502 response should be returned");
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["upstream_error_total"] == 2
    })
    .await;
    assert_eq!(metrics["completed_total"], 0);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn token_budget_bounds_concurrency_before_slots() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 10,
            max_queue: 20,
            token_budget: 1000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Each request reserves exactly 400 tokens. With TOKEN_BUDGET=1000 only
    // two fit at once, even though MAX_CONCURRENT=10 leaves eight slots free.
    let requests = (0..6).map(|_| {
        let client = client.clone();
        let url = url.clone();
        async move { send_body(&client, &url, &reservation_400_body(80, 3)).await }
    });
    let results = join_all(requests).await;
    for (status, body) in results {
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("data: [DONE]"));
    }

    let stats = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(
        stats["max_observed"], 2,
        "token budget should bound backend concurrency to 2, not the 10 slots: {stats}"
    );
    assert_eq!(stats["current"], 0);

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["completed_total"], 6);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["usage_missing_total"], 0);
    assert_eq!(outcome_sum(&metrics), 6);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reservation_over_budget_returns_413_quickly_without_taking_permits() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 2,
            token_budget: 500,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // 4000 chars -> 1000 prompt tokens + 4 overhead + default 1024 output cap
    // = 2028 > 500.
    let body = chat_body_with_content(&"x".repeat(4000), None, 1, 2);
    let started = Instant::now();
    let response = tokio::time::timeout(
        Duration::from_millis(500),
        client.post(&url).json(&body).send(),
    )
    .await
    .expect("oversize rejection must not wait for capacity")
    .expect("oversize request should get a response");
    let elapsed = started.elapsed();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let error: Value = response.json().await.expect("413 body should be JSON");
    assert_eq!(error["error"]["type"], "invalid_request_error");
    assert_eq!(error["error"]["code"], "request_too_large");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "error body should contain a message: {error}"
    );
    assert!(elapsed < Duration::from_millis(500));

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["oversize_rejected_total"], 1);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 500);
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["completed_total"], 0);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 0);
    assert_eq!(metrics["prompt_estimate_error_count"], 0);
    assert_eq!(metrics["prompt_estimate_error_sum"], 0);
    assert_eq!(metrics["prompt_estimate_error_abs_sum"], 0);
    assert_eq!(metrics["reservation_waste_total"], 0);
    assert_eq!(metrics["usage_missing_total"], 0);

    let stats = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(stats["current"], 0);
    assert_eq!(
        stats["max_observed"], 0,
        "a rejected oversize request must never reach the backend"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mixed_run_restores_token_budget_and_reservation_gauges() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 4,
            max_queue: 4,
            token_budget: 1000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Success with a 400-token reservation.
    let (status, body) = send_body(&client, &url, &reservation_400_body(1, 2)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    // Success with a 224-token reservation: 80 chars -> 20 + 4 = 24 prompt
    // tokens, max_tokens=200 -> output cap 200.
    let second = chat_body_with_content(&"y".repeat(80), Some(200), 1, 3);
    let (status, body) = send_body(&client, &url, &second).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    // Oversize: 4000 chars -> 1000 + 4 + default 1024 = 2028 > 1000.
    let oversize = chat_body_with_content(&"z".repeat(4000), None, 1, 1);
    let (status, body) = send_body(&client, &url, &oversize).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let error: Value = serde_json::from_str(&body).expect("413 body should be JSON");
    assert_eq!(error["error"]["code"], "request_too_large");

    // Invalid request (400) must not consume or leak capacity.
    let (status, _) = send_body(&client, &url, &json!({"model": "mock-model"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Mid-stream disconnect must return the 400 reserved tokens.
    let response = client
        .post(&url)
        .json(&reservation_400_body(20, 100))
        .send()
        .await
        .expect("streaming request should connect");
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.bytes_stream();
    let first_chunk = stream
        .next()
        .await
        .expect("stream should yield a first chunk")
        .expect("first chunk should be readable");
    assert!(String::from_utf8_lossy(&first_chunk).contains("tok0"));
    let held = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(held["tokens_reserved"], 400);
    assert_eq!(held["tokens_available"], 600);
    drop(stream);

    let settled = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["tokens_reserved"] == 0
            && metrics["tokens_available"] == 1000
            && metrics["in_flight"] == 0
            && metrics["queued"] == 0
    })
    .await;
    assert_eq!(settled["completed_total"], 2);
    assert_eq!(settled["cancelled_total"], 1);
    assert_eq!(settled["rejected_total"], 0);
    assert_eq!(settled["oversize_rejected_total"], 1);
    assert_eq!(outcome_sum(&settled), 3);

    // The full budget is usable again.
    let (status, body) = send_body(&client, &url, &reservation_400_body(1, 2)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    let final_metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(final_metrics["tokens_reserved"], 0);
    assert_eq!(final_metrics["tokens_available"], 1000);
    assert_eq!(final_metrics["in_flight"], 0);
    assert_eq!(final_metrics["queued"], 0);
    assert_eq!(final_metrics["completed_total"], 3);
    assert_eq!(outcome_sum(&final_metrics), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disconnect_mid_stream_and_while_waiting_for_tokens_release_everything() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 2,
            token_budget: 600,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // First stream holds 400 of the 600-token budget for roughly 10 seconds.
    let response = client
        .post(&url)
        .json(&reservation_400_body(100, 100))
        .send()
        .await
        .expect("streaming request should connect");
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.bytes_stream();
    let first_chunk = stream
        .next()
        .await
        .expect("stream should yield a first chunk")
        .expect("first chunk should be readable");
    assert!(String::from_utf8_lossy(&first_chunk).contains("tok0"));

    let active = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(active["in_flight"], 1);
    assert_eq!(active["queued"], 0);
    assert_eq!(active["tokens_reserved"], 400);
    assert_eq!(active["tokens_available"], 200);

    // Second request joins the wait queue and must wait for tokens: 400
    // requested, only 200 available.
    let waiting = {
        let client = client.clone();
        let url = url.clone();
        tokio::spawn(async move { send_body(&client, &url, &reservation_400_body(1, 2)).await })
    };
    wait_for_metrics(&client, &gateway, |metrics| metrics["queued"] == 1).await;
    // Give the waiter a moment to settle in the queue; it must stay waiting
    // rather than being admitted while tokens are unavailable.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let blocked = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(
        blocked["in_flight"], 1,
        "a request waiting for tokens is not admitted and must not count in in_flight"
    );
    assert_eq!(blocked["queued"], 1);
    assert_eq!(blocked["tokens_reserved"], 400);
    assert_eq!(blocked["tokens_available"], 200);
    assert_eq!(outcome_sum(&blocked), 0);
    let mock_active = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(
        mock_active["current"], 1,
        "a request waiting for tokens must not reach the backend"
    );

    // Disconnect the client waiting for tokens. It never became admitted, so
    // it must be removed from the wait queue with no slot outcome and leave
    // in_flight unchanged.
    waiting.abort();
    match waiting.await {
        Err(error) => assert!(error.is_cancelled(), "waiter task should be cancelled"),
        Ok(_) => panic!("waiter task should have been cancelled"),
    }
    let after_wait_cancel =
        wait_for_metrics(&client, &gateway, |metrics| metrics["queued"] == 0).await;
    assert_eq!(
        after_wait_cancel["in_flight"], 1,
        "token-waiter disconnect must leave in_flight unchanged"
    );
    assert_eq!(after_wait_cancel["queued"], 0);
    assert_eq!(after_wait_cancel["tokens_reserved"], 400);
    assert_eq!(after_wait_cancel["tokens_available"], 200);
    assert_eq!(after_wait_cancel["rejected_total"], 0);
    assert_eq!(after_wait_cancel["queue_timeout_total"], 0);
    assert_eq!(after_wait_cancel["completed_total"], 0);
    assert_eq!(
        after_wait_cancel["cancelled_total"], 0,
        "a request cancelled before admission records no slot outcome"
    );
    assert_eq!(after_wait_cancel["upstream_error_total"], 0);
    assert_eq!(after_wait_cancel["timeout_total"], 0);
    assert_eq!(outcome_sum(&after_wait_cancel), 0);
    assert_eq!(after_wait_cancel["usage_missing_total"], 0);
    assert_eq!(after_wait_cancel["prompt_estimate_error_count"], 0);

    // The cancelled waiter's queue spot was returned: a 200-token request can
    // be admitted on the second slot while the first stream still holds the
    // other slot and 400 tokens.
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &reservation_200_body(1, 2)),
    )
    .await
    .expect("200-token request should be admitted after the cancelled waiter left the queue");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    let after_small = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 1 && metrics["queued"] == 0
    })
    .await;
    assert_eq!(
        after_small["in_flight"], 1,
        "only the first stream remains admitted"
    );
    assert_eq!(after_small["tokens_reserved"], 400);
    assert_eq!(after_small["tokens_available"], 200);
    assert_eq!(after_small["cancelled_total"], 0);
    assert_eq!(outcome_sum(&after_small), 1);
    assert_eq!(after_small["usage_missing_total"], 0);
    assert_eq!(after_small["prompt_estimate_error_count"], 1);
    let mock_after_small = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(
        mock_after_small["max_observed"], 2,
        "a request admitted after the cancelled token waiter must run concurrently with the holder"
    );

    // Disconnect the admitted stream mid-stream. Its slot and 400-token
    // reservation must return and it counts as cancelled.
    drop(stream);
    let after_stream_cancel = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0
            && metrics["queued"] == 0
            && metrics["tokens_reserved"] == 0
            && metrics["tokens_available"] == 600
            && metrics["cancelled_total"] == 1
    })
    .await;
    assert_eq!(after_stream_cancel["completed_total"], 1);
    assert_eq!(outcome_sum(&after_stream_cancel), 2);
    assert_eq!(after_stream_cancel["usage_missing_total"], 0);
    assert_eq!(after_stream_cancel["prompt_estimate_error_count"], 1);
    let mock_settled = wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;
    assert_eq!(mock_settled["current"], 0);
    assert_eq!(mock_settled["max_observed"], 2);

    // Full budget and a slot are available again.
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &reservation_400_body(1, 2)),
    )
    .await
    .expect("fresh request should not wait for cancelled capacity");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let final_metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(final_metrics["tokens_reserved"], 0);
    assert_eq!(final_metrics["tokens_available"], 600);
    assert_eq!(final_metrics["in_flight"], 0);
    assert_eq!(final_metrics["queued"], 0);
    assert_eq!(final_metrics["completed_total"], 2);
    assert_eq!(final_metrics["cancelled_total"], 1);
    assert_eq!(final_metrics["prompt_estimate_error_count"], 2);
    assert_eq!(final_metrics["usage_missing_total"], 0);
    assert_eq!(outcome_sum(&final_metrics), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn waste_and_estimate_error_metrics_match_mock_usage() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 4,
            max_queue: 4,
            token_budget: 3000,
            allow_approx_tokenizer: true,
            per_message_overhead: 4,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Request 1: "hello world" (11 chars -> ceil(11/4)=3, +4 = 7 estimated).
    // No max_tokens -> default output cap 1024 -> reservation 1031.
    // Mock usage: prompt=2 words, completion=4 -> waste 1031-6=1025; error 7-2=5.
    let (status, body) = send_body(
        &client,
        &url,
        &chat_body_with_content("hello world", None, 1, 4),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    // Request 2: "one two three four" (18 chars -> ceil(18/4)=5, +4 = 9).
    // max_tokens=10 -> reservation 19.
    // Mock usage: prompt=4, completion=3 -> waste 19-7=12; error 9-4=5.
    let (status, body) = send_body(
        &client,
        &url,
        &chat_body_with_content("one two three four", Some(10), 1, 3),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    // Request 3: "a b c d e f" (11 chars -> 3, +4 = 7 estimated).
    // max_tokens=5000 clamps to MAX_OUTPUT_TOKENS=2048 -> reservation 2055.
    // Mock usage: prompt=6, completion=2 -> waste 2055-8=2047; error 7-6=1.
    let (status, body) = send_body(
        &client,
        &url,
        &chat_body_with_content("a b c d e f", Some(5000), 1, 2),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    // Request 4: twenty one-letter words (39 chars -> ceil(39/4)=10, +4 = 14).
    // max_tokens=20 -> reservation 34.
    // Mock usage: prompt=20, completion=1 -> waste 34-21=13; error 14-20=-6.
    let twenty_words = "a b c d e f g h i j k l m n o p q r s t";
    let (status, body) = send_body(
        &client,
        &url,
        &chat_body_with_content(twenty_words, Some(20), 1, 1),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["completed_total"], 4);
    assert_eq!(metrics["usage_missing_total"], 0);
    assert_eq!(metrics["prompt_estimate_error_count"], 4);
    // 5 + 5 + 1 + (-6) = 5
    assert_eq!(metrics["prompt_estimate_error_sum"], 5);
    // 5 + 5 + 1 + 6 = 17
    assert_eq!(metrics["prompt_estimate_error_abs_sum"], 17);
    // 1025 + 12 + 2047 + 13 = 3097
    assert_eq!(metrics["reservation_waste_total"], 3097);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 3000);
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completed_response_without_usage_counts_usage_missing() {
    let backend = spawn_usage_less_backend().await;
    let gateway = spawn_gateway_with_settings(
        backend.addr,
        GatewaySettings {
            max_concurrent: 1,
            max_queue: 0,
            // Default output cap is 1024, so the reservation is above 1000.
            token_budget: 2000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let (status, body) = send_body(&client, &url, &chat_body(1, 1)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("hi "),
        "content chunk should be forwarded: {body}"
    );
    assert!(
        body.contains("data: {not-json}"),
        "malformed data should pass through untouched: {body}"
    );
    assert!(
        body.contains("data: [DONE]"),
        "malformed data must not break the stream: {body}"
    );

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["completed_total"], 1);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["usage_missing_total"], 1);
    assert_eq!(metrics["prompt_estimate_error_count"], 0);
    assert_eq!(metrics["prompt_estimate_error_sum"], 0);
    assert_eq!(metrics["prompt_estimate_error_abs_sum"], 0);
    assert_eq!(metrics["reservation_waste_total"], 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 2000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn body_too_large_returns_413_before_admission() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_body_bytes: 256,
            // Default output cap is 1024, so the reservation is above 1000.
            token_budget: 2000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Small valid body fits under 256 bytes.
    let small = chat_body_with_content("hi", None, 1, 1);
    let serialized = serde_json::to_vec(&small).expect("serialize small body");
    assert!(
        serialized.len() <= 256,
        "test setup: small body is {} bytes",
        serialized.len()
    );

    // Oversized valid JSON body.
    let large = chat_body_with_content(&"x".repeat(500), None, 1, 1);
    let response = client
        .post(&url)
        .json(&large)
        .send()
        .await
        .expect("oversized request should get a response");
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let error: Value = response.json().await.expect("413 body should be JSON");
    assert_eq!(error["error"]["type"], "invalid_request_error");
    assert_eq!(error["error"]["code"], "body_too_large");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "error body should contain a message: {error}"
    );

    let rejected = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(rejected["oversize_rejected_total"], 1);
    assert_eq!(rejected["in_flight"], 0);
    assert_eq!(rejected["queued"], 0);
    assert_eq!(rejected["rejected_total"], 0);
    assert_eq!(outcome_sum(&rejected), 0);
    assert_eq!(rejected["tokens_reserved"], 0);
    assert_eq!(rejected["tokens_available"], 2000);
    assert_eq!(rejected["usage_missing_total"], 0);
    let stats = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(
        stats["max_observed"], 0,
        "an oversized body must not reach the backend"
    );

    // A body within the limit still succeeds.
    let response = client
        .post(&url)
        .body(serialized)
        .header("content-type", "application/json")
        .send()
        .await
        .expect("small request should get a response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.expect("response body");
    assert!(body.contains("data: [DONE]"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_json_and_invalid_requests_return_400_without_taking_permits() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            token_budget: 1000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Malformed JSON.
    let response = client
        .post(&url)
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .expect("invalid JSON request should get a response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let error: Value = response.json().await.expect("400 body should be JSON");
    assert_eq!(error["error"]["type"], "invalid_request_error");
    assert_eq!(error["error"]["code"], "invalid_request");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "error body should contain a message: {error}"
    );

    // Valid JSON but missing/invalid messages or invalid max_tokens.
    let invalid_bodies = [
        json!({"model": "mock-model", "stream": true}),
        json!({"model": "mock-model", "messages": "not-an-array"}),
        json!({"model": "mock-model", "messages": [{"role": "user"}]}),
        json!({"model": "mock-model", "messages": [{"role": "user", "content": null}]}),
        json!({
            "model": "mock-model",
            "messages": [{"role": "user", "content": [{"type": "text"}]}]
        }),
        json!({
            "model": "mock-model",
            "messages": [{"role": "assistant", "content": null, "tool_calls": "not-an-array"}]
        }),
        json!({
            "model": "mock-model",
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": 0
        }),
        json!({
            "model": "mock-model",
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": -5
        }),
        json!({
            "model": "mock-model",
            "messages": [{"role": "user", "content": "hi"}],
            "max_completion_tokens": 0
        }),
        json!({
            "model": "mock-model",
            "messages": [{"role": "user", "content": "hi"}],
            "max_completion_tokens": -5
        }),
        json!({
            "model": "mock-model",
            "messages": [{"role": "user", "content": "hi"}],
            "max_completion_tokens": "many"
        }),
    ];
    for body in invalid_bodies {
        let response = client
            .post(&url)
            .json(&body)
            .send()
            .await
            .expect("invalid request should get a response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "body: {body}");
        let error: Value = response.json().await.expect("400 body should be JSON");
        assert_eq!(
            error["error"]["type"], "invalid_request_error",
            "body: {body}"
        );
        assert_eq!(error["error"]["code"], "invalid_request", "body: {body}");
    }

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["oversize_rejected_total"], 0);
    assert_eq!(outcome_sum(&metrics), 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
    assert_eq!(metrics["prompt_estimate_error_count"], 0);
    assert_eq!(metrics["usage_missing_total"], 0);
    let stats = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(stats["max_observed"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slot_only_mode_behaves_like_stage_1_5() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 10,
            token_budget: 0,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Each reservation is 2028 tokens (4000 chars -> 1000 + 4 overhead +
    // default output cap 1024), which would exceed any small budget; with
    // TOKEN_BUDGET=0 it is ignored and only the two slots limit admission.
    let large_body = chat_body_with_content(&"x".repeat(4000), None, 60, 3);
    let requests = (0..5).map(|_| {
        let client = client.clone();
        let url = url.clone();
        let body = large_body.clone();
        async move { send_body(&client, &url, &body).await }
    });
    let results = join_all(requests).await;
    for (status, body) in results {
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("data: [DONE]"));
    }

    let stats = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(
        stats["max_observed"], 2,
        "slot-only mode must be bounded by MAX_CONCURRENT=2: {stats}"
    );
    assert_eq!(stats["current"], 0);

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["completed_total"], 5);
    assert_eq!(metrics["oversize_rejected_total"], 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 0);
    assert_eq!(metrics["usage_missing_total"], 0);
    assert_eq!(metrics["prompt_estimate_error_count"], 5);
    assert_eq!(outcome_sum(&metrics), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forwarded_max_tokens_enforces_reservation_cap_and_default() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 4,
            max_queue: 4,
            token_budget: 1000,
            allow_approx_tokenizer: true,
            default_max_output_tokens: 6,
            max_output_tokens: 8,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // max_tokens far above MAX_OUTPUT_TOKENS=8: the forwarded cap is clamped
    // to 8, so the mock (which uses forwarded max_tokens when token_count is
    // absent) emits at most 8 tokens.
    let (status, body) = send_body(
        &client,
        &url,
        &cap_probe_body("hello world", Some(100_000), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    assert_eq!(
        emitted_token_count(&body),
        8,
        "mock must not emit more than the clamped MAX_OUTPUT_TOKENS cap: {body}"
    );
    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["usage_missing_total"], 0);
    // Estimated prompt: "hello world" = ceil(11/4)=3 + 4 overhead = 7.
    // Reservation = 7 + 8 = 15. Actual usage = 2 prompt + 8 completion = 10.
    // Waste = 15 - 10 = 5 >= 0 because the backend could not exceed the cap.
    assert_eq!(metrics["reservation_waste_total"], 5);
    assert!(
        metrics["reservation_waste_total"]
            .as_i64()
            .is_some_and(|waste| waste >= 0),
        "reservation waste must be non-negative when the cap is enforced: {metrics}"
    );

    // No max_tokens: the forwarded cap is DEFAULT_MAX_OUTPUT_TOKENS=6.
    let (status, body) = send_body(&client, &url, &cap_probe_body("hello world", None, None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    assert_eq!(
        emitted_token_count(&body),
        6,
        "mock must not emit more than DEFAULT_MAX_OUTPUT_TOKENS: {body}"
    );
    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 2 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["usage_missing_total"], 0);
    // Reservation = 7 + 6 = 13; actual = 2 + 6 = 8; waste = 5; cumulative 10.
    assert_eq!(metrics["reservation_waste_total"], 10);
    assert!(metrics["reservation_waste_total"]
        .as_i64()
        .is_some_and(|waste| waste >= 0));
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
    assert_eq!(metrics["queued"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn max_completion_tokens_only_is_treated_as_output_cap() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 4,
            max_queue: 4,
            token_budget: 1000,
            allow_approx_tokenizer: true,
            default_max_output_tokens: 6,
            max_output_tokens: 8,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Within the cap: max_completion_tokens=4 becomes forwarded max_tokens=4.
    let (status, body) =
        send_body(&client, &url, &cap_probe_body("hello world", None, Some(4))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    assert_eq!(emitted_token_count(&body), 4);
    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["usage_missing_total"], 0);
    // Reservation = 7 + 4 = 11; actual = 2 + 4 = 6; waste = 5.
    assert_eq!(metrics["reservation_waste_total"], 5);

    // Above the cap: same clamping as max_tokens, forwarded cap is 8.
    let (status, body) = send_body(
        &client,
        &url,
        &cap_probe_body("hello world", None, Some(100_000)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    assert_eq!(emitted_token_count(&body), 8);
    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 2 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["usage_missing_total"], 0);
    // Reservation = 7 + 8 = 15; actual = 2 + 8 = 10; waste = 5; cumulative 10.
    assert_eq!(metrics["reservation_waste_total"], 10);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forwarded_body_always_sets_clamped_max_tokens_and_drops_max_completion_tokens() {
    let (backend, captured) = spawn_capturing_backend().await;
    let gateway = spawn_gateway_with_settings(
        backend.addr,
        GatewaySettings {
            max_concurrent: 4,
            max_queue: 4,
            default_max_output_tokens: 6,
            max_output_tokens: 8,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // max_completion_tokens only, above cap -> max_tokens=8.
    let (status, _) = send_body(
        &client,
        &url,
        &cap_probe_body("hello world", None, Some(100_000)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // max_completion_tokens only, within cap -> max_tokens=4.
    let (status, _) = send_body(&client, &url, &cap_probe_body("hello world", None, Some(4))).await;
    assert_eq!(status, StatusCode::OK);
    // max_tokens above cap -> max_tokens=8.
    let (status, _) = send_body(
        &client,
        &url,
        &cap_probe_body("hello world", Some(100_000), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Neither field -> default_max_output_tokens=6.
    let (status, _) = send_body(&client, &url, &cap_probe_body("hello world", None, None)).await;
    assert_eq!(status, StatusCode::OK);
    // Both fields -> max_tokens wins and max_completion_tokens is removed.
    let (status, _) = send_body(
        &client,
        &url,
        &cap_probe_body("hello world", Some(4), Some(7)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let captured = captured.lock().expect("capture lock");
    assert_eq!(captured.len(), 5);
    let max_tokens: Vec<u64> = captured
        .iter()
        .map(|body| {
            body["max_tokens"]
                .as_u64()
                .expect("forwarded max_tokens must be a positive integer")
        })
        .collect();
    assert_eq!(max_tokens, [8, 4, 8, 6, 4]);
    for body in captured.iter() {
        assert!(
            body.get("max_completion_tokens").is_none(),
            "max_completion_tokens must be removed from the forwarded body: {body}"
        );
        assert_eq!(body["stream_options"]["include_usage"], true);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queue_wait_timeout_returns_503_with_retry_after_and_no_outcome() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 1,
            token_budget: 600,
            allow_approx_tokenizer: true,
            queue_wait_timeout_ms: 60,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Holder: 400 tokens reserved, streaming for roughly 10 seconds.
    let response = client
        .post(&url)
        .json(&reservation_400_body(100, 100))
        .send()
        .await
        .expect("streaming request should connect");
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.bytes_stream();
    let first_chunk = stream
        .next()
        .await
        .expect("stream should yield a first chunk")
        .expect("first chunk should be readable");
    assert!(String::from_utf8_lossy(&first_chunk).contains("tok0"));

    let active = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(active["in_flight"], 1);
    assert_eq!(active["tokens_reserved"], 400);
    assert_eq!(active["tokens_available"], 200);

    // Second request queues for tokens (a queue spot, not a slot), but needs
    // 400 tokens while only 200 are available. It must time out.
    let started = Instant::now();
    let response = client
        .post(&url)
        .json(&reservation_400_body(1, 2))
        .send()
        .await
        .expect("timed-out request should get a response");
    let elapsed = started.elapsed();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .cloned()
        .expect("503 must include Retry-After");
    let retry_after_seconds: u64 = retry_after
        .to_str()
        .expect("Retry-After should be ASCII")
        .parse()
        .expect("Retry-After should be delay-seconds");
    assert!(
        retry_after_seconds >= 1,
        "Retry-After should be a positive delay"
    );
    let error: Value = response.json().await.expect("503 body should be JSON");
    assert_eq!(error["error"]["type"], "timeout_error");
    assert_eq!(error["error"]["code"], "queue_wait_timeout");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "error body should contain a message: {error}"
    );
    assert!(
        elapsed >= Duration::from_millis(30),
        "503 arrived after {elapsed:?}, before the 60ms queue wait timeout"
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "503 took {elapsed:?}; it must fire at the queue wait timeout, not wait for the holder stream"
    );

    let timed_out = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["queue_timeout_total"] == 1 && metrics["queued"] == 0
    })
    .await;
    assert_eq!(timed_out["in_flight"], 1);
    assert_eq!(timed_out["queued"], 0);
    assert_eq!(timed_out["tokens_reserved"], 400);
    assert_eq!(timed_out["tokens_available"], 200);
    assert_eq!(timed_out["rejected_total"], 0);
    assert_eq!(timed_out["queue_timeout_total"], 1);
    assert_eq!(timed_out["completed_total"], 0);
    assert_eq!(timed_out["cancelled_total"], 0);
    assert_eq!(timed_out["upstream_error_total"], 0);
    assert_eq!(timed_out["timeout_total"], 0);
    assert_eq!(outcome_sum(&timed_out), 0);
    assert_eq!(timed_out["usage_missing_total"], 0);

    // The timed-out waiter was removed from the scheduler queue: a 200-token
    // request can be admitted immediately on the second slot while the holder
    // keeps streaming.
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &reservation_200_body(1, 2)),
    )
    .await
    .expect("capacity should be reusable after the queue wait timeout");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    let after_reuse = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 1
    })
    .await;
    assert_eq!(after_reuse["tokens_reserved"], 400);
    assert_eq!(after_reuse["tokens_available"], 200);
    assert_eq!(after_reuse["queue_timeout_total"], 1);
    assert_eq!(after_reuse["cancelled_total"], 0);
    assert_eq!(outcome_sum(&after_reuse), 1);

    // End the holder stream and verify the full budget is reusable.
    drop(stream);
    let after_holder = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0
            && metrics["tokens_reserved"] == 0
            && metrics["cancelled_total"] == 1
    })
    .await;
    assert_eq!(after_holder["tokens_available"], 600);
    assert_eq!(after_holder["queue_timeout_total"], 1);
    assert_eq!(outcome_sum(&after_holder), 2);
    wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;

    let (status, body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &reservation_400_body(1, 2)),
    )
    .await
    .expect("fresh request should not wait for timed-out capacity");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let final_metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(final_metrics["queue_timeout_total"], 1);
    assert_eq!(final_metrics["in_flight"], 0);
    assert_eq!(final_metrics["queued"], 0);
    assert_eq!(final_metrics["tokens_reserved"], 0);
    assert_eq!(final_metrics["tokens_available"], 600);
    assert_eq!(final_metrics["completed_total"], 2);
    assert_eq!(final_metrics["cancelled_total"], 1);
    assert_eq!(final_metrics["rejected_total"], 0);
    assert_eq!(outcome_sum(&final_metrics), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upstream_500_status_is_passed_through_and_counted_as_upstream_error() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 1,
            max_queue: 0,
            // Default output cap is 1024, so the reservation is above 1000.
            token_budget: 2000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let mut body = chat_body(0, 2);
    body["status_code"] = json!(500);
    let (status, response_body) = send_body(&client, &url, &body).await;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "gateway must pass the upstream 500 status through"
    );
    assert!(
        response_body.contains("tok0"),
        "error response body must be streamed through unchanged: {response_body}"
    );
    assert!(
        response_body.contains("data: [DONE]"),
        "error response body must be streamed through unchanged: {response_body}"
    );
    assert_eq!(emitted_token_count(&response_body), 2);

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["upstream_error_total"] == 1
    })
    .await;
    assert_eq!(metrics["completed_total"], 0);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 1);
    assert_eq!(
        metrics["usage_missing_total"], 0,
        "non-2xx responses must not touch usage_missing_total"
    );
    assert_eq!(
        metrics["prompt_estimate_error_count"], 0,
        "non-2xx responses must not touch usage metrics"
    );
    assert_eq!(metrics["prompt_estimate_error_sum"], 0);
    assert_eq!(metrics["prompt_estimate_error_abs_sum"], 0);
    assert_eq!(metrics["reservation_waste_total"], 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 2000);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["queue_timeout_total"], 0);

    // Slot/token reservation must be reusable after the upstream error.
    let (status, response_body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &chat_body(0, 2)),
    )
    .await
    .expect("slot should be reusable after an upstream error");
    assert_eq!(status, StatusCode::OK);
    assert!(response_body.contains("data: [DONE]"));
    let final_metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(final_metrics["upstream_error_total"], 1);
    assert_eq!(outcome_sum(&final_metrics), 2);
    assert_eq!(final_metrics["usage_missing_total"], 0);
    assert_eq!(final_metrics["prompt_estimate_error_count"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tools_definition_tokens_are_added_to_prompt_reservation() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 2,
            token_budget: 2000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let tools = json!([{
        "type": "function",
        "function": {
            "name": "get_weather",
            "description": "Get the weather for a city",
            "parameters": {
                "type": "object",
                "properties": {
                    "city": { "type": "string" }
                },
                "required": ["city"]
            }
        }
    }]);
    let compact_tools = serde_json::to_string(&tools).expect("serialize tools compactly");
    let tools_tokens = compact_tools.chars().count().div_ceil(4) as u64;
    // "hello world" = ceil(11/4)=3 message tokens + 4 overhead = 7.
    let expected_prompt = 7 + tools_tokens;
    let expected_reservation = expected_prompt + 100;

    let mut body = chat_body_with_content("hello world", Some(100), 100, 10);
    body["tools"] = tools;
    let request = {
        let client = client.clone();
        let url = url.clone();
        tokio::spawn(async move { send_body(&client, &url, &body).await })
    };
    let held = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1
            && metrics["tokens_reserved"].as_u64() == Some(expected_reservation)
    })
    .await;
    assert_eq!(
        held["tokens_available"].as_u64(),
        Some(2000 - expected_reservation)
    );
    assert_eq!(held["queued"], 0);

    let (status, response_body) = request.await.expect("request task");
    assert_eq!(status, StatusCode::OK);
    assert!(response_body.contains("data: [DONE]"));

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 2000);
    assert_eq!(metrics["usage_missing_total"], 0);
    assert_eq!(metrics["prompt_estimate_error_count"], 1);
    // Mock usage.prompt_tokens is the whitespace word count of the message
    // content ("hello world" = 2); the gateway estimate includes the tools
    // JSON tokens.
    assert_eq!(
        metrics["prompt_estimate_error_sum"].as_i64(),
        Some((expected_prompt - 2) as i64)
    );
    assert_eq!(
        metrics["prompt_estimate_error_abs_sum"].as_u64(),
        Some(expected_prompt - 2)
    );
    // Reservation = expected_prompt + 100; actual usage = 2 prompt + 10
    // completion tokens.
    assert_eq!(
        metrics["reservation_waste_total"].as_i64(),
        Some(expected_reservation as i64 - 12)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tool_call_messages_with_null_or_missing_content_are_accepted_and_counted() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 2,
            token_budget: 1000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let body = json!({
        "model": "mock-model",
        "messages": [
            { "role": "user", "content": "hello world" },
            {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {
                        "name": "get_weather",
                        "arguments": r#"{"city":"Paris"}"#
                    }
                }]
            },
            {
                "role": "assistant",
                "tool_calls": [{
                    "id": "call_2",
                    "type": "function",
                    "function": {
                        "name": "lookup",
                        "arguments": r#"{"id":42}"#
                    }
                }]
            }
        ],
        "stream": true,
        "token_delay_ms": 100,
        "token_count": 10,
        "max_tokens": 100
    });
    let request = spawn_body_request(&client, &url, body);

    // ApproxCounter exact prompt count:
    //   per-message overhead: 3 * 4 = 12
    //   "hello world": ceil(11/4) = 3
    //   "get_weather": ceil(11/4) = 3
    //   {"city":"Paris"}: ceil(16/4) = 4
    //   "lookup": ceil(6/4) = 2
    //   {"id":42}: ceil(9/4) = 3
    // prompt_tokens = 27; reservation = 27 + max_tokens(100) = 127.
    let expected_prompt = 27u64;
    let expected_reservation = expected_prompt + 100;
    let held = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1
            && metrics["tokens_reserved"].as_u64() == Some(expected_reservation)
    })
    .await;
    assert_eq!(
        held["tokens_available"].as_u64(),
        Some(1000 - expected_reservation)
    );
    assert_eq!(held["queued"], 0);

    let (status, response_body) = request.await.expect("request task");
    assert_eq!(status, StatusCode::OK);
    assert!(response_body.contains("data: [DONE]"));

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
    assert_eq!(metrics["usage_missing_total"], 0);
    assert_eq!(metrics["prompt_estimate_error_count"], 1);
    // Mock usage counts only the user's two words; null/missing content
    // contributes zero there.
    assert_eq!(
        metrics["prompt_estimate_error_sum"].as_i64(),
        Some((expected_prompt - 2) as i64)
    );
    assert_eq!(
        metrics["prompt_estimate_error_abs_sum"].as_u64(),
        Some(expected_prompt - 2)
    );
    // Reservation 127; actual usage = 2 prompt + 10 completion tokens.
    assert_eq!(
        metrics["reservation_waste_total"].as_i64(),
        Some(expected_reservation as i64 - 12)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn content_array_text_parts_are_accepted_and_counted() {
    let (backend, captured, gate) = spawn_gated_capturing_backend().await;
    let gateway = spawn_gateway_with_settings(
        backend.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 2,
            token_budget: 1000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let body = json!({
        "model": "mock-model",
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "hello" },
                { "type": "text", "text": "world" }
            ]
        }],
        "stream": true,
        "max_tokens": 10
    });
    let request = spawn_body_request(&client, &url, body.clone());

    // ApproxCounter exact prompt count:
    //   per-message overhead: 4
    //   "hello": ceil(5/4) = 2
    //   "world": ceil(5/4) = 2
    // prompt_tokens = 8; reservation = 8 + max_tokens(10) = 18.
    // Each text part is counted separately: concatenating "helloworld" would
    // yield ceil(10/4) = 3 instead of 4.
    let held = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["tokens_reserved"].as_u64() == Some(18)
    })
    .await;
    assert_eq!(held["tokens_available"].as_u64(), Some(1000 - 18));

    gate.notify_one();
    let (status, response_body) = request.await.expect("request task");
    assert_eq!(status, StatusCode::OK);
    assert!(response_body.contains("data: [DONE]"));

    {
        let captured = captured.lock().expect("capture lock");
        assert_eq!(captured.len(), 1);
        assert_eq!(
            captured[0]["messages"][0]["content"], body["messages"][0]["content"],
            "content array must be forwarded unchanged"
        );
    }

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn image_url_content_part_is_rejected_with_invalid_request() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            token_budget: 1000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let body = json!({
        "model": "mock-model",
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "describe this image" },
                {
                    "type": "image_url",
                    "image_url": { "url": "https://example.test/image.png" }
                }
            ]
        }],
        "stream": true
    });
    let (status, response_body) = send_body(&client, &url, &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error: Value = serde_json::from_str(&response_body).expect("400 body should be JSON");
    assert_eq!(error["error"]["type"], "invalid_request_error");
    assert_eq!(error["error"]["code"], "invalid_request");
    let message = error["error"]["message"]
        .as_str()
        .expect("error message should be a string");
    assert!(
        message.contains("image_url"),
        "message should name the unsupported part type: {message}"
    );
    assert!(
        message.contains("text"),
        "message should say only text parts are supported: {message}"
    );

    let metrics = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(metrics["in_flight"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["oversize_rejected_total"], 0);
    assert_eq!(outcome_sum(&metrics), 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
    let stats = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(
        stats["max_observed"], 0,
        "an unsupported content part must not reach the backend"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hol_skip_ahead_runs_small_requests_before_long_and_zero_aging_keeps_fifo() {
    // --- Aging 10s: the two 100s skip ahead of the queued 400 and finish
    // before the long 800-token request ends. ---
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 8,
            token_budget: 1000,
            allow_approx_tokenizer: true,
            scheduler_aging_ms: 10_000,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Long request: 800 tokens, roughly 8 * 200ms = 1.6s.
    let long = spawn_body_request(&client, &url, reservation_800_body(200, 8));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["tokens_reserved"] == 800 && metrics["queued"] == 0
    })
    .await;

    // 400 does not fit in the remaining 200 tokens, so it queues as head.
    let mid = spawn_body_request(&client, &url, reservation_400_body(10, 3));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["tokens_reserved"] == 800 && metrics["queued"] == 1
    })
    .await;

    // First 100 fits in the remaining 200 tokens and is admitted immediately
    // even though the 400 is waiting (skip-ahead).
    let small_a = spawn_body_request(&client, &url, reservation_100_body(300, 1));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 2
            && metrics["tokens_reserved"] == 900
            && metrics["queued"] == 1
            && metrics["skipped_ahead_total"] == 1
    })
    .await;

    // Second 100 has no free slot and queues behind the 400; when small_a
    // finishes, dispatch skips the still-unaged 400 and grants small_b.
    let small_b = spawn_body_request(&client, &url, reservation_100_body(300, 1));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 2 && metrics["tokens_reserved"] == 900 && metrics["queued"] == 2
    })
    .await;

    let (status, body) = small_a.await.expect("small_a task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    assert!(!long.is_finished(), "small_a must finish before long ends");
    let small_a_done = Instant::now();

    let (status, body) = small_b.await.expect("small_b task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    assert!(!long.is_finished(), "small_b must finish before long ends");
    let small_b_done = Instant::now();

    let (status, body) = long.await.expect("long task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    let long_done = Instant::now();
    assert!(small_a_done < long_done);
    assert!(small_b_done < long_done);

    let (status, body) = mid.await.expect("mid task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 4 && metrics["in_flight"] == 0 && metrics["queued"] == 0
    })
    .await;
    assert_eq!(metrics["skipped_ahead_total"], 2);
    assert_eq!(metrics["aged_barrier_total"], 0);
    assert_eq!(metrics["admission_wait_count"], 4);
    assert!(
        counter(&metrics, "admission_wait_ms_max") >= 500,
        "the 400 waited behind the long request: {metrics}"
    );
    assert!(
        counter(&metrics, "admission_wait_ms_sum") >= counter(&metrics, "admission_wait_ms_max")
    );
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["queue_timeout_total"], 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
    assert_eq!(outcome_sum(&metrics), 4);

    // --- Aging 0 (strict FIFO): the 400 head is an immediate barrier, so both
    // 100s wait behind it and finish after the 400. ---
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 8,
            token_budget: 1000,
            allow_approx_tokenizer: true,
            scheduler_aging_ms: 0,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let long = spawn_body_request(&client, &url, reservation_800_body(200, 8));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["tokens_reserved"] == 800 && metrics["queued"] == 0
    })
    .await;

    let mid = spawn_body_request(&client, &url, reservation_400_body(10, 3));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1
            && metrics["tokens_reserved"] == 800
            && metrics["queued"] == 1
            && counter(metrics, "aged_barrier_total") >= 1
    })
    .await;

    // Both 100s fit in the free 200 tokens, but the aged 400 barrier blocks
    // immediate admission and dispatch.
    let small_a = spawn_body_request(&client, &url, reservation_100_body(300, 1));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1
            && metrics["tokens_reserved"] == 800
            && metrics["queued"] == 2
            && metrics["skipped_ahead_total"] == 0
    })
    .await;
    let small_b = spawn_body_request(&client, &url, reservation_100_body(300, 1));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1
            && metrics["tokens_reserved"] == 800
            && metrics["queued"] == 3
            && metrics["skipped_ahead_total"] == 0
    })
    .await;

    let (status, body) = long.await.expect("long task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let (status, body) = mid.await.expect("mid task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    let mid_done = Instant::now();

    let (status, body) = small_a.await.expect("small_a task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    let small_a_done = Instant::now();
    assert!(
        small_a_done > mid_done,
        "with aging=0 the first 100 must finish after the 400"
    );

    let (status, body) = small_b.await.expect("small_b task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    let small_b_done = Instant::now();
    assert!(
        small_b_done > mid_done,
        "with aging=0 the second 100 must finish after the 400"
    );

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 4 && metrics["in_flight"] == 0 && metrics["queued"] == 0
    })
    .await;
    assert_eq!(metrics["skipped_ahead_total"], 0);
    assert!(counter(&metrics, "aged_barrier_total") >= 1);
    assert_eq!(metrics["admission_wait_count"], 4);
    assert!(counter(&metrics, "admission_wait_ms_max") >= 500);
    assert!(
        counter(&metrics, "admission_wait_ms_sum") >= counter(&metrics, "admission_wait_ms_max")
    );
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["queue_timeout_total"], 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
    assert_eq!(outcome_sum(&metrics), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn aging_prevents_starvation_of_big_request_under_continuous_small_stream() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 8,
            max_queue: 64,
            token_budget: 1000,
            allow_approx_tokenizer: true,
            scheduler_aging_ms: 200,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Holder occupies 500 tokens for about 500ms (10 * 50ms).
    let holder = spawn_body_request(&client, &url, reservation_500_body(50, 10));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["tokens_reserved"] == 500 && metrics["queued"] == 0
    })
    .await;

    // The 600-token request cannot fit in the remaining 500 tokens and queues
    // at the head.
    let big_started = Instant::now();
    let big = spawn_body_request(&client, &url, reservation_600_body(1, 2));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["tokens_reserved"] == 500 && metrics["queued"] == 1
    })
    .await;

    // One small request is admitted immediately while big waits, proving
    // skip-ahead is active before aging kicks in.
    let first_small = spawn_body_request(&client, &url, reservation_100_body(50, 3));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 2
            && metrics["tokens_reserved"] == 600
            && counter(metrics, "skipped_ahead_total") >= 1
    })
    .await;

    // Continuous stream of small 100-token requests (150ms each) until the big
    // request completes.
    let stop = Arc::new(AtomicBool::new(false));
    let spawner = {
        let client = client.clone();
        let url = url.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            let mut handles = Vec::new();
            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let body = reservation_100_body(50, 3);
                let client = client.clone();
                let url = url.clone();
                handles.push(tokio::spawn(async move {
                    send_body(&client, &url, &body).await
                }));
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            handles
        })
    };

    let (status, body) = tokio::time::timeout(Duration::from_secs(2), big)
        .await
        .expect("big request must be admitted within a bounded time once aged")
        .expect("big task");
    let big_elapsed = big_started.elapsed();
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    assert!(
        big_elapsed < Duration::from_secs(2),
        "big request took {big_elapsed:?} to finish"
    );

    stop.store(true, Ordering::Relaxed);
    let small_handles = spawner.await.expect("small stream spawner task");
    let small_count = small_handles.len() + 1;
    for handle in small_handles {
        let (status, body) = handle.await.expect("small request task");
        assert_eq!(status, StatusCode::OK, "small request should be admitted");
        assert!(body.contains("data: [DONE]"));
    }
    let (status, body) = first_small.await.expect("first small task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let (status, body) = holder.await.expect("holder task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let total_completed = 2 + small_count as u64;
    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0
            && metrics["queued"] == 0
            && metrics["completed_total"] == total_completed
    })
    .await;
    assert!(counter(&metrics, "skipped_ahead_total") >= 1);
    assert!(
        counter(&metrics, "aged_barrier_total") >= 1,
        "aging must turn the waiting big request into a barrier: {metrics}"
    );
    assert_eq!(
        metrics["admission_wait_count"], total_completed,
        "every admitted request must record exactly one admission wait"
    );
    assert!(counter(&metrics, "admission_wait_ms_max") >= 200);
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["queue_timeout_total"], 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
    assert_eq!(outcome_sum(&metrics), total_completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelling_queued_aged_head_unblocks_followers_and_clears_queued() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 4,
            max_queue: 8,
            token_budget: 1000,
            allow_approx_tokenizer: true,
            scheduler_aging_ms: 100,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Holder occupies 800 tokens for roughly 10 * 150ms = 1.5s.
    let holder = spawn_body_request(&client, &url, reservation_800_body(150, 10));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["tokens_reserved"] == 800 && metrics["queued"] == 0
    })
    .await;

    // The 400 head cannot fit in the remaining 200 tokens.
    let head = spawn_body_request(&client, &url, reservation_400_body(1, 2));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 1
    })
    .await;

    // Let the head age past the 100ms aging window. The scheduler is event
    // driven, so the barrier is evaluated on the next command (the follower's
    // submit).
    tokio::time::sleep(Duration::from_millis(200)).await;

    // The follower would fit in the free 200 tokens and free slots, but the
    // aged head blocks it.
    let follower = spawn_body_request(&client, &url, reservation_100_body(1, 2));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1
            && metrics["tokens_reserved"] == 800
            && metrics["queued"] == 2
            && counter(metrics, "aged_barrier_total") >= 1
    })
    .await;

    // While the barrier stands, the follower stays queued.
    tokio::time::sleep(Duration::from_millis(60)).await;
    let blocked = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(
        blocked["queued"], 2,
        "follower must stay behind the aged head"
    );
    assert_eq!(blocked["in_flight"], 1);
    assert_eq!(blocked["skipped_ahead_total"], 0);

    // Cancel the head by disconnecting its client while it is still queued.
    head.abort();
    assert!(
        head.await
            .expect_err("head task should be cancelled")
            .is_cancelled(),
        "queued head client task should have been cancelled"
    );

    let (status, body) = tokio::time::timeout(Duration::from_secs(1), follower)
        .await
        .expect("follower should be admitted promptly once the aged head is cancelled")
        .expect("follower task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));
    assert!(
        !holder.is_finished(),
        "follower must finish while the 800-token holder is still streaming"
    );

    let unblocked = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["queued"] == 0 && metrics["completed_total"] == 1 && metrics["in_flight"] == 1
    })
    .await;
    assert_eq!(unblocked["tokens_reserved"], 800);
    assert_eq!(unblocked["tokens_available"], 200);
    assert_eq!(unblocked["skipped_ahead_total"], 0);
    assert!(counter(&unblocked, "aged_barrier_total") >= 1);
    assert_eq!(unblocked["cancelled_total"], 0);
    assert_eq!(unblocked["admission_wait_count"], 2);

    let (status, body) = holder.await.expect("holder task");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["queued"] == 0 && metrics["completed_total"] == 2
    })
    .await;
    assert_eq!(metrics["skipped_ahead_total"], 0);
    assert!(counter(&metrics, "aged_barrier_total") >= 1);
    assert_eq!(metrics["admission_wait_count"], 2);
    assert!(
        counter(&metrics, "admission_wait_ms_sum") > 0
            && counter(&metrics, "admission_wait_ms_max") > 0,
        "the follower's queued admission wait must be recorded: {metrics}"
    );
    assert_eq!(metrics["rejected_total"], 0);
    assert_eq!(metrics["queue_timeout_total"], 0);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 1000);
    assert_eq!(outcome_sum(&metrics), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn context_cap_rejects_before_admission_even_with_zero_token_budget() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 1,
            max_queue: 0,
            token_budget: 0,
            backend_context_tokens: 100,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Streaming and non-streaming requests whose 200-token reservation exceeds
    // BACKEND_CONTEXT_TOKENS=100 are rejected before admission even though
    // TOKEN_BUDGET=0 disables token-budget limiting.
    let (status, body) = send_body(&client, &url, &reservation_200_body(0, 2)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let error: Value = serde_json::from_str(&body).expect("413 body should be JSON");
    assert_eq!(error["error"]["type"], "invalid_request_error");
    assert_eq!(error["error"]["code"], "context_exceeded");
    assert!(error["error"]["message"]
        .as_str()
        .is_some_and(|message| !message.is_empty()));

    let mut nonstream_oversize = reservation_200_body(0, 2);
    nonstream_oversize["stream"] = json!(false);
    let (status, body) = send_body(&client, &url, &nonstream_oversize).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let error: Value = serde_json::from_str(&body).expect("413 body should be JSON");
    assert_eq!(error["error"]["code"], "context_exceeded");

    let rejected = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(rejected["context_rejected_total"], 2);
    assert_eq!(
        rejected["oversize_rejected_total"], 0,
        "context rejections must use the separate counter"
    );
    assert_eq!(rejected["rejected_total"], 0);
    assert_eq!(rejected["queue_timeout_total"], 0);
    assert_eq!(rejected["in_flight"], 0);
    assert_eq!(rejected["queued"], 0);
    assert_eq!(rejected["tokens_reserved"], 0);
    assert_eq!(rejected["tokens_available"], 0);
    assert_eq!(rejected["completed_total"], 0);
    assert_eq!(rejected["cancelled_total"], 0);
    assert_eq!(rejected["upstream_error_total"], 0);
    assert_eq!(rejected["timeout_total"], 0);
    assert_eq!(outcome_sum(&rejected), 0);
    assert_eq!(rejected["usage_missing_total"], 0);
    assert_eq!(rejected["prompt_estimate_error_count"], 0);
    assert_eq!(rejected["prompt_estimate_error_sum"], 0);
    assert_eq!(rejected["prompt_estimate_error_abs_sum"], 0);
    assert_eq!(rejected["reservation_waste_total"], 0);
    let untouched = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(untouched["current"], 0);
    assert_eq!(untouched["max_observed"], 0);

    // A reservation exactly at the cap is admitted and completes normally.
    let (status, body) = send_body(&client, &url, &reservation_100_body(0, 2)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let settled = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(settled["context_rejected_total"], 2);
    assert_eq!(settled["oversize_rejected_total"], 0);
    assert_eq!(settled["tokens_reserved"], 0);
    assert_eq!(settled["tokens_available"], 0);
    assert_eq!(outcome_sum(&settled), 1);
    let stats = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(stats["current"], 0);
    assert_eq!(stats["max_observed"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn context_cap_is_checked_before_token_budget_and_counted_separately() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 2,
            max_queue: 2,
            token_budget: 1000,
            backend_context_tokens: 500,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Reservation 600 exceeds the tighter context cap (500) but fits the
    // token budget (1000): the context check wins and counts separately.
    let (status, body) = send_body(&client, &url, &reservation_600_body(0, 2)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let error: Value = serde_json::from_str(&body).expect("413 body should be JSON");
    assert_eq!(error["error"]["code"], "context_exceeded");

    let rejected = get_json(&client, &gateway.url("/metrics")).await;
    assert_eq!(rejected["context_rejected_total"], 1);
    assert_eq!(rejected["oversize_rejected_total"], 0);
    assert_eq!(rejected["tokens_reserved"], 0);
    assert_eq!(rejected["tokens_available"], 1000);
    assert_eq!(outcome_sum(&rejected), 0);

    let untouched = get_json(&client, &mock.url("/stats")).await;
    assert_eq!(untouched["max_observed"], 0);

    // Reservation 400 fits both limits.
    let (status, body) = send_body(&client, &url, &reservation_400_body(0, 2)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data: [DONE]"));

    let settled = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(settled["context_rejected_total"], 1);
    assert_eq!(settled["oversize_rejected_total"], 0);
    assert_eq!(settled["tokens_reserved"], 0);
    assert_eq!(settled["tokens_available"], 1000);
    assert_eq!(outcome_sum(&settled), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_streaming_variants_use_json_usage_and_same_metrics() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(mock.addr, GatewaySettings::default()).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Explicit stream:false returns one JSON completion with usage.
    let response = client
        .post(&url)
        .json(&nonstream_chat_body("hello world", 0, 4))
        .send()
        .await
        .expect("non-streaming request should connect");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    let text = response.text().await.expect("JSON body should be readable");
    let json: Value = serde_json::from_str(&text).expect("body should be JSON");
    assert_eq!(json["object"], "chat.completion");
    assert_eq!(
        json["choices"][0]["message"]["content"],
        "tok0 tok1 tok2 tok3 "
    );
    assert_eq!(json["usage"]["prompt_tokens"], 2);
    assert_eq!(json["usage"]["completion_tokens"], 4);

    // Absent and null stream also mean non-stream.
    let variants: Vec<(&str, Option<Value>)> = vec![
        ("absent", None),
        ("null", Some(Value::Null)),
        ("false", Some(json!(false))),
    ];
    for (name, stream) in variants {
        let mut body = nonstream_chat_body("hello world", 0, 1);
        match stream {
            Some(value) => body["stream"] = value,
            None => {
                body.as_object_mut()
                    .expect("request body object")
                    .remove("stream");
            }
        }
        let response = client
            .post(&url)
            .json(&body)
            .send()
            .await
            .unwrap_or_else(|error| panic!("{name} non-stream request failed: {error}"));
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok()),
            Some("application/json"),
            "{name} should return a JSON completion"
        );
        let text = response.text().await.expect("JSON body should be readable");
        let json: Value = serde_json::from_str(&text).expect("body should be JSON");
        assert_eq!(json["object"], "chat.completion", "{name}");
        assert_eq!(json["choices"][0]["message"]["content"], "tok0 ", "{name}");
        assert_eq!(json["usage"]["prompt_tokens"], 2, "{name}");
        assert_eq!(json["usage"]["completion_tokens"], 1, "{name}");
    }

    // stream:true still uses the SSE path unchanged.
    let response = client
        .post(&url)
        .json(&chat_body(0, 1))
        .send()
        .await
        .expect("streaming request should connect");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );
    let text = response.text().await.expect("SSE body should be readable");
    assert!(text.contains("tok0"));
    assert!(text.contains("data: [DONE]"));

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 5 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 5);
    assert_eq!(metrics["usage_missing_total"], 0);
    assert_eq!(metrics["prompt_estimate_error_count"], 5);
    // Each request estimates 7 prompt tokens and the mock uses 2 -> +5 each.
    assert_eq!(metrics["prompt_estimate_error_sum"], 25);
    assert_eq!(metrics["prompt_estimate_error_abs_sum"], 25);
    // stream:false token_count=4: 1031 - (2 + 4) = 1025.
    // The other four: 1031 - (2 + 1) = 1028 each. Total 1025 + 4112 = 5137.
    assert_eq!(metrics["reservation_waste_total"], 5137);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 0);
    assert_eq!(metrics["queued"], 0);
    assert_eq!(metrics["context_rejected_total"], 0);
    assert_eq!(metrics["oversize_rejected_total"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_streaming_forwards_without_stream_options_and_preserves_passthrough() {
    let (backend, captured) = spawn_json_capturing_backend().await;
    let gateway = spawn_gateway_with_settings(
        backend.addr,
        GatewaySettings {
            max_concurrent: 4,
            max_queue: 4,
            token_budget: 2000,
            allow_approx_tokenizer: true,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let variants: Vec<(&str, Option<Value>)> = vec![
        ("absent", None),
        ("null", Some(Value::Null)),
        ("false", Some(json!(false))),
        ("string", Some(json!("true"))),
    ];
    for (name, stream) in &variants {
        let mut body = json!({
            "model": "mock-model",
            "messages": [{ "role": "user", "content": "hello world" }]
        });
        if let Some(value) = stream {
            body["stream"] = value.clone();
        }
        let response = client
            .post(&url)
            .json(&body)
            .send()
            .await
            .unwrap_or_else(|error| panic!("{name} request failed: {error}"));
        assert_eq!(response.status().as_u16(), 201, "{name}");
        assert_eq!(
            response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok()),
            Some("application/json; charset=utf-8"),
            "{name}"
        );
        let text = response.text().await.expect("body should be readable");
        assert_eq!(text, CAPTURED_USAGE_JSON_BODY, "{name}");
    }

    {
        let captured = captured.lock().expect("capture lock");
        assert_eq!(captured.len(), 4);
        assert!(captured[0].get("stream").is_none());
        assert!(captured[1]["stream"].is_null());
        assert_eq!(captured[2]["stream"], false);
        assert_eq!(captured[3]["stream"], "true");
        for body in captured.iter() {
            assert!(
                body.get("stream_options").is_none(),
                "non-streaming requests must not get stream_options: {body}"
            );
            assert_eq!(body["max_tokens"], 1024);
            assert!(body.get("max_completion_tokens").is_none());
        }
    }

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 4 && metrics["in_flight"] == 0
    })
    .await;
    // 201 is 2xx -> Completed. Fixed usage is 2 prompt + 4 completion.
    // Estimated prompt is 7 (5 error), reservation 1031 (1025 waste).
    assert_eq!(metrics["completed_total"], 4);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 4);
    assert_eq!(metrics["usage_missing_total"], 0);
    assert_eq!(metrics["prompt_estimate_error_count"], 4);
    assert_eq!(metrics["prompt_estimate_error_sum"], 20);
    assert_eq!(metrics["prompt_estimate_error_abs_sum"], 20);
    assert_eq!(metrics["reservation_waste_total"], 4100);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["tokens_available"], 2000);
    assert_eq!(metrics["queued"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_streaming_missing_usage_counts_usage_missing() {
    let backend = spawn_usage_less_json_backend().await;
    let gateway = spawn_gateway_with_settings(backend.addr, GatewaySettings::default()).await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let response = client
        .post(&url)
        .json(&nonstream_chat_body("hello world", 0, 2))
        .send()
        .await
        .expect("non-streaming request should connect");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    let text = response.text().await.expect("body should be readable");
    assert_eq!(text, USAGE_LESS_JSON_BODY);

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["usage_missing_total"], 1);
    assert_eq!(metrics["prompt_estimate_error_count"], 0);
    assert_eq!(metrics["prompt_estimate_error_sum"], 0);
    assert_eq!(metrics["prompt_estimate_error_abs_sum"], 0);
    assert_eq!(metrics["reservation_waste_total"], 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["upstream_error_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_streaming_non_2xx_is_passed_through_and_counts_upstream_error() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 1,
            max_queue: 0,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    let mut body = nonstream_chat_body("hello world", 0, 2);
    body["status_code"] = json!(503);
    let response = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .expect("faulted non-streaming request should connect");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    let text = response.text().await.expect("body should be readable");
    let parsed: Value = serde_json::from_str(&text).expect("body should be JSON");
    assert_eq!(parsed["object"], "chat.completion");
    // The mock's non-2xx body still carries usage; the gateway must ignore it.
    assert_eq!(parsed["usage"]["completion_tokens"], 2);

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["upstream_error_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["completed_total"], 0);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 1);
    assert_eq!(metrics["usage_missing_total"], 0);
    assert_eq!(metrics["prompt_estimate_error_count"], 0);
    assert_eq!(metrics["prompt_estimate_error_sum"], 0);
    assert_eq!(metrics["prompt_estimate_error_abs_sum"], 0);
    assert_eq!(metrics["reservation_waste_total"], 0);
    assert_eq!(metrics["tokens_reserved"], 0);

    // Capacity is reusable after the error.
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &nonstream_chat_body("hello world", 0, 1)),
    )
    .await
    .expect("slot should be reusable after a non-streaming upstream error");
    assert_eq!(status, StatusCode::OK);
    let parsed: Value = serde_json::from_str(&body).expect("body should be JSON");
    assert_eq!(parsed["object"], "chat.completion");

    let final_metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(final_metrics["upstream_error_total"], 1);
    assert_eq!(outcome_sum(&final_metrics), 2);
    assert_eq!(final_metrics["usage_missing_total"], 0);
    assert_eq!(final_metrics["prompt_estimate_error_count"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_streaming_response_too_large_returns_502_and_releases_slot() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 1,
            max_queue: 0,
            max_response_bytes: 1024,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // 200 tokens make the JSON completion well over 1024 bytes.
    let (status, body) =
        send_body(&client, &url, &nonstream_chat_body("hello world", 0, 200)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let error: Value = serde_json::from_str(&body).expect("502 body should be JSON");
    assert_eq!(error["error"]["type"], "upstream_error");
    assert_eq!(error["error"]["code"], "response_too_large");
    assert!(error["error"]["message"]
        .as_str()
        .is_some_and(|message| !message.is_empty()));

    let metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["upstream_error_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(metrics["completed_total"], 0);
    assert_eq!(metrics["cancelled_total"], 0);
    assert_eq!(metrics["timeout_total"], 0);
    assert_eq!(outcome_sum(&metrics), 1);
    assert_eq!(metrics["usage_missing_total"], 0);
    assert_eq!(metrics["prompt_estimate_error_count"], 0);
    assert_eq!(metrics["prompt_estimate_error_sum"], 0);
    assert_eq!(metrics["prompt_estimate_error_abs_sum"], 0);
    assert_eq!(metrics["reservation_waste_total"], 0);
    assert_eq!(metrics["tokens_reserved"], 0);
    let mock_settled = wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;
    assert_eq!(mock_settled["current"], 0);
    assert_eq!(mock_settled["max_observed"], 1);

    // The slot is reusable for a response that fits the limit.
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &nonstream_chat_body("hello world", 0, 1)),
    )
    .await
    .expect("slot should be reusable after an oversized response");
    assert_eq!(status, StatusCode::OK);
    let parsed: Value = serde_json::from_str(&body).expect("body should be JSON");
    assert_eq!(parsed["object"], "chat.completion");

    let final_metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(final_metrics["upstream_error_total"], 1);
    assert_eq!(outcome_sum(&final_metrics), 2);
    assert_eq!(final_metrics["usage_missing_total"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_streaming_total_deadline_covers_headers_and_body_and_releases_capacity() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 1,
            max_queue: 0,
            nonstream_timeout_ms: 300,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // 1. Headers delayed well past the total deadline -> 504 before headers.
    let mut header_stall = nonstream_chat_body("hello world", 0, 1);
    header_stall["header_delay_ms"] = json!(2_000);
    let started = Instant::now();
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &header_stall),
    )
    .await
    .expect("header deadline should fire before the test safety timeout");
    let elapsed = started.elapsed();
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    let error: Value = serde_json::from_str(&body).expect("504 body should be JSON");
    assert_eq!(error["error"]["type"], "timeout_error");
    assert_eq!(error["error"]["code"], "backend_timeout");
    assert!(elapsed >= Duration::from_millis(200), "elapsed {elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(900),
        "header timeout took {elapsed:?}; it must not wait for the 2s header delay"
    );
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["timeout_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;

    // 2. Headers arrive after 200ms, then the body never completes. With a
    // single 300ms total deadline the 504 fires around 300ms; a deadline
    // restarted after headers would fire at 500ms.
    let mut body_stall = nonstream_chat_body("hello world", 0, 1);
    body_stall["header_delay_ms"] = json!(200);
    body_stall["stall_after_tokens"] = json!(0);
    let started = Instant::now();
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &body_stall),
    )
    .await
    .expect("body deadline should fire before the test safety timeout");
    let elapsed = started.elapsed();
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    let error: Value = serde_json::from_str(&body).expect("504 body should be JSON");
    assert_eq!(error["error"]["type"], "timeout_error");
    assert_eq!(error["error"]["code"], "backend_timeout");
    assert!(elapsed >= Duration::from_millis(250), "elapsed {elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(450),
        "non-streaming deadline took {elapsed:?}; one total deadline must cover headers and body"
    );

    let timed_out = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["timeout_total"] == 2 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(timed_out["completed_total"], 0);
    assert_eq!(timed_out["cancelled_total"], 0);
    assert_eq!(timed_out["upstream_error_total"], 0);
    assert_eq!(outcome_sum(&timed_out), 2);
    assert_eq!(timed_out["usage_missing_total"], 0);
    assert_eq!(timed_out["prompt_estimate_error_count"], 0);
    assert_eq!(timed_out["reservation_waste_total"], 0);
    assert_eq!(timed_out["tokens_reserved"], 0);
    let mock_settled = wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;
    assert_eq!(mock_settled["current"], 0);
    assert_eq!(mock_settled["max_observed"], 1);

    // The only slot must be reusable immediately after the timeouts.
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &nonstream_chat_body("hello world", 0, 1)),
    )
    .await
    .expect("slot should be reusable after non-streaming timeouts");
    assert_eq!(status, StatusCode::OK);
    let parsed: Value = serde_json::from_str(&body).expect("body should be JSON");
    assert_eq!(parsed["object"], "chat.completion");

    let final_metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(final_metrics["timeout_total"], 2);
    assert_eq!(outcome_sum(&final_metrics), 3);
    assert_eq!(final_metrics["cancelled_total"], 0);
    assert_eq!(final_metrics["upstream_error_total"], 0);
    assert_eq!(final_metrics["usage_missing_total"], 0);
    assert_eq!(final_metrics["prompt_estimate_error_count"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_streaming_client_disconnect_cancels_upstream_and_counts_cancelled() {
    let mock = spawn_mock(MockConfig::default()).await;
    let gateway = spawn_gateway_with_settings(
        mock.addr,
        GatewaySettings {
            max_concurrent: 1,
            max_queue: 0,
            ..GatewaySettings::default()
        },
    )
    .await;
    let client = Client::new();
    let url = gateway.url("/v1/chat/completions");

    // Headers arrive immediately, but the buffered body needs ~10 seconds.
    let request = spawn_body_request(&client, &url, nonstream_chat_body("hello world", 100, 100));
    wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 1 && metrics["queued"] == 0
    })
    .await;
    wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 1).await;

    request.abort();
    match request.await {
        Err(error) => assert!(error.is_cancelled(), "client task should be cancelled"),
        Ok(_) => panic!("client task should have been cancelled"),
    }

    let released = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["in_flight"] == 0 && metrics["cancelled_total"] == 1
    })
    .await;
    assert_eq!(released["completed_total"], 0);
    assert_eq!(released["upstream_error_total"], 0);
    assert_eq!(released["timeout_total"], 0);
    assert_eq!(outcome_sum(&released), 1);
    assert_eq!(released["usage_missing_total"], 0);
    assert_eq!(released["prompt_estimate_error_count"], 0);
    assert_eq!(released["prompt_estimate_error_sum"], 0);
    assert_eq!(released["prompt_estimate_error_abs_sum"], 0);
    assert_eq!(released["reservation_waste_total"], 0);
    assert_eq!(released["tokens_reserved"], 0);
    assert_eq!(released["queued"], 0);
    let mock_cancelled = wait_for_mock_stats(&client, &mock, |stats| stats["current"] == 0).await;
    assert_eq!(mock_cancelled["current"], 0);
    assert_eq!(mock_cancelled["max_observed"], 1);

    // The cancelled request's slot is immediately reusable.
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(2),
        send_body(&client, &url, &nonstream_chat_body("hello world", 0, 1)),
    )
    .await
    .expect("fresh request should not wait for the cancelled non-streaming request");
    assert_eq!(status, StatusCode::OK);
    let parsed: Value = serde_json::from_str(&body).expect("body should be JSON");
    assert_eq!(parsed["object"], "chat.completion");

    let final_metrics = wait_for_metrics(&client, &gateway, |metrics| {
        metrics["completed_total"] == 1 && metrics["in_flight"] == 0
    })
    .await;
    assert_eq!(final_metrics["cancelled_total"], 1);
    assert_eq!(outcome_sum(&final_metrics), 2);
    assert_eq!(final_metrics["usage_missing_total"], 0);
    assert_eq!(final_metrics["prompt_estimate_error_count"], 1);
}
