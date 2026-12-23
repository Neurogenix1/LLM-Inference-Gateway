use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Client, Response};
use serde::Serialize;
use serde_json::{json, Value};
use tokio::time::Instant;

use crate::workload::RequestClass;

const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    ExplicitReject,
    Failure,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::ExplicitReject => "explicit_reject",
            Self::Failure => "failure",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestRecord {
    pub seq: usize,
    pub class: RequestClass,
    pub unique_token: String,
    pub scheduled_ms: f64,
    pub send_ms: f64,
    pub status: Option<u16>,
    pub error_code: Option<String>,
    pub outcome: Outcome,
    pub ttft_ms: Option<f64>,
    pub total_ms: f64,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub saw_content: bool,
    pub error_message: Option<String>,
}

#[derive(Debug)]
pub struct RequestRuntime {
    pub url: String,
    pub model: String,
    pub timeout: Duration,
}

#[derive(Debug)]
pub struct RequestMeta {
    pub seq: usize,
    pub class: RequestClass,
    pub unique_token: String,
    pub scheduled_ms: f64,
    pub prompt: String,
    pub max_tokens: usize,
}

#[derive(Debug, Default)]
struct Progress {
    status: Option<u16>,
    ttft_ms: Option<f64>,
    usage: Option<(u64, u64)>,
    saw_done: bool,
    saw_content: bool,
}

#[derive(Debug)]
struct RequestFailure {
    outcome: Outcome,
    code: String,
    message: Option<String>,
}

fn failure(code: &str, message: Option<String>) -> RequestFailure {
    RequestFailure {
        outcome: Outcome::Failure,
        code: code.to_string(),
        message,
    }
}

fn elapsed_ms(earlier: Instant, later: Instant) -> f64 {
    later.duration_since(earlier).as_secs_f64() * 1000.0
}

pub fn task_failed_record(meta: &RequestMeta, message: String) -> RequestRecord {
    RequestRecord {
        seq: meta.seq,
        class: meta.class,
        unique_token: meta.unique_token.clone(),
        scheduled_ms: meta.scheduled_ms,
        send_ms: meta.scheduled_ms,
        status: None,
        error_code: Some("task_failed".to_string()),
        outcome: Outcome::Failure,
        ttft_ms: None,
        total_ms: 0.0,
        prompt_tokens: None,
        completion_tokens: None,
        saw_content: false,
        error_message: Some(message),
    }
}

pub async fn run_request(
    client: Client,
    runtime: Arc<RequestRuntime>,
    meta: Arc<RequestMeta>,
    run_start: Instant,
) -> RequestRecord {
    let request_start = Instant::now();
    let send_ms = elapsed_ms(run_start, request_start);
    let mut progress = Progress::default();

    let result = tokio::time::timeout(
        runtime.timeout,
        execute_request(&client, &runtime, &meta, request_start, &mut progress),
    )
    .await;
    let total_ms = elapsed_ms(request_start, Instant::now());

    match result {
        Ok(Ok(usage)) => RequestRecord {
            seq: meta.seq,
            class: meta.class,
            unique_token: meta.unique_token.clone(),
            scheduled_ms: meta.scheduled_ms,
            send_ms,
            status: progress.status,
            error_code: None,
            outcome: Outcome::Success,
            ttft_ms: progress.ttft_ms,
            total_ms,
            prompt_tokens: Some(usage.0),
            completion_tokens: Some(usage.1),
            saw_content: progress.saw_content,
            error_message: None,
        },
        Ok(Err(error)) => failure_record(&meta, send_ms, total_ms, &progress, error),
        Err(_elapsed) => failure_record(
            &meta,
            send_ms,
            total_ms,
            &progress,
            failure(
                "client_timeout",
                Some(format!(
                    "request exceeded client timeout of {:?}",
                    runtime.timeout
                )),
            ),
        ),
    }
}

fn failure_record(
    meta: &RequestMeta,
    send_ms: f64,
    total_ms: f64,
    progress: &Progress,
    error: RequestFailure,
) -> RequestRecord {
    RequestRecord {
        seq: meta.seq,
        class: meta.class,
        unique_token: meta.unique_token.clone(),
        scheduled_ms: meta.scheduled_ms,
        send_ms,
        status: progress.status,
        error_code: Some(error.code),
        outcome: error.outcome,
        ttft_ms: progress.ttft_ms,
        total_ms,
        prompt_tokens: progress.usage.map(|usage| usage.0),
        completion_tokens: progress.usage.map(|usage| usage.1),
        saw_content: progress.saw_content,
        error_message: error.message,
    }
}

async fn execute_request(
    client: &Client,
    runtime: &RequestRuntime,
    meta: &RequestMeta,
    request_start: Instant,
    progress: &mut Progress,
) -> Result<(u64, u64), RequestFailure> {
    let payload = json!({
        "model": runtime.model,
        "messages": [{ "role": "user", "content": meta.prompt }],
        "max_tokens": meta.max_tokens,
        "stream": true,
        "stream_options": { "include_usage": true }
    });
    let body = serde_json::to_vec(&payload)
        .map_err(|error| failure("request_build_failed", Some(error.to_string())))?;

    let response = client
        .post(&runtime.url)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "text/event-stream")
        .body(body)
        .send()
        .await
        .map_err(|error| map_send_error(&error))?;

    let status = response.status();
    progress.status = Some(status.as_u16());
    if !status.is_success() {
        let (code, message) = read_error_body(response).await;
        let outcome = match status.as_u16() {
            413 | 429 | 503 => Outcome::ExplicitReject,
            _ => Outcome::Failure,
        };
        return Err(RequestFailure {
            outcome,
            code,
            message,
        });
    }

    let mut stream = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(error) => return Err(map_stream_error(&error)),
        };
        buffer.extend_from_slice(&chunk);
        while let Some(position) = buffer.iter().position(|&byte| byte == b'\n') {
            let mut line: Vec<u8> = buffer.drain(..=position).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            process_sse_line(&line, request_start, progress)?;
        }
        if buffer.len() > MAX_SSE_LINE_BYTES {
            return Err(failure(
                "sse_line_too_long",
                Some("SSE line exceeded 1 MiB without a newline".to_string()),
            ));
        }
    }
    if !buffer.is_empty() {
        if buffer.last() == Some(&b'\r') {
            buffer.pop();
        }
        process_sse_line(&buffer, request_start, progress)?;
    }

    // Continue reading until EOF after [DONE] so the gateway observes a clean
    // downstream EOF and classifies the slot as completed, not cancelled.
    if !progress.saw_done {
        return Err(failure(
            "incomplete_stream",
            Some("stream ended before [DONE]".to_string()),
        ));
    }
    let Some(usage) = progress.usage else {
        return Err(failure(
            "usage_missing",
            Some("stream ended without a usage chunk".to_string()),
        ));
    };
    Ok(usage)
}

fn map_send_error(error: &reqwest::Error) -> RequestFailure {
    let code = if error.is_timeout() {
        "client_timeout"
    } else if error.is_connect() {
        "connect_error"
    } else {
        "request_error"
    };
    failure(code, Some(error.to_string()))
}

fn map_stream_error(error: &reqwest::Error) -> RequestFailure {
    let code = if error.is_timeout() {
        "client_timeout"
    } else {
        "stream_abort"
    };
    failure(code, Some(error.to_string()))
}

fn process_sse_line(
    line: &[u8],
    request_start: Instant,
    progress: &mut Progress,
) -> Result<(), RequestFailure> {
    if line.is_empty() {
        return Ok(());
    }
    let Some(data) = line.strip_prefix(b"data:") else {
        return Ok(());
    };
    let data = data.strip_prefix(b" ").unwrap_or(data);
    let text = std::str::from_utf8(data)
        .map_err(|error| failure("sse_decode_error", Some(error.to_string())))?;
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    if text == "[DONE]" {
        progress.saw_done = true;
        return Ok(());
    }
    let value: Value = serde_json::from_str(text)
        .map_err(|error| failure("sse_parse_error", Some(error.to_string())))?;
    if progress.ttft_ms.is_none() && chunk_has_token(&value) {
        progress.ttft_ms = Some(elapsed_ms(request_start, Instant::now()));
    }
    if chunk_has_content(&value) {
        progress.saw_content = true;
    }
    if let Some(usage) = extract_usage(&value) {
        progress.usage = Some(usage);
    }
    Ok(())
}

fn chunk_has_token(value: &Value) -> bool {
    let Some(choices) = value.get("choices").and_then(Value::as_array) else {
        return false;
    };
    choices.iter().any(|choice| {
        let Some(delta) = choice.get("delta") else {
            return false;
        };
        ["content", "reasoning_content", "reasoning"]
            .iter()
            .any(|key| match delta.get(*key) {
                Some(Value::String(text)) => !text.is_empty(),
                Some(Value::Array(parts)) => !parts.is_empty(),
                _ => false,
            })
    })
}

fn chunk_has_content(value: &Value) -> bool {
    let Some(choices) = value.get("choices").and_then(Value::as_array) else {
        return false;
    };
    choices.iter().any(|choice| {
        let Some(content) = choice.get("delta").and_then(|delta| delta.get("content")) else {
            return false;
        };
        match content {
            Value::String(text) => !text.is_empty(),
            Value::Array(parts) => !parts.is_empty(),
            _ => false,
        }
    })
}

fn extract_usage(value: &Value) -> Option<(u64, u64)> {
    let usage = value.get("usage")?;
    if usage.is_null() {
        return None;
    }
    let prompt = usage.get("prompt_tokens")?.as_u64()?;
    let completion = usage.get("completion_tokens")?.as_u64()?;
    Some((prompt, completion))
}

async fn read_error_body(response: Response) -> (String, Option<String>) {
    let status = response.status().as_u16();
    let mut buffer: Vec<u8> = Vec::new();
    let mut stream = response.bytes_stream();
    while buffer.len() < MAX_ERROR_BODY_BYTES {
        match stream.next().await {
            Some(Ok(chunk)) => {
                let remaining = MAX_ERROR_BODY_BYTES - buffer.len();
                let take = chunk.len().min(remaining);
                buffer.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    break;
                }
            }
            Some(Err(error)) => {
                return (
                    format!("http_{status}"),
                    Some(format!("failed to read error body: {error}")),
                );
            }
            None => break,
        }
    }
    let parsed = serde_json::from_slice::<Value>(&buffer).ok();
    let code = parsed
        .as_ref()
        .and_then(|value| value.pointer("/error/code"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("http_{status}"));
    let message = parsed
        .as_ref()
        .and_then(|value| value.pointer("/error/message"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            let text = String::from_utf8_lossy(&buffer);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.chars().take(512).collect())
            }
        });
    (code, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_token_usage_and_done_from_sse_lines() {
        let start = Instant::now();
        let mut progress = Progress::default();
        let token_line =
            br#"data: {"choices":[{"delta":{"content":"tok0 "},"finish_reason":null}]}"#;
        process_sse_line(token_line, start, &mut progress).expect("token line");
        assert!(progress.ttft_ms.is_some());
        assert!(progress.saw_content);
        assert_eq!(progress.usage, None);

        let usage_line =
            br#"data: {"choices":[],"usage":{"prompt_tokens":200,"completion_tokens":150}}"#;
        process_sse_line(usage_line, start, &mut progress).expect("usage line");
        assert_eq!(progress.usage, Some((200, 150)));
        assert!(!progress.saw_done);

        process_sse_line(b"data: [DONE]", start, &mut progress).expect("done line");
        assert!(progress.saw_done);
    }

    #[test]
    fn ignores_blank_non_data_and_empty_delta_lines() {
        let start = Instant::now();
        let mut progress = Progress::default();
        process_sse_line(b"", start, &mut progress).expect("blank");
        process_sse_line(b": keepalive", start, &mut progress).expect("comment");
        let finish = br#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#;
        process_sse_line(finish, start, &mut progress).expect("finish line");
        assert_eq!(progress.ttft_ms, None);
        assert!(!progress.saw_content);
    }

    #[test]
    fn reasoning_only_has_ttft_but_no_visible_content() {
        let start = Instant::now();
        let mut progress = Progress::default();
        let reasoning = br#"data: {"choices":[{"delta":{"content":"","reasoning":"think"}}]}"#;
        process_sse_line(reasoning, start, &mut progress).expect("reasoning line");
        assert!(progress.ttft_ms.is_some());
        assert!(!progress.saw_content);
    }

    #[test]
    fn malformed_data_line_is_a_protocol_failure() {
        let start = Instant::now();
        let mut progress = Progress::default();
        let error = process_sse_line(b"data: not-json", start, &mut progress)
            .expect_err("malformed SSE must fail");
        assert_eq!(error.code, "sse_parse_error");
        assert_eq!(error.outcome, Outcome::Failure);
    }

    #[test]
    fn extracts_error_code_and_message_from_json_body() {
        let value: Value =
            serde_json::from_str(r#"{"error":{"code":"kv_pool_exhausted","message":"pool full"}}"#)
                .expect("json");
        assert_eq!(
            value.pointer("/error/code").and_then(Value::as_str),
            Some("kv_pool_exhausted")
        );
    }
}
