"""The seven probe experiments (E1-E7).

Each experiment is one function that returns plain JSON-serializable data.
Request/transport failures are recorded per repeat and never abort the run.
"""

from __future__ import annotations

import threading
import time
from concurrent.futures import ThreadPoolExecutor

import httpx

from .prompts import (
    PER_MESSAGE_OVERHEAD,
    approx_prompt_tokens,
    approx_token_count,
    build_context_prompt,
    build_continue_prompt,
    build_conversation,
    build_length_prompt,
    build_long_answer_prompt,
    build_synthetic_text,
    tokenizer_prompt_tokens,
)
from .transport import post_chat, stream_chat, usage_token

E1_PROMPT_TOKENS = 50
E1_MAX_TOKENS = 64

E2_MESSAGE_TOKENS = 80
E2_MESSAGE_COUNTS = (1, 3, 6)
E2_MAX_TOKENS = 1

E3_PROMPT_TOKENS = 120
E3_MAX_TOKENS = 128

E4_MAX_TOKENS = 32

E5_TRUNCATION_RATIO = 0.8
E5_MAX_TOKENS = 1

E6_MAX_TOKENS = 32

E7_MAX_TOKENS = 20


def _ms_between(start: float | None, end: float | None) -> float | None:
    if start is None or end is None:
        return None
    return (end - start) * 1000.0


def _mean(values: list[float]) -> float | None:
    if not values:
        return None
    return sum(values) / len(values)


def _stream_payload(model: str, prompt: str, max_tokens: int) -> dict:
    # stream_options.include_usage makes the backend send completion_tokens in
    # the final SSE chunk, which is needed for decode tokens/s and the
    # backend-truth prompt token count. temperature=0 keeps output repeatable.
    return {
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "temperature": 0,
        "max_tokens": max_tokens,
        "stream": True,
        "stream_options": {"include_usage": True},
    }


def summarize_stream(raw: dict, **extra) -> dict:
    """Add derived gaps/rates to raw stream timings; keep raw numbers intact."""
    t_sent = raw.get("t_sent")
    t_headers = raw.get("t_headers")
    t_first = raw.get("t_first_content_chunk")
    t_last = raw.get("t_last_chunk")
    usage = raw.get("usage")
    prompt_tokens = usage_token(usage, "prompt_tokens")
    completion_tokens = usage_token(usage, "completion_tokens")
    total_tokens = usage_token(usage, "total_tokens")

    # TTFT is send -> first content token (includes connect, headers, queue,
    # prefill, and the first sampled token). Decode time is first -> last
    # content/usage chunk, matching completion_tokens / (t_last - t_first).
    headers_ms = _ms_between(t_sent, t_headers)
    headers_to_first_content_ms = _ms_between(t_headers, t_first)
    ttft_ms = _ms_between(t_sent, t_first)
    first_to_last_ms = _ms_between(t_first, t_last)
    total_ms = _ms_between(t_sent, t_last)

    decode_tokens_per_s = None
    if (
        completion_tokens is not None
        and first_to_last_ms is not None
        and first_to_last_ms > 0
    ):
        decode_tokens_per_s = completion_tokens / (first_to_last_ms / 1000.0)

    # WHY prompt tok/s uses TTFT as denominator: it includes prefill plus the
    # first generated token, so it approximates prompt processing rate for E4.
    prompt_tokens_per_s = None
    if prompt_tokens is not None and ttft_ms is not None and ttft_ms > 0:
        prompt_tokens_per_s = prompt_tokens / (ttft_ms / 1000.0)

    row = {
        **extra,
        "status": raw.get("status"),
        "error": raw.get("error"),
        "t_sent": t_sent,
        "t_headers": t_headers,
        "t_first_chunk": raw.get("t_first_chunk"),
        "t_first_content_chunk": t_first,
        "t_last_chunk": t_last,
        "t_stream_end": raw.get("t_stream_end"),
        "chunk_count": raw.get("chunk_count", 0),
        "usage": usage,
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "total_tokens": total_tokens,
        "finish_reason": raw.get("finish_reason"),
        "content_chars": raw.get("content_chars", 0),
        "content_excerpt": raw.get("content_excerpt", ""),
        "saw_done": raw.get("saw_done", False),
        "parse_errors": raw.get("parse_errors", 0),
        "headers_ms": headers_ms,
        "headers_to_first_content_ms": headers_to_first_content_ms,
        "ttft_ms": ttft_ms,
        "first_to_last_ms": first_to_last_ms,
        "total_ms": total_ms,
        "decode_tokens_per_s": decode_tokens_per_s,
        "prompt_tokens_per_s": prompt_tokens_per_s,
    }
    if raw.get("error"):
        row["body_excerpt"] = raw.get("body_excerpt", "")
    return row


def _failed_stream_row(error: str, **extra) -> dict:
    return {
        **extra,
        "status": None,
        "error": error,
        "t_sent": None,
        "t_headers": None,
        "t_first_chunk": None,
        "t_first_content_chunk": None,
        "t_last_chunk": None,
        "t_stream_end": None,
        "chunk_count": 0,
        "usage": None,
        "prompt_tokens": None,
        "completion_tokens": None,
        "total_tokens": None,
        "finish_reason": None,
        "content_chars": 0,
        "content_excerpt": "",
        "saw_done": False,
        "parse_errors": 0,
        "headers_ms": None,
        "headers_to_first_content_ms": None,
        "ttft_ms": None,
        "first_to_last_ms": None,
        "total_ms": None,
        "decode_tokens_per_s": None,
        "prompt_tokens_per_s": None,
    }


def run_stream_suite(
    client: httpx.Client, url: str, model: str, repeat: int, label: str
) -> dict:
    """E1: stream the same prompt repeatedly and report header/token gaps."""
    prompt = build_continue_prompt(E1_PROMPT_TOKENS)
    payload = _stream_payload(model, prompt, E1_MAX_TOKENS)
    requests = []
    for index in range(1, repeat + 1):
        raw = stream_chat(client, url, payload)
        requests.append(summarize_stream(raw, repeat=index, label=label))
    return {
        "label": label,
        "prompt_approx_tokens": approx_token_count(prompt),
        "max_tokens": E1_MAX_TOKENS,
        "requests": requests,
    }


def run_usage_suite(
    client: httpx.Client,
    url: str,
    model: str,
    repeat: int,
    tokenizer_path: str | None,
) -> dict:
    """E2: compare backend prompt token usage with our counts for 1/3/6 messages."""
    tokenizer = None
    tokenizer_error = None
    if tokenizer_path:
        try:
            from tokenizers import Tokenizer
        except ImportError as exc:
            tokenizer_error = (
                "optional dependency 'tokenizers' is not installed; run "
                "`uv run --extra tokenizers probe usage ...` "
                f"({type(exc).__name__}: {exc})"
            )
        else:
            try:
                tokenizer = Tokenizer.from_file(str(tokenizer_path))
                # tokenizers 1.x splits the editable Tokenizer from the
                # CompiledTokenizer that exposes encode(); 0.x is ready to
                # encode directly. Support both so the optional extra works.
                if not hasattr(tokenizer, "encode") and hasattr(
                    tokenizer, "compile"
                ):
                    tokenizer = tokenizer.compile()
            except Exception as exc:
                tokenizer_error = (
                    f"failed to load tokenizer {tokenizer_path!r}: "
                    f"{type(exc).__name__}: {exc}"
                )

    message_text = build_synthetic_text(E2_MESSAGE_TOKENS)
    requests = []
    for message_count in E2_MESSAGE_COUNTS:
        messages = build_conversation(message_count, message_text)
        approx_count = approx_prompt_tokens(messages)
        tokenizer_count = None
        if tokenizer is not None:
            try:
                # WHY per message: mirrors the gateway's per-message overhead
                # formula and exposes the per-message difference for E2.
                tokenizer_count = tokenizer_prompt_tokens(tokenizer, messages)
            except Exception as exc:
                if tokenizer_error is None:
                    tokenizer_error = (
                        "tokenizer failed during encode: "
                        f"{type(exc).__name__}: {exc}"
                    )
        payload = {
            "model": model,
            "messages": messages,
            "temperature": 0,
            "stream": False,
            "max_tokens": E2_MAX_TOKENS,
        }
        for index in range(1, repeat + 1):
            raw = post_chat(client, url, payload)
            # WHY backend prompt_tokens is the truth: it comes from the
            # backend's own tokenizer/chat template in usage, not our estimate.
            backend_tokens = usage_token(raw.get("usage"), "prompt_tokens")
            approx_diff = (
                backend_tokens - approx_count if backend_tokens is not None else None
            )
            tokenizer_diff = (
                backend_tokens - tokenizer_count
                if backend_tokens is not None and tokenizer_count is not None
                else None
            )
            requests.append(
                {
                    "conversation": f"{message_count}-message",
                    "message_count": message_count,
                    "repeat": index,
                    "status": raw.get("status"),
                    "error": raw.get("error"),
                    "t_sent": raw.get("t_sent"),
                    "t_response": raw.get("t_response"),
                    "elapsed_ms": raw.get("elapsed_ms"),
                    "usage": raw.get("usage"),
                    "prompt_tokens": backend_tokens,
                    "completion_tokens": usage_token(
                        raw.get("usage"), "completion_tokens"
                    ),
                    "content_chars_sent": sum(
                        len(message["content"]) for message in messages
                    ),
                    "approx_prompt_tokens": approx_count,
                    "approx_difference": approx_diff,
                    "approx_difference_per_message": (
                        approx_diff / message_count
                        if approx_diff is not None
                        else None
                    ),
                    "tokenizer_prompt_tokens": tokenizer_count,
                    "tokenizer_difference": tokenizer_diff,
                    "tokenizer_difference_per_message": (
                        tokenizer_diff / message_count
                        if tokenizer_diff is not None
                        else None
                    ),
                    "body_excerpt": (
                        raw.get("body_excerpt", "") if raw.get("error") else ""
                    ),
                }
            )
    return {
        "tokenizer_path": str(tokenizer_path) if tokenizer_path else None,
        "tokenizer_error": tokenizer_error,
        "message_target_tokens": E2_MESSAGE_TOKENS,
        "per_message_overhead": PER_MESSAGE_OVERHEAD,
        "requests": requests,
    }


def _concurrency_batch(
    client: httpx.Client,
    url: str,
    payload: dict,
    level: int,
    repeat_index: int,
) -> dict:
    """Run `level` simultaneous streams, released together by a barrier."""
    barrier = threading.Barrier(level)

    def worker(index: int) -> dict:
        try:
            # WHY barrier: threads are submitted first and released together so
            # the N streams genuinely overlap instead of starting sequentially.
            barrier.wait(timeout=30.0)
            raw = stream_chat(client, url, payload)
            return summarize_stream(
                raw, request_index=index, repeat=repeat_index
            )
        except Exception as exc:
            return _failed_stream_row(
                f"{type(exc).__name__}: {exc}",
                request_index=index,
                repeat=repeat_index,
            )

    # WHY wall_s: brackets pool submission through all workers finishing; the
    # per-request t_sent/t_last_chunk timestamps give a tighter concurrent
    # window when available, and wall_s is the fallback.
    wall_start = time.perf_counter()
    with ThreadPoolExecutor(max_workers=level) as pool:
        futures = [pool.submit(worker, index) for index in range(level)]
        requests = [future.result() for future in futures]
    wall_end = time.perf_counter()
    wall_s = wall_end - wall_start

    sent_times = [
        row["t_sent"] for row in requests if row.get("t_sent") is not None
    ]
    end_times = []
    for row in requests:
        end = row.get("t_last_chunk")
        if end is None:
            end = row.get("t_stream_end")
        if end is not None:
            end_times.append(end)
    window_s = None
    if sent_times and end_times:
        candidate = max(end_times) - min(sent_times)
        if candidate > 0:
            window_s = candidate
    rate_window_s = window_s
    if rate_window_s is None and wall_s > 0:
        rate_window_s = wall_s

    completion_values = [
        row["completion_tokens"]
        for row in requests
        if isinstance(row.get("completion_tokens"), int)
    ]
    total_completion_tokens = sum(completion_values) if completion_values else None
    # Aggregate throughput divides total generated tokens across the batch by
    # the actual overlapping window (first send -> last chunk), not by summing
    # per-request rates (which would double count concurrent streams). If no
    # request reported usage tokens, leave the rate unknown rather than 0.
    aggregate_tokens_per_s = (
        total_completion_tokens / rate_window_s
        if rate_window_s and total_completion_tokens is not None
        else None
    )
    completed = sum(
        1
        for row in requests
        if row.get("status") is not None
        and 200 <= row["status"] < 300
        and row.get("error") is None
    )
    return {
        "repeat": repeat_index,
        "wall_s": wall_s,
        "window_s": window_s,
        "completed": completed,
        "failed": level - completed,
        "total_completion_tokens": total_completion_tokens,
        "aggregate_tokens_per_s": aggregate_tokens_per_s,
        "requests": requests,
    }


def run_concurrency_suite(
    client: httpx.Client,
    url: str,
    model: str,
    repeat: int,
    levels: list[int],
) -> dict:
    """E3: run N simultaneous streams for each level and aggregate tokens/s."""
    prompt = build_continue_prompt(E3_PROMPT_TOKENS)
    payload = _stream_payload(model, prompt, E3_MAX_TOKENS)
    level_results = []
    for level in levels:
        batches = [
            _concurrency_batch(client, url, payload, level, index)
            for index in range(1, repeat + 1)
        ]
        aggregate_rates = [
            batch["aggregate_tokens_per_s"]
            for batch in batches
            if batch["aggregate_tokens_per_s"] is not None
        ]
        ttfts = [
            row["ttft_ms"]
            for batch in batches
            for row in batch["requests"]
            if row.get("ttft_ms") is not None
        ]
        decode_rates = [
            row["decode_tokens_per_s"]
            for batch in batches
            for row in batch["requests"]
            if row.get("decode_tokens_per_s") is not None
        ]
        level_results.append(
            {
                "level": level,
                "batches": batches,
                "total_requests": level * repeat,
                "completed": sum(batch["completed"] for batch in batches),
                "failed": sum(batch["failed"] for batch in batches),
                "mean_aggregate_tokens_per_s": _mean(aggregate_rates),
                "mean_ttft_ms": _mean(ttfts),
                "mean_decode_tokens_per_s": _mean(decode_rates),
            }
        )
    return {
        "prompt_approx_tokens": approx_token_count(prompt),
        "max_tokens": E3_MAX_TOKENS,
        "levels": level_results,
    }


def run_length_suite(
    client: httpx.Client,
    url: str,
    model: str,
    repeat: int,
    sizes: list[int],
) -> dict:
    """E4: stream prompts of increasing target length to see latency scaling."""
    size_results = []
    for size in sizes:
        prompt = build_length_prompt(size)
        # WHY identical stream/max_tokens settings across sizes: prompt length
        # is the only variable when comparing TTFT and prompt tok/s.
        payload = _stream_payload(model, prompt, E4_MAX_TOKENS)
        requests = []
        for index in range(1, repeat + 1):
            raw = stream_chat(client, url, payload)
            requests.append(
                summarize_stream(
                    raw,
                    repeat=index,
                    target_tokens=size,
                    prompt_approx_tokens=approx_token_count(prompt),
                    sent_chars=len(prompt),
                )
            )
        size_results.append(
            {
                "target_tokens": size,
                "prompt_approx_tokens": approx_token_count(prompt),
                "sent_chars": len(prompt),
                "requests": requests,
            }
        )
    return {"max_tokens": E4_MAX_TOKENS, "sizes": size_results}


def _classify_context(
    status: int | None,
    error: str | None,
    backend_prompt_tokens: int | None,
    sent_approx_tokens: int,
) -> str:
    if status is None or not (200 <= status < 300):
        return "error"
    if error:
        return "error"
    if backend_prompt_tokens is None:
        return "unknown"
    # WHY a ratio instead of equality: our count is an estimate, so a modest
    # tokenizer difference is tolerated. Truncation to a much smaller context
    # shows up as backend prompt_tokens far below the sent estimate.
    if (
        sent_approx_tokens > 0
        and backend_prompt_tokens < sent_approx_tokens * E5_TRUNCATION_RATIO
    ):
        return "truncated"
    return "works"


def run_context_suite(
    client: httpx.Client,
    url: str,
    model: str,
    repeat: int,
    target_tokens: int,
) -> dict:
    """E5: send an oversized prompt and classify error/truncated/works."""
    prompt = build_context_prompt(target_tokens)
    sent_approx = approx_token_count(prompt)
    payload = {
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "temperature": 0,
        "stream": False,
        "max_tokens": E5_MAX_TOKENS,
    }
    requests = []
    for index in range(1, repeat + 1):
        raw = post_chat(client, url, payload)
        # Backend usage.prompt_tokens is the truth for how many prompt tokens
        # were actually accepted/processed (compare with our sent estimate).
        backend_tokens = usage_token(raw.get("usage"), "prompt_tokens")
        outcome = _classify_context(
            raw.get("status"), raw.get("error"), backend_tokens, sent_approx
        )
        ratio = (
            backend_tokens / sent_approx
            if backend_tokens is not None and sent_approx > 0
            else None
        )
        requests.append(
            {
                "repeat": index,
                "status": raw.get("status"),
                "error": raw.get("error"),
                "outcome": outcome,
                "sent_chars": len(prompt),
                "sent_approx_tokens": sent_approx,
                "backend_prompt_tokens": backend_tokens,
                "prompt_ratio": ratio,
                "completion_tokens": usage_token(
                    raw.get("usage"), "completion_tokens"
                ),
                "content_chars": raw.get("content_chars"),
                "t_sent": raw.get("t_sent"),
                "t_response": raw.get("t_response"),
                "elapsed_ms": raw.get("elapsed_ms"),
                "body_excerpt": raw.get("body_excerpt", ""),
            }
        )
    return {
        "target_tokens": target_tokens,
        "sent_chars": len(prompt),
        "sent_approx_tokens": sent_approx,
        "truncation_ratio_threshold": E5_TRUNCATION_RATIO,
        "max_tokens": E5_MAX_TOKENS,
        "requests": requests,
    }


def _compat_cases(model: str) -> list[tuple[str, str, dict]]:
    prompt = (
        build_synthetic_text(30) + "\n\nReply with one short sentence."
    )
    messages = [{"role": "user", "content": prompt}]

    stream_false = {
        "model": model,
        "messages": messages,
        "temperature": 0,
        "stream": False,
        "max_tokens": E6_MAX_TOKENS,
    }
    stream_true = {
        "model": model,
        "messages": messages,
        "temperature": 0,
        "stream": True,
        "stream_options": {"include_usage": True},
        "max_tokens": E6_MAX_TOKENS,
    }

    tool_messages = [
        {"role": "user", "content": "What is the weather in Paris?"},
        {
            "role": "assistant",
            "content": None,
            "tool_calls": [
                {
                    "id": "call_probe_1",
                    "type": "function",
                    "function": {
                        "name": "get_weather",
                        "arguments": "{\"city\":\"Paris\"}",
                    },
                }
            ],
        },
        {
            "role": "tool",
            "tool_call_id": "call_probe_1",
            "content": "{\"temperature_c\": 21, \"condition\": \"sunny\"}",
        },
    ]
    tool_payload = {
        "model": model,
        "messages": tool_messages,
        "tools": [
            {
                "type": "function",
                "function": {
                    "name": "get_weather",
                    "description": "Get the current weather for a city",
                    "parameters": {
                        "type": "object",
                        "properties": {"city": {"type": "string"}},
                        "required": ["city"],
                    },
                },
            }
        ],
        "temperature": 0,
        "stream": False,
        "max_tokens": E6_MAX_TOKENS,
    }
    return [
        ("stream_false", "stream:false", stream_false),
        (
            "stream_true_stream_options",
            "stream:true with stream_options.include_usage",
            stream_true,
        ),
        (
            "assistant_null_content_tool_calls",
            "assistant content:null + tool_calls, then a tool message",
            tool_payload,
        ),
    ]


def run_compat_suite(
    client: httpx.Client, url: str, model: str, repeat: int
) -> dict:
    """E6: probe non-stream, stream_options, and null-content tool history."""
    cases = []
    for case_name, description, payload in _compat_cases(model):
        rows = []
        for index in range(1, repeat + 1):
            if payload.get("stream") is True:
                raw = stream_chat(client, url, payload)
                rows.append(
                    {
                        "repeat": index,
                        "status": raw.get("status"),
                        "error": raw.get("error"),
                        "ok": raw.get("status") is not None
                        and 200 <= raw["status"] < 300
                        and raw.get("error") is None,
                        "usage_present": raw.get("usage") is not None,
                        "usage": raw.get("usage"),
                        "chunk_count": raw.get("chunk_count"),
                        "saw_done": raw.get("saw_done"),
                        "content_chars": raw.get("content_chars"),
                        "content_excerpt": raw.get("content_excerpt"),
                        "t_sent": raw.get("t_sent"),
                        "t_headers": raw.get("t_headers"),
                        "t_first_chunk": raw.get("t_first_chunk"),
                        "t_first_content_chunk": raw.get(
                            "t_first_content_chunk"
                        ),
                        "t_last_chunk": raw.get("t_last_chunk"),
                        "t_stream_end": raw.get("t_stream_end"),
                        "body_excerpt": raw.get("body_excerpt"),
                    }
                )
            else:
                raw = post_chat(client, url, payload)
                rows.append(
                    {
                        "repeat": index,
                        "status": raw.get("status"),
                        "error": raw.get("error"),
                        "ok": raw.get("status") is not None
                        and 200 <= raw["status"] < 300
                        and raw.get("error") is None,
                        "usage_present": raw.get("usage") is not None,
                        "usage": raw.get("usage"),
                        "chunk_count": None,
                        "saw_done": None,
                        "content_chars": raw.get("content_chars"),
                        "content_excerpt": raw.get("content_excerpt"),
                        "t_sent": raw.get("t_sent"),
                        "t_response": raw.get("t_response"),
                        "elapsed_ms": raw.get("elapsed_ms"),
                        "body_excerpt": raw.get("body_excerpt"),
                    }
                )
        cases.append(
            {
                "case": case_name,
                "description": description,
                "requests": rows,
            }
        )
    return {"max_tokens": E6_MAX_TOKENS, "cases": cases}


def run_maxtokens_suite(
    client: httpx.Client, url: str, model: str, repeat: int
) -> dict:
    """E7: ask for a long answer with max_tokens=20, report completion usage."""
    prompt = build_long_answer_prompt()
    # WHY a long-answer prompt with max_tokens=20 and stream:false: the answer
    # is small enough to choke generation while usage.completion_tokens shows
    # whether the backend honored the requested 20-token cap.
    payload = {
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "temperature": 0,
        "stream": False,
        "max_tokens": E7_MAX_TOKENS,
    }
    requests = []
    for index in range(1, repeat + 1):
        raw = post_chat(client, url, payload)
        completion_tokens = usage_token(
            raw.get("usage"), "completion_tokens"
        )
        requests.append(
            {
                "repeat": index,
                "status": raw.get("status"),
                "error": raw.get("error"),
                "requested_max_tokens": E7_MAX_TOKENS,
                "prompt_tokens": usage_token(
                    raw.get("usage"), "prompt_tokens"
                ),
                "completion_tokens": completion_tokens,
                "total_tokens": usage_token(
                    raw.get("usage"), "total_tokens"
                ),
                "finish_reason": raw.get("finish_reason"),
                "within_requested_limit": (
                    completion_tokens <= E7_MAX_TOKENS
                    if completion_tokens is not None
                    else None
                ),
                "content_chars": raw.get("content_chars"),
                "content_excerpt": raw.get("content_excerpt"),
                "usage": raw.get("usage"),
                "t_sent": raw.get("t_sent"),
                "t_response": raw.get("t_response"),
                "elapsed_ms": raw.get("elapsed_ms"),
                "body_excerpt": (
                    raw.get("body_excerpt", "") if raw.get("error") else ""
                ),
            }
        )
    return {
        "requested_max_tokens": E7_MAX_TOKENS,
        "prompt_approx_tokens": approx_token_count(prompt),
        "requests": requests,
    }
