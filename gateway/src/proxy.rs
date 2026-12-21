use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::header::{ACCEPT, AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::stream::{self, BoxStream, Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::time::{sleep_until, Instant, Sleep};

use crate::limiter::{LimiterError, SlotPermit};
use crate::metrics::{Metrics, SlotOutcome};
use crate::AppState;

/// Seconds advertised in `Retry-After` when the wait queue is full or a
/// request times out waiting for gateway capacity. Capacity frees up as soon
/// as an active stream ends, so one second is a safe hint.
const RETRY_AFTER_SECONDS: &str = "1";

/// Matches Tokio's own sleep cap (roughly 30 years) so a huge configured
/// timeout cannot overflow `Instant` addition when the idle deadline is reset.
const MAX_SLEEP: Duration = Duration::from_secs(86_400 * 365 * 30);

/// Upper bound on a single buffered SSE line inspected for usage. Usage chunks
/// are tiny; if an upstream sends a giant line without a newline we stop
/// tracking usage instead of buffering unbounded data in memory.
const MAX_USAGE_LINE_BYTES: usize = 64 * 1024;

/// Proxies a chat completion request and streams the backend response through.
///
/// The request is buffered, validated, and token-counted before any capacity
/// permit is taken. Once admitted, the slot permit (together with its token
/// permits, when token limiting is enabled) is moved into the response body
/// stream, so it is released only when the stream ends, errors, times out, or
/// is dropped because the downstream client disconnected. Every admitted
/// release is classified exactly once; requests that leave before admission
/// never acquire a `SlotPermit` and record no slot outcome.
pub async fn chat_completions(State(state): State<AppState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();

    // Buffer the request body up to MAX_BODY_BYTES so it can be validated and
    // token-counted before any queue, slot, or token permit is acquired.
    let body_bytes = match read_body_limited(body, state.config.max_body_bytes).await {
        Ok(bytes) => bytes,
        Err(BodyReadError::TooLarge) => {
            state.metrics.record_oversize_rejected();
            return body_too_large_response();
        }
        Err(BodyReadError::Read(message)) => {
            tracing::debug!(%message, "failed to read request body");
            return invalid_request_response("Failed to read the request body.");
        }
    };

    let mut forwarded: Value = match serde_json::from_slice(&body_bytes) {
        Ok(value) => value,
        Err(error) => {
            tracing::debug!(%error, "invalid JSON request body");
            return invalid_request_response("Request body must be valid JSON.");
        }
    };

    let Some(object) = forwarded.as_object() else {
        return invalid_request_response("Request body must be a JSON object.");
    };
    let Some(messages) = object.get("messages") else {
        return invalid_request_response("Request body must include a `messages` array.");
    };
    let Some(messages) = messages.as_array() else {
        return invalid_request_response("`messages` must be an array.");
    };

    let message_count = messages.len();
    let prompt_texts = match collect_prompt_texts(messages) {
        Ok(texts) => texts,
        Err(message) => return invalid_request_response(&message),
    };

    // output_cap = request `max_tokens` if present, else `max_completion_tokens`
    // if present, else the configured default, always clamped to
    // MAX_OUTPUT_TOKENS. Both fields use the same positive-integer validation;
    // `max_tokens` wins if both are present.
    let max_tokens = match object.get("max_tokens") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_u64() {
            Some(tokens) if tokens >= 1 => Some(tokens),
            _ => return invalid_request_response("`max_tokens` must be a positive integer."),
        },
    };
    let max_completion_tokens = match object.get("max_completion_tokens") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_u64() {
            Some(tokens) if tokens >= 1 => Some(tokens),
            _ => {
                return invalid_request_response(
                    "`max_completion_tokens` must be a positive integer.",
                )
            }
        },
    };
    let output_cap = match max_tokens.or(max_completion_tokens) {
        Some(requested) => requested.min(state.config.max_output_tokens as u64) as usize,
        None => state
            .config
            .default_max_output_tokens
            .min(state.config.max_output_tokens),
    };

    // Capture the tools array (if any) so its compact JSON token count can be
    // added to prompt_tokens in the same blocking token-counting task.
    let tools = match object.get("tools") {
        Some(value @ Value::Array(_)) => Some(value.clone()),
        _ => None,
    };

    // OpenAI treats an absent or null `stream` as false; only a JSON `true`
    // opts into SSE streaming. Non-streaming requests use the buffered path.
    let stream = matches!(object.get("stream"), Some(Value::Bool(true)));

    // Ask the streaming backend to report real usage in the final SSE chunk.
    // Existing stream_options keys are preserved; a non-object value is
    // replaced. Non-streaming requests do NOT get stream_options added: they
    // return one JSON body whose usage is parsed below instead.
    if let Some(object) = forwarded.as_object_mut() {
        // WHY always pin max_tokens and remove max_completion_tokens: the token
        // reservation is computed from output_cap. If the backend could see a
        // larger limit (or no limit at all), it could emit more tokens than
        // were reserved; a reservation the backend can exceed protects nothing.
        object.insert("max_tokens".to_string(), json!(output_cap));
        object.remove("max_completion_tokens");

        if stream {
            match object.get_mut("stream_options") {
                Some(Value::Object(options)) => {
                    options.insert("include_usage".to_string(), Value::Bool(true));
                }
                _ => {
                    object.insert(
                        "stream_options".to_string(),
                        json!({ "include_usage": true }),
                    );
                }
            }
        }
    }

    let forwarded_body = match serde_json::to_vec(&forwarded) {
        Ok(bytes) => Bytes::from(bytes),
        Err(error) => {
            tracing::error!(%error, "failed to serialize forwarded request");
            return internal_error_response();
        }
    };

    // WHY spawn_blocking: tokenization is CPU-bound (Hugging Face tokenizers
    // run normalization and regex pre-tokenization over the entire prompt).
    // Running it inline on a Tokio worker thread would stall other requests'
    // streams while counting, so it is offloaded to the blocking pool.
    let token_counter = state.token_counter.clone();
    let overhead = state.config.per_message_overhead;
    let prompt_tokens = match tokio::task::spawn_blocking(move || {
        let mut total = overhead.saturating_mul(message_count);
        for text in &prompt_texts {
            total = total.saturating_add(token_counter.count(text));
        }
        if let Some(tools) = &tools {
            // Count the compact JSON serialization of the tools array without
            // any per-message overhead, matching what the backend receives.
            match serde_json::to_string(tools) {
                Ok(serialized) => {
                    total = total.saturating_add(token_counter.count(&serialized));
                }
                Err(error) => {
                    tracing::warn!(%error, "failed to serialize tools for token counting");
                }
            }
        }
        total
    })
    .await
    {
        Ok(tokens) => tokens,
        Err(error) => {
            tracing::error!(%error, "token counting task failed");
            return internal_error_response();
        }
    };

    let reservation = prompt_tokens.saturating_add(output_cap);

    // WHY reject before acquiring permits: a reservation over the backend
    // context can never be served even if the gateway has a slot free, so
    // reject with 413 before submitting to the scheduler and before touching
    // the backend. This works even when TOKEN_BUDGET=0. Checked before the
    // token budget because when both limits are configured the context cap is
    // the tighter per-request physical limit.
    let backend_context_tokens = state.config.backend_context_tokens;
    if backend_context_tokens > 0 && reservation > backend_context_tokens {
        state.metrics.record_context_rejected();
        return context_exceeded_response();
    }

    // WHY reject before acquiring permits: if the reservation exceeds the
    // whole token budget it could never be admitted, so reject with 413 before
    // submitting to the scheduler and before touching the backend. The limiter
    // and scheduler core also enforce this invariant as defense in depth
    // (LimiterError::TooLarge).
    let token_budget = state.config.token_budget;
    if token_budget > 0 && reservation > token_budget as usize {
        state.metrics.record_oversize_rejected();
        return request_too_large_response();
    }
    let reservation_for_limiter = if token_budget > 0 {
        // Safe: the check above guarantees reservation <= token_budget <= u32::MAX.
        reservation as u32
    } else {
        0
    };

    let slot = match state
        .limiter
        .acquire_with_reservation(reservation_for_limiter)
        .await
    {
        Ok(slot) => slot,
        Err(LimiterError::QueueFull) => {
            tracing::debug!("rejecting request because the wait queue is full");
            return queue_full_response();
        }
        Err(LimiterError::WaitTimeout) => {
            tracing::debug!("request timed out waiting for gateway capacity");
            return queue_wait_timeout_response();
        }
        Err(LimiterError::TooLarge) => {
            // Defense in depth: the pre-check above should catch this first.
            // If the limiter still reports TooLarge, return the same 413 and
            // increment the oversize counter exactly once for this request.
            state.metrics.record_oversize_rejected();
            return request_too_large_response();
        }
        Err(LimiterError::Closed) => return limiter_closed_response(),
    };

    // Forward only the headers a chat completion backend needs. Hop-by-hop
    // headers and Content-Length are left to reqwest, which frames the request
    // body it actually sends.
    let mut upstream_headers = HeaderMap::new();
    for name in [CONTENT_TYPE, ACCEPT, AUTHORIZATION] {
        if let Some(value) = parts.headers.get(&name) {
            upstream_headers.insert(name, value.clone());
        }
    }
    if !upstream_headers.contains_key(CONTENT_TYPE) {
        upstream_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    }

    if !stream {
        return forward_non_streaming(
            &state,
            slot,
            upstream_headers,
            forwarded_body,
            prompt_tokens,
            reservation,
        )
        .await;
    }

    let send = state
        .client
        .post(state.config.chat_completions_url())
        .headers(upstream_headers)
        .body(forwarded_body)
        .send();

    // Bound only the wait for response headers. If the timeout fires,
    // `tokio::time::timeout` has already dropped the `send` future, cancelling
    // the upstream request before the slot (and its token permits) is released
    // and classified.
    let upstream = match tokio::time::timeout(state.config.header_timeout, send).await {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            tracing::warn!(%error, "upstream request failed");
            // The send future has finished with an error, so the failed
            // upstream attempt is over; now release and classify the slot.
            slot.release(SlotOutcome::UpstreamError);
            return upstream_error_response();
        }
        Err(_elapsed) => {
            tracing::warn!(
                header_timeout_ms = state.config.header_timeout.as_millis() as u64,
                "upstream header timeout"
            );
            slot.release(SlotOutcome::Timeout);
            return header_timeout_response();
        }
    };

    let status = upstream.status();
    let mut response_headers = HeaderMap::new();
    for name in [CONTENT_TYPE, CACHE_CONTROL] {
        if let Some(value) = upstream.headers().get(&name) {
            response_headers.insert(name, value.clone());
        }
    }

    // Moving the permit into the body stream is what ties slot ownership (and
    // its token reservation) to the lifetime of the response: if the client
    // disconnects, axum drops the body stream, which cancels the upstream
    // response and releases the permits. Non-2xx responses are still streamed
    // through unchanged, but are classified as UpstreamError on normal EOF.
    let guarded_stream = GuardedStream::new(
        upstream.bytes_stream().boxed(),
        slot,
        state.config.idle_timeout,
        state.metrics.clone(),
        prompt_tokens as u64,
        reservation as u64,
        status.is_success(),
    );

    let mut response = Response::new(Body::from_stream(guarded_stream));
    *response.status_mut() = status;
    *response.headers_mut() = response_headers;
    response
}

/// Forwards one non-streaming completion request under a single total deadline
/// covering response headers and the full buffered body.
///
/// The upstream body is buffered up to `MAX_RESPONSE_BYTES`; the slot and token
/// reservation stay held until the body completes, errors, times out, or the
/// downstream client disconnects. On every path the upstream response stream is
/// dropped before the slot is released.
async fn forward_non_streaming(
    state: &AppState,
    slot: SlotPermit,
    upstream_headers: HeaderMap,
    forwarded_body: Bytes,
    prompt_tokens: usize,
    reservation: usize,
) -> Response {
    // One deadline covers both waiting for headers and reading the full body.
    // A non-streaming request has no incremental response to return, so a
    // partial or stalled body is not useful to the client.
    let deadline = deadline_after(state.config.nonstream_timeout);
    let send = state
        .client
        .post(state.config.chat_completions_url())
        .headers(upstream_headers)
        .body(forwarded_body)
        .send();

    let upstream = match tokio::time::timeout_at(deadline, send).await {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            tracing::warn!(%error, "non-streaming upstream request failed");
            slot.release(SlotOutcome::UpstreamError);
            return upstream_error_response();
        }
        Err(_elapsed) => {
            tracing::warn!(
                nonstream_timeout_ms = state.config.nonstream_timeout.as_millis() as u64,
                "non-streaming backend deadline exceeded while waiting for headers"
            );
            // timeout_at dropped the send future before this branch, so the
            // upstream attempt is already cancelled.
            slot.release(SlotOutcome::Timeout);
            return nonstream_timeout_response();
        }
    };

    let status = upstream.status();
    let content_type = upstream.headers().get(CONTENT_TYPE).cloned();
    let cache_control = upstream.headers().get(CACHE_CONTROL).cloned();

    // Keep the upstream body stream and slot together so a client disconnect
    // cancels the upstream stream before releasing capacity, matching
    // GuardedStream's invariant.
    let mut buffered = BufferedUpstream::new(upstream.bytes_stream().boxed(), slot);
    let max_response_bytes = state.config.max_response_bytes;
    let read = tokio::time::timeout_at(
        deadline,
        read_body_stream_limited(&mut buffered.inner, max_response_bytes),
    )
    .await;

    let body_bytes = match read {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(BodyReadError::TooLarge)) => {
            tracing::warn!(
                max_response_bytes,
                "non-streaming backend response exceeded MAX_RESPONSE_BYTES"
            );
            // Drop the upstream stream before releasing the slot.
            buffered.finish(SlotOutcome::UpstreamError);
            return response_too_large_response();
        }
        Ok(Err(BodyReadError::Read(message))) => {
            tracing::warn!(%message, "failed to read non-streaming backend response body");
            buffered.finish(SlotOutcome::UpstreamError);
            return upstream_error_response();
        }
        Err(_elapsed) => {
            tracing::warn!(
                nonstream_timeout_ms = state.config.nonstream_timeout.as_millis() as u64,
                "non-streaming backend deadline exceeded while reading response body"
            );
            buffered.finish(SlotOutcome::Timeout);
            return nonstream_timeout_response();
        }
    };

    if status.is_success() {
        // Usage/estimation/waste metrics have the same semantics as streaming:
        // only a complete 2xx response with a valid usage object records real
        // usage; a 2xx body without usable usage increments usage_missing.
        match parse_usage_json(&body_bytes) {
            Some(usage) => state.metrics.record_usage(
                prompt_tokens as u64,
                reservation as u64,
                usage.prompt_tokens,
                usage.completion_tokens,
            ),
            None => state.metrics.record_usage_missing(),
        }
        // Record metrics before releasing the slot so a settled in_flight
        // implies settled usage metrics.
        buffered.finish(SlotOutcome::Completed);
    } else {
        // Non-2xx bodies are returned unchanged but never inspected for usage.
        buffered.finish(SlotOutcome::UpstreamError);
    }

    let mut response = Response::new(Body::from(body_bytes));
    *response.status_mut() = status;
    if let Some(content_type) = content_type {
        response.headers_mut().insert(CONTENT_TYPE, content_type);
    }
    if let Some(cache_control) = cache_control {
        response.headers_mut().insert(CACHE_CONTROL, cache_control);
    }
    response
}

/// Owns the upstream response body stream and the slot permit for the
/// buffered non-streaming path.
///
/// Field order and the explicit `finish`/`Drop` paths guarantee the upstream
/// stream is dropped (cancelling the backend request) before capacity is
/// released to the scheduler.
struct BufferedUpstream {
    inner: BoxStream<'static, Result<Bytes, reqwest::Error>>,
    slot: Option<SlotPermit>,
}

impl BufferedUpstream {
    fn new(inner: BoxStream<'static, Result<Bytes, reqwest::Error>>, slot: SlotPermit) -> Self {
        Self {
            inner,
            slot: Some(slot),
        }
    }

    fn finish(&mut self, outcome: SlotOutcome) {
        if self.slot.is_some() {
            // Explicitly drop the upstream body stream before releasing the
            // slot so cancellation happens first on every terminal path.
            drop(std::mem::replace(
                &mut self.inner,
                stream::empty::<Result<Bytes, reqwest::Error>>().boxed(),
            ));
            if let Some(slot) = self.slot.take() {
                slot.release(outcome);
            }
        }
    }
}

impl Drop for BufferedUpstream {
    fn drop(&mut self) {
        // Reaching Drop with a slot still held means the handler future was
        // cancelled by a downstream client disconnect before a terminal path
        // classified the release. Cancel upstream first, then count Cancelled.
        self.finish(SlotOutcome::Cancelled);
    }
}

async fn read_body_stream_limited(
    stream: &mut BoxStream<'static, Result<Bytes, reqwest::Error>>,
    limit: usize,
) -> Result<Bytes, BodyReadError> {
    let mut buffer: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| BodyReadError::Read(error.to_string()))?;
        if buffer.len().saturating_add(chunk.len()) > limit {
            return Err(BodyReadError::TooLarge);
        }
        buffer.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(buffer))
}

fn parse_usage_json(bytes: &[u8]) -> Option<Usage> {
    serde_json::from_slice::<UsageEnvelope>(bytes)
        .ok()
        .and_then(|envelope| envelope.usage)
}

/// Collects the individual strings that contribute to `prompt_tokens`.
///
/// Each string is counted separately, matching the existing per-message
/// counting: string content, each supported content-array `text` part, and
/// each tool call's function name and arguments string. Unsupported content
/// part types are rejected instead of silently under-counting tokens.
fn collect_prompt_texts(messages: &[Value]) -> Result<Vec<String>, String> {
    let mut texts = Vec::with_capacity(messages.len());

    for (message_index, message) in messages.iter().enumerate() {
        let Some(object) = message.as_object() else {
            return Err(format!("`messages[{message_index}]` must be an object."));
        };

        let tool_calls = match object.get("tool_calls") {
            None | Some(Value::Null) => None,
            Some(Value::Array(calls)) => Some(calls.as_slice()),
            Some(_) => {
                return Err(format!(
                    "`messages[{message_index}].tool_calls` must be an array when present."
                ));
            }
        };

        match object.get("content") {
            Some(Value::String(content)) => texts.push(content.clone()),
            Some(Value::Array(parts)) => {
                for (part_index, part) in parts.iter().enumerate() {
                    let Some(part) = part.as_object() else {
                        return Err(format!(
                            "`messages[{message_index}].content[{part_index}]` must be an object."
                        ));
                    };
                    let part_type = part.get("type").and_then(Value::as_str);
                    if part_type != Some("text") {
                        let found = part_type.unwrap_or("missing");
                        return Err(format!(
                            "Unsupported content part type `{found}` in `messages[{message_index}].content[{part_index}]`; only `text` parts are supported."
                        ));
                    }
                    let Some(text) = part.get("text").and_then(Value::as_str) else {
                        return Err(format!(
                            "`messages[{message_index}].content[{part_index}]` with type `text` must have a string `text` field."
                        ));
                    };
                    texts.push(text.to_string());
                }
            }
            // WHY: OpenAI assistant tool-call messages may set content to null
            // or omit it entirely. Their prompt contribution is the tool call
            // function names/arguments below; per-message overhead still
            // applies to this message.
            Some(Value::Null) | None if tool_calls.is_some() => {}
            Some(_) | None => {
                return Err(format!(
                    "`messages[{message_index}].content` must be a string or an array of `text` parts (null or missing content is only allowed when `tool_calls` is present)."
                ));
            }
        }

        if let Some(calls) = tool_calls {
            for (call_index, call) in calls.iter().enumerate() {
                let Some(call) = call.as_object() else {
                    return Err(format!(
                        "`messages[{message_index}].tool_calls[{call_index}]` must be an object."
                    ));
                };
                let Some(function) = call.get("function").and_then(Value::as_object) else {
                    return Err(format!(
                        "`messages[{message_index}].tool_calls[{call_index}].function` must be an object."
                    ));
                };
                let Some(name) = function.get("name").and_then(Value::as_str) else {
                    return Err(format!(
                        "`messages[{message_index}].tool_calls[{call_index}].function.name` must be a string."
                    ));
                };
                let Some(arguments) = function.get("arguments").and_then(Value::as_str) else {
                    return Err(format!(
                        "`messages[{message_index}].tool_calls[{call_index}].function.arguments` must be a string."
                    ));
                };
                texts.push(name.to_string());
                texts.push(arguments.to_string());
            }
        }
    }

    Ok(texts)
}

enum BodyReadError {
    TooLarge,
    Read(String),
}

/// Reads the request body incrementally, failing as soon as the buffered bytes
/// would exceed `limit`.
async fn read_body_limited(body: Body, limit: usize) -> Result<Bytes, BodyReadError> {
    let mut stream = body.into_data_stream();
    let mut buffer: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| BodyReadError::Read(error.to_string()))?;
        if buffer.len().saturating_add(chunk.len()) > limit {
            return Err(BodyReadError::TooLarge);
        }
        buffer.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(buffer))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
struct Usage {
    prompt_tokens: u64,
    completion_tokens: u64,
}

#[derive(Debug, Deserialize)]
struct UsageEnvelope {
    #[serde(default)]
    usage: Option<Usage>,
}

/// Best-effort, bounded parser for usage objects in SSE `data:` lines.
///
/// It is fed chunks synchronously from `GuardedStream` and never returns an
/// error, so malformed data can never fail or delay the forwarded stream.
#[derive(Debug, Default)]
struct UsageTracker {
    buffer: Vec<u8>,
    usage: Option<Usage>,
    overflowed: bool,
}

impl UsageTracker {
    fn feed(&mut self, chunk: &[u8]) {
        if self.overflowed {
            return;
        }
        self.buffer.extend_from_slice(chunk);
        while let Some(position) = self.buffer.iter().position(|&byte| byte == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=position).collect();
            line.pop(); // trailing '\n'
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            self.process_line(&line);
        }
        if self.buffer.len() > MAX_USAGE_LINE_BYTES {
            // A single SSE line this large is not a usage chunk we need to
            // buffer; stop tracking rather than grow memory without bound.
            // The response stream itself is unaffected.
            self.overflowed = true;
            self.buffer.clear();
        }
    }

    fn process_line(&mut self, line: &[u8]) {
        let Some(data) = line.strip_prefix(b"data:") else {
            return;
        };
        let data = data.strip_prefix(b" ").unwrap_or(data);
        if data == b"[DONE]" {
            return;
        }
        // Best-effort: malformed JSON or unexpected usage shapes are ignored.
        let Ok(envelope) = serde_json::from_slice::<UsageEnvelope>(data) else {
            return;
        };
        if let Some(usage) = envelope.usage {
            self.usage = Some(usage);
        }
    }

    fn usage(&self) -> Option<Usage> {
        self.usage
    }
}

/// Error surfaced by the response body stream. Upstream failures are mapped to
/// `Upstream`; an idle upstream produces `IdleTimeout`. Both abort the client
/// response stream with an error rather than looking like a clean EOF.
#[derive(Debug)]
enum StreamError {
    Upstream(reqwest::Error),
    IdleTimeout,
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Upstream(error) => write!(f, "upstream stream error: {error}"),
            Self::IdleTimeout => f.write_str("upstream stream idle timeout"),
        }
    }
}

impl Error for StreamError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Upstream(error) => Some(error),
            Self::IdleTimeout => None,
        }
    }
}

/// Streams backend chunks to the client while owning the concurrency slot and
/// token reservation, and tracks usage best-effort.
struct GuardedStream {
    // Field order is deliberate: if this stream is dropped while `slot` is
    // still held, `inner` (the upstream response stream) is dropped first,
    // cancelling the backend request, before `slot` releases its token
    // reservation and slot to the scheduler. Error and timeout paths below also
    // cancel `inner` before releasing the slot, and the explicit Drop impl
    // preserves the same invariant.
    inner: BoxStream<'static, Result<Bytes, reqwest::Error>>,
    slot: Option<SlotPermit>,
    idle_timeout: Duration,
    // Pinned in place so resetting the idle deadline on every chunk never moves
    // the timer; it is polled alongside the upstream stream.
    idle_deadline: Pin<Box<Sleep>>,
    metrics: Arc<Metrics>,
    estimated_prompt_tokens: u64,
    reservation: u64,
    usage_tracker: UsageTracker,
    /// False when the upstream response status was not 2xx. The body is still
    /// forwarded unchanged, but normal EOF is classified as `UpstreamError`
    /// and usage metrics (including `usage_missing_total`) are left untouched.
    upstream_success: bool,
}

impl GuardedStream {
    fn new(
        inner: BoxStream<'static, Result<Bytes, reqwest::Error>>,
        slot: SlotPermit,
        idle_timeout: Duration,
        metrics: Arc<Metrics>,
        estimated_prompt_tokens: u64,
        reservation: u64,
        upstream_success: bool,
    ) -> Self {
        let idle_deadline = Box::pin(sleep_until(deadline_after(idle_timeout)));
        Self {
            inner,
            slot: Some(slot),
            idle_timeout,
            idle_deadline,
            metrics,
            estimated_prompt_tokens,
            reservation,
            usage_tracker: UsageTracker::default(),
            upstream_success,
        }
    }

    /// Replaces and immediately drops the current upstream stream so the
    /// backend request is cancelled before the slot permit is released. This
    /// keeps error/timeout paths consistent with the field-order invariant
    /// above: `inner` must be gone before `slot` can become reusable.
    fn cancel_upstream(&mut self) {
        drop(std::mem::replace(
            &mut self.inner,
            stream::empty::<Result<Bytes, reqwest::Error>>().boxed(),
        ));
    }
}

impl Drop for GuardedStream {
    fn drop(&mut self) {
        // `Drop::drop` runs before fields are dropped. If the slot is still
        // held, the stream was abandoned before any terminal event (a client
        // disconnect). Cancel upstream explicitly first, then release and
        // count the slot as cancelled, matching the inner-before-slot order.
        if self.slot.is_some() {
            self.cancel_upstream();
            if let Some(slot) = self.slot.take() {
                slot.release(SlotOutcome::Cancelled);
            }
        }
    }
}

impl Stream for GuardedStream {
    type Item = Result<Bytes, StreamError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();

        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                // Usage tracking is synchronous and best-effort: it cannot
                // fail or await, so the chunk is forwarded immediately. Bodies
                // of non-2xx responses are forwarded unchanged but never
                // inspected for usage.
                if this.upstream_success {
                    this.usage_tracker.feed(&chunk);
                }
                // Any chunk proves the upstream is alive; restart the idle
                // window so only a silent gap of `idle_timeout` trips it.
                this.idle_deadline
                    .as_mut()
                    .reset(deadline_after(this.idle_timeout));
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(error))) => {
                // Cancel the failed upstream before releasing the slot,
                // matching the field-order invariant.
                this.cancel_upstream();
                if let Some(slot) = this.slot.take() {
                    slot.release(SlotOutcome::UpstreamError);
                }
                Poll::Ready(Some(Err(StreamError::Upstream(error))))
            }
            Poll::Ready(None) => {
                // Normal EOF of a 2xx response is the only path counted as
                // completed and the only path where usage/estimation/waste
                // metrics are recorded; error, timeout, and cancellation paths
                // must not attribute partial usage. Metrics are recorded
                // before releasing the slot so a settled `in_flight` implies
                // settled usage metrics.
                //
                // Normal EOF of a non-2xx response is still a clean stream
                // end for the client (body passed through unchanged), but the
                // request failed upstream: classify it as UpstreamError and do
                // not touch usage metrics or usage_missing_total.
                if let Some(slot) = this.slot.take() {
                    if this.upstream_success {
                        match this.usage_tracker.usage() {
                            Some(usage) => this.metrics.record_usage(
                                this.estimated_prompt_tokens,
                                this.reservation,
                                usage.prompt_tokens,
                                usage.completion_tokens,
                            ),
                            None => this.metrics.record_usage_missing(),
                        }
                        slot.release(SlotOutcome::Completed);
                    } else {
                        slot.release(SlotOutcome::UpstreamError);
                    }
                }
                Poll::Ready(None)
            }
            Poll::Pending => {
                // No upstream chunk is ready; wait for either the upstream
                // waker or the idle deadline. The deadline was reset when the
                // most recent chunk arrived (or when the stream was created).
                match this.idle_deadline.as_mut().poll(cx) {
                    Poll::Ready(()) => {
                        // The upstream stalled for longer than `idle_timeout`.
                        // Cancel it before releasing the slot, matching the
                        // field-order invariant, then surface a stream error.
                        this.cancel_upstream();
                        if let Some(slot) = this.slot.take() {
                            slot.release(SlotOutcome::Timeout);
                        }
                        Poll::Ready(Some(Err(StreamError::IdleTimeout)))
                    }
                    Poll::Pending => Poll::Pending,
                }
            }
        }
    }
}

fn deadline_after(timeout: Duration) -> Instant {
    Instant::now() + timeout.min(MAX_SLEEP)
}

fn error_response(status: StatusCode, error_type: &str, code: &str, message: &str) -> Response {
    let body = json!({
        "error": {
            "message": message,
            "type": error_type,
            "code": code
        }
    });

    (status, Json(body)).into_response()
}

fn invalid_request_response(message: &str) -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        "invalid_request",
        message,
    )
}

fn body_too_large_response() -> Response {
    error_response(
        StatusCode::PAYLOAD_TOO_LARGE,
        "invalid_request_error",
        "body_too_large",
        "The request body exceeds the gateway's MAX_BODY_BYTES limit.",
    )
}

fn request_too_large_response() -> Response {
    error_response(
        StatusCode::PAYLOAD_TOO_LARGE,
        "invalid_request_error",
        "request_too_large",
        "The request's token reservation exceeds the gateway's TOKEN_BUDGET.",
    )
}

fn context_exceeded_response() -> Response {
    error_response(
        StatusCode::PAYLOAD_TOO_LARGE,
        "invalid_request_error",
        "context_exceeded",
        "The request's token reservation exceeds the gateway's BACKEND_CONTEXT_TOKENS limit.",
    )
}

fn response_too_large_response() -> Response {
    error_response(
        StatusCode::BAD_GATEWAY,
        "upstream_error",
        "response_too_large",
        "The inference backend response exceeded the gateway's MAX_RESPONSE_BYTES limit.",
    )
}

fn internal_error_response() -> Response {
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "server_error",
        "internal_error",
        "The gateway failed to process the request.",
    )
}

fn queue_full_response() -> Response {
    let body = json!({
        "error": {
            "message": "The gateway wait queue is full; retry shortly.",
            "type": "rate_limit_error",
            "code": "queue_full"
        }
    });

    (
        StatusCode::TOO_MANY_REQUESTS,
        [(RETRY_AFTER, RETRY_AFTER_SECONDS)],
        Json(body),
    )
        .into_response()
}

fn queue_wait_timeout_response() -> Response {
    let body = json!({
        "error": {
            "message": "The request timed out waiting for gateway capacity; retry shortly.",
            "type": "timeout_error",
            "code": "queue_wait_timeout"
        }
    });

    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(RETRY_AFTER, RETRY_AFTER_SECONDS)],
        Json(body),
    )
        .into_response()
}

fn limiter_closed_response() -> Response {
    let body = json!({
        "error": {
            "message": "The gateway limiter is closed.",
            "type": "server_error",
            "code": "limiter_closed"
        }
    });

    (StatusCode::SERVICE_UNAVAILABLE, Json(body)).into_response()
}

fn header_timeout_response() -> Response {
    let body = json!({
        "error": {
            "message": "The inference backend did not send response headers in time.",
            "type": "timeout_error",
            "code": "backend_timeout"
        }
    });

    (StatusCode::GATEWAY_TIMEOUT, Json(body)).into_response()
}

fn nonstream_timeout_response() -> Response {
    let body = json!({
        "error": {
            "message": "The inference backend did not complete the response in time.",
            "type": "timeout_error",
            "code": "backend_timeout"
        }
    });

    (StatusCode::GATEWAY_TIMEOUT, Json(body)).into_response()
}

fn upstream_error_response() -> Response {
    let body = json!({
        "error": {
            "message": "Failed to reach the inference backend.",
            "type": "upstream_error",
            "code": "backend_unavailable"
        }
    });

    (StatusCode::BAD_GATEWAY, Json(body)).into_response()
}
