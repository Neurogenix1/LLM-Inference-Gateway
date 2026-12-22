use std::convert::Infallible;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use futures::stream::{self, Stream};
use serde_json::json;

use crate::sim::{SimRequestGuard, Simulator};
use crate::stats::ConcurrencyGuard;

/// Parameters for one streamed mock completion.
pub struct CompletionSpec {
    pub id: String,
    pub model: String,
    pub created: u64,
    pub token_delay: Duration,
    pub token_count: usize,
    pub prompt_tokens: u64,
    pub stall_after_tokens: Option<usize>,
}

/// Builds an OpenAI-style SSE completion stream.
///
/// The concurrency guard is stored in the stream state. It is therefore alive
/// exactly while the response body is alive: when the client disconnects and
/// axum drops this stream, the guard decrements the active request count.
pub fn completion_stream(
    guard: ConcurrencyGuard,
    spec: CompletionSpec,
) -> impl Stream<Item = Result<Bytes, Infallible>> + Send + 'static {
    let CompletionSpec {
        id,
        model,
        created,
        token_delay,
        token_count,
        prompt_tokens,
        stall_after_tokens,
    } = spec;
    let state = StreamState {
        _guard: guard,
        id,
        model,
        created,
        token_delay,
        token_count,
        prompt_tokens,
        stall_after_tokens,
        next_token: 0,
        finish_sent: false,
        usage_sent: false,
        done_sent: false,
    };

    stream::unfold(state, |mut state| async move {
        if state
            .stall_after_tokens
            .is_some_and(|limit| state.next_token >= limit)
        {
            // Fault injection: stop producing data but keep the connection
            // open. Pending forever means no EOF, no [DONE], and the guard
            // stays alive until the caller disconnects and axum drops this
            // stream (which also drops `state` and the guard).
            loop {
                std::future::pending::<()>().await;
            }
        }

        if state.next_token < state.token_count {
            // Delay before every token, including the first, so tests can rely
            // on a steady drip of SSE events rather than an initial burst.
            if !state.token_delay.is_zero() {
                tokio::time::sleep(state.token_delay).await;
            }

            let token_index = state.next_token;
            state.next_token += 1;
            let chunk = json!({
                "id": &state.id,
                "object": "chat.completion.chunk",
                "created": state.created,
                "model": &state.model,
                "choices": [{
                    "index": 0,
                    "delta": { "content": format!("tok{token_index} ") },
                    "finish_reason": null
                }]
            });

            return Some((Ok(sse_data(&chunk)), state));
        }

        if !state.finish_sent {
            state.finish_sent = true;
            let chunk = json!({
                "id": &state.id,
                "object": "chat.completion.chunk",
                "created": state.created,
                "model": &state.model,
                "choices": [{
                    "index": 0,
                    "delta": {},
                    "finish_reason": "stop"
                }]
            });

            return Some((Ok(sse_data(&chunk)), state));
        }

        if !state.usage_sent {
            state.usage_sent = true;
            // Final usage chunk with an empty `choices` array, matching the
            // OpenAI streaming protocol when `stream_options.include_usage` is
            // set. `completion_tokens` is the number of tokens actually
            // emitted so far.
            let chunk = json!({
                "id": &state.id,
                "object": "chat.completion.chunk",
                "created": state.created,
                "model": &state.model,
                "choices": [],
                "usage": {
                    "prompt_tokens": state.prompt_tokens,
                    "completion_tokens": state.next_token as u64
                }
            });

            return Some((Ok(sse_data(&chunk)), state));
        }

        if !state.done_sent {
            state.done_sent = true;
            return Some((Ok(Bytes::from_static(b"data: [DONE]\n\n")), state));
        }

        None
    })
}

fn sse_data(value: &serde_json::Value) -> Bytes {
    Bytes::from(format!("data: {value}\n\n"))
}

struct StreamState {
    // Declared as a field so it is dropped together with the stream on normal
    // completion or client disconnect.
    _guard: ConcurrencyGuard,
    id: String,
    model: String,
    created: u64,
    token_delay: Duration,
    token_count: usize,
    prompt_tokens: u64,
    stall_after_tokens: Option<usize>,
    next_token: usize,
    finish_sent: bool,
    usage_sent: bool,
    done_sent: bool,
}

/// Error surfaced when a simulated stream cannot grow its KV lease mid-stream.
/// Yielding an error from the body stream aborts the HTTP response instead of
/// emitting a clean finish chunk, usage chunk, or `[DONE]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimStreamError {
    KvPoolExhausted,
}

impl fmt::Display for SimStreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("kv_pool_exhausted")
    }
}

impl std::error::Error for SimStreamError {}

/// Parameters for one calibrated simulated streamed completion.
pub struct SimCompletionSpec {
    pub id: String,
    pub model: String,
    pub created: u64,
    pub token_count: usize,
    pub prompt_tokens: u64,
    pub stall_after_tokens: Option<usize>,
    pub simulator: Arc<Simulator>,
    pub guard: SimRequestGuard,
}

/// Builds a calibrated OpenAI-style SSE completion stream.
///
/// Timing: the prompt is prefetched for `prompt_tokens / SIM_PREFILL_TPS`
/// before the first token; each subsequent token waits one inter-token
/// interval at the calibrated per-stream rate for the active stream count.
/// KV is grown by one token immediately before each emitted token; if growth
/// fails, the stream yields an error and drops the request guard (freeing
/// prompt KV, generated KV, the active count, and the parallel slot).
pub fn sim_completion_stream(
    spec: SimCompletionSpec,
) -> impl Stream<Item = Result<Bytes, SimStreamError>> + Send + 'static {
    let SimCompletionSpec {
        id,
        model,
        created,
        token_count,
        prompt_tokens,
        stall_after_tokens,
        simulator,
        guard,
    } = spec;
    let state = SimStreamState {
        guard: Some(guard),
        simulator,
        id,
        model,
        created,
        token_count,
        prompt_tokens,
        stall_after_tokens,
        next_token: 0,
        prefilled: false,
        finish_sent: false,
        usage_sent: false,
        done_sent: false,
        aborted: false,
    };

    stream::unfold(state, |mut state| async move {
        if state.aborted {
            return None;
        }
        if state
            .stall_after_tokens
            .is_some_and(|limit| state.next_token >= limit)
        {
            loop {
                std::future::pending::<()>().await;
            }
        }

        if state.next_token < state.token_count {
            if !state.prefilled {
                let delay = state.simulator.prefill_delay(state.prompt_tokens);
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                state.prefilled = true;
            } else {
                let delay = state.simulator.decode_delay();
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
            }

            let limit = state.simulator.kv_pool_tokens();
            let grow_result = match state.guard.as_mut() {
                Some(guard) => guard.grow_kv(limit),
                None => Err(crate::stats::KvExhausted),
            };
            if grow_result.is_err() {
                // Drop the guard before surfacing the error so slot/KV/current
                // are released immediately when the body stream is aborted.
                drop(state.guard.take());
                state.aborted = true;
                return Some((Err(SimStreamError::KvPoolExhausted), state));
            }

            let token_index = state.next_token;
            state.next_token += 1;
            let chunk = json!({
                "id": &state.id,
                "object": "chat.completion.chunk",
                "created": state.created,
                "model": &state.model,
                "choices": [{
                    "index": 0,
                    "delta": { "content": format!("tok{token_index} ") },
                    "finish_reason": null
                }]
            });
            return Some((Ok(sse_data(&chunk)), state));
        }

        if !state.finish_sent {
            state.finish_sent = true;
            let chunk = json!({
                "id": &state.id,
                "object": "chat.completion.chunk",
                "created": state.created,
                "model": &state.model,
                "choices": [{
                    "index": 0,
                    "delta": {},
                    "finish_reason": "stop"
                }]
            });
            return Some((Ok(sse_data(&chunk)), state));
        }

        if !state.usage_sent {
            state.usage_sent = true;
            let chunk = json!({
                "id": &state.id,
                "object": "chat.completion.chunk",
                "created": state.created,
                "model": &state.model,
                "choices": [],
                "usage": {
                    "prompt_tokens": state.prompt_tokens,
                    "completion_tokens": state.next_token as u64
                }
            });
            return Some((Ok(sse_data(&chunk)), state));
        }

        if !state.done_sent {
            state.done_sent = true;
            return Some((Ok(Bytes::from_static(b"data: [DONE]\n\n")), state));
        }

        None
    })
}

struct SimStreamState {
    guard: Option<SimRequestGuard>,
    simulator: Arc<Simulator>,
    id: String,
    model: String,
    created: u64,
    token_count: usize,
    prompt_tokens: u64,
    stall_after_tokens: Option<usize>,
    next_token: usize,
    prefilled: bool,
    finish_sent: bool,
    usage_sent: bool,
    done_sent: bool,
    aborted: bool,
}

/// Parameters for one calibrated simulated non-streaming completion.
pub struct SimNonStreamSpec {
    pub token_count: usize,
    pub prompt_tokens: u64,
    pub stall_after_tokens: Option<usize>,
    pub simulator: Arc<Simulator>,
    pub guard: SimRequestGuard,
    pub body: Bytes,
}

/// Builds the non-streaming simulated body stream. Generation delays and KV
/// growth happen before the single JSON body chunk is yielded, matching the
/// existing mock's non-streaming timeout/stall behavior; a growth failure
/// surfaces as a body stream error.
pub fn sim_non_stream_body(
    spec: SimNonStreamSpec,
) -> impl Stream<Item = Result<Bytes, SimStreamError>> + Send + 'static {
    let SimNonStreamSpec {
        token_count,
        prompt_tokens,
        stall_after_tokens,
        simulator,
        guard,
        body,
    } = spec;
    stream::once(async move {
        let mut guard = guard;
        if token_count > 0 {
            let prefill = simulator.prefill_delay(prompt_tokens);
            if !prefill.is_zero() {
                tokio::time::sleep(prefill).await;
            }
        }
        for token_index in 0..token_count {
            if stall_after_tokens.is_some_and(|limit| token_index >= limit) {
                loop {
                    std::future::pending::<()>().await;
                }
            }
            if token_index > 0 {
                let delay = simulator.decode_delay();
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
            }
            guard
                .grow_kv(simulator.kv_pool_tokens())
                .map_err(|_| SimStreamError::KvPoolExhausted)?;
        }
        if stall_after_tokens.is_some_and(|limit| token_count >= limit) {
            loop {
                std::future::pending::<()>().await;
            }
        }
        Ok::<Bytes, SimStreamError>(body)
    })
}
