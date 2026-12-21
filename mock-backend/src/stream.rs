use std::convert::Infallible;
use std::time::Duration;

use axum::body::Bytes;
use futures::stream::{self, Stream};
use serde_json::json;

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
