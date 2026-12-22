pub mod config;
mod sim;
pub mod stats;
mod stream;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;

pub use config::Config;
use sim::{SimReject, Simulator};
use stats::{Stats, StatsSnapshot};

#[derive(Clone)]
struct MockState {
    stats: Arc<Stats>,
    config: Arc<Config>,
    next_id: Arc<AtomicU64>,
    sim: Option<Arc<Simulator>>,
}

#[derive(Debug, Deserialize)]
struct ChatMessage {
    #[serde(default)]
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionRequest {
    #[serde(default)]
    model: Option<String>,
    /// Used only to report `usage.prompt_tokens`: the number of
    /// whitespace-separated words across all message contents.
    #[serde(default)]
    messages: Option<Vec<ChatMessage>>,
    #[serde(default)]
    token_delay_ms: Option<u64>,
    #[serde(default)]
    token_count: Option<usize>,
    /// Accepted as an OpenAI-style fallback when `token_count` is omitted.
    #[serde(default)]
    max_tokens: Option<usize>,
    /// Fault injection: wait this long before sending response headers.
    #[serde(default)]
    header_delay_ms: Option<u64>,
    /// Fault injection: emit this many tokens, then stop sending data while
    /// keeping the response connection open.
    #[serde(default)]
    stall_after_tokens: Option<usize>,
    /// Fault injection: return this HTTP status code instead of 200. The
    /// normal SSE body (tokens, usage chunk, `[DONE]`) or non-streaming JSON
    /// body is still returned.
    #[serde(default)]
    status_code: Option<u16>,
    /// Absent or null behaves like false: return one OpenAI JSON completion
    /// body with usage instead of an SSE stream.
    #[serde(default)]
    stream: Option<bool>,
}

pub fn router(config: Config) -> Router {
    let stats = Arc::new(Stats::new());
    let sim = if config.sim_enabled() {
        Some(Arc::new(Simulator::new(&config, Arc::clone(&stats))))
    } else {
        None
    };
    let state = MockState {
        stats,
        config: Arc::new(config),
        next_id: Arc::new(AtomicU64::new(0)),
        sim,
    };

    Router::new()
        .route("/v1/chat/completions", post(chat_completions))
        .route("/stats", get(get_stats))
        .with_state(state)
}

async fn chat_completions(
    State(state): State<MockState>,
    Json(request): Json<ChatCompletionRequest>,
) -> Response {
    if let Some(simulator) = state.sim.clone() {
        return sim_chat_completions(state, simulator, request).await;
    }

    // Enter the concurrency count before building the response, then move the
    // guard into the stream. The count is released only when the stream ends
    // or the body is dropped because the caller disconnected.
    let guard = state.stats.enter();

    // Fault injection: delay headers while the guard is already held. If the
    // caller gives up during this sleep, dropping this handler future drops the
    // guard too, so /stats `current` does not stay elevated.
    let header_delay = Duration::from_millis(request.header_delay_ms.unwrap_or(0));
    if !header_delay.is_zero() {
        tokio::time::sleep(header_delay).await;
    }

    let token_delay = Duration::from_millis(
        request
            .token_delay_ms
            .unwrap_or(state.config.default_token_delay_ms),
    );
    let token_count = request
        .token_count
        .or(request.max_tokens)
        .unwrap_or(state.config.default_token_count);
    let model = request.model.unwrap_or_else(|| "mock-model".to_string());
    let prompt_tokens: u64 = request
        .messages
        .iter()
        .flatten()
        .filter_map(|message| message.content.as_deref())
        .map(|content| content.split_whitespace().count() as u64)
        .sum();

    let id_number = state.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let id = format!("chatcmpl-mock-{id_number}");
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);

    let status = request
        .status_code
        .and_then(|code| StatusCode::from_u16(code).ok())
        .unwrap_or(StatusCode::OK);

    if !request.stream.unwrap_or(false) {
        // Non-streaming completion: headers are sent after `header_delay_ms`
        // (already applied above), while token generation delays happen in the
        // body stream so the total-timeout path can be exercised after headers
        // have arrived. The concurrency guard lives in the body stream too.
        let content: String = (0..token_count)
            .map(|token_index| format!("tok{token_index} "))
            .collect();
        let payload = json!({
            "id": id,
            "object": "chat.completion",
            "created": created,
            "model": model,
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": content
                },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": token_count as u64
            }
        });
        let bytes = match serde_json::to_vec(&payload) {
            Ok(bytes) => Bytes::from(bytes),
            Err(error) => {
                tracing::error!(%error, "failed to serialize mock completion JSON");
                let mut response =
                    Response::new(Body::from("mock backend failed to serialize response"));
                *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
                return response;
            }
        };
        let stall_after_tokens = request.stall_after_tokens;
        let body = futures::stream::once(async move {
            // Move the guard in before any delay; it drops only when this
            // future completes, stalls forever, or is dropped on disconnect.
            let _guard = guard;
            for token_index in 0..token_count {
                if stall_after_tokens.is_some_and(|limit| token_index >= limit) {
                    // Fault injection: after `limit` tokens the response body
                    // never completes (no bytes are yielded).
                    loop {
                        std::future::pending::<()>().await;
                    }
                }
                if !token_delay.is_zero() {
                    tokio::time::sleep(token_delay).await;
                }
            }
            if stall_after_tokens.is_some_and(|limit| token_count >= limit) {
                // Matches streaming: stalling at or after the last token
                // prevents the terminal finish/usage chunk and completion.
                loop {
                    std::future::pending::<()>().await;
                }
            }
            Ok::<Bytes, Infallible>(bytes)
        });

        let mut response = Response::new(Body::from_stream(body));
        *response.status_mut() = status;
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        return response;
    }

    let body_stream = stream::completion_stream(
        guard,
        stream::CompletionSpec {
            id,
            model,
            created,
            token_delay,
            token_count,
            prompt_tokens,
            stall_after_tokens: request.stall_after_tokens,
        },
    );

    let mut response = Response::new(Body::from_stream(body_stream));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

async fn sim_chat_completions(
    state: MockState,
    simulator: Arc<Simulator>,
    request: ChatCompletionRequest,
) -> Response {
    let ChatCompletionRequest {
        model,
        messages,
        token_delay_ms: _,
        token_count,
        max_tokens,
        header_delay_ms,
        stall_after_tokens,
        status_code,
        stream,
    } = request;

    let token_count = token_count
        .or(max_tokens)
        .unwrap_or(state.config.default_token_count);
    let model = model.unwrap_or_else(|| "mock-model".to_string());
    let prompt_tokens: u64 = messages
        .iter()
        .flatten()
        .filter_map(|message| message.content.as_deref())
        .map(|content| content.split_whitespace().count() as u64)
        .sum();

    // Wait in the simulator's FIFO queue for a running slot, then reserve
    // prompt KV. A prompt that cannot fit returns 500 before any response body
    // is started; the guard is dropped immediately on that path.
    let guard = match simulator.acquire(prompt_tokens).await {
        Ok(guard) => guard,
        Err(SimReject::KvPoolExhausted) => return kv_pool_exhausted_response(),
        Err(SimReject::Unavailable) => return simulator_unavailable_response(),
    };

    let header_delay = Duration::from_millis(header_delay_ms.unwrap_or(0));
    if !header_delay.is_zero() {
        tokio::time::sleep(header_delay).await;
    }

    let id_number = state.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let id = format!("chatcmpl-mock-{id_number}");
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);

    let status = status_code
        .and_then(|code| StatusCode::from_u16(code).ok())
        .unwrap_or(StatusCode::OK);

    if !stream.unwrap_or(false) {
        let content: String = (0..token_count)
            .map(|token_index| format!("tok{token_index} "))
            .collect();
        let payload = json!({
            "id": id,
            "object": "chat.completion",
            "created": created,
            "model": model,
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": content
                },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": token_count as u64
            }
        });
        let bytes = match serde_json::to_vec(&payload) {
            Ok(bytes) => Bytes::from(bytes),
            Err(error) => {
                tracing::error!(%error, "failed to serialize mock completion JSON");
                let mut response =
                    Response::new(Body::from("mock backend failed to serialize response"));
                *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
                return response;
            }
        };
        let body = stream::sim_non_stream_body(stream::SimNonStreamSpec {
            token_count,
            prompt_tokens,
            stall_after_tokens,
            simulator,
            guard,
            body: bytes,
        });
        let mut response = Response::new(Body::from_stream(body));
        *response.status_mut() = status;
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        return response;
    }

    let body_stream = stream::sim_completion_stream(stream::SimCompletionSpec {
        id,
        model,
        created,
        token_count,
        prompt_tokens,
        stall_after_tokens,
        simulator,
        guard,
    });
    let mut response = Response::new(Body::from_stream(body_stream));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

fn kv_pool_exhausted_response() -> Response {
    let body = json!({
        "error": {
            "message": "The shared KV pool cannot fit this request's prompt tokens; the simulator does not preempt running requests.",
            "type": "server_error",
            "code": "kv_pool_exhausted"
        }
    });
    (StatusCode::INTERNAL_SERVER_ERROR, Json(body)).into_response()
}

fn simulator_unavailable_response() -> Response {
    let body = json!({
        "error": {
            "message": "The simulator queue is unavailable.",
            "type": "server_error",
            "code": "simulator_unavailable"
        }
    });
    (StatusCode::INTERNAL_SERVER_ERROR, Json(body)).into_response()
}

async fn get_stats(State(state): State<MockState>) -> Json<StatsSnapshot> {
    Json(state.stats.snapshot())
}

pub async fn serve(config: Config) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let addr = SocketAddr::from(([0, 0, 0, 0], config.port));
    let listener = TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;

    tracing::info!(
        %local_addr,
        default_token_delay_ms = config.default_token_delay_ms,
        default_token_count = config.default_token_count,
        sim_enabled = config.sim_enabled(),
        sim_parallel = config.sim_parallel,
        sim_decode_tps = ?config.sim_decode_tps,
        sim_prefill_tps = config.sim_prefill_tps,
        kv_pool_tokens = config.kv_pool_tokens,
        "mock-backend listening"
    );

    let app = router(config);
    axum::serve(listener, app).await?;
    Ok(())
}
