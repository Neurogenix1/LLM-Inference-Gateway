"""HTTP transport and timing primitives for the Ollama probe.

Every request goes through the OpenAI-compatible
``/v1/chat/completions`` endpoint. All timing uses ``time.perf_counter()``.
Transport and HTTP failures are returned as data, never raised to callers.
"""

from __future__ import annotations

import json
import time

import httpx

DEFAULT_BASE_URL = "http://127.0.0.1:11434"
DEFAULT_TIMEOUT_S = 180.0
BODY_EXCERPT_CHARS = 500
CONTENT_EXCERPT_CHARS = 160

# Delta keys the OpenAI chat-completions streaming format defines or that
# reasoning models commonly use. Anything else is kept as an "unknown" delta
# field name so real backend shapes are visible in the JSON.
KNOWN_DELTA_FIELDS = frozenset(
    {
        "role",
        "content",
        "reasoning",
        "reasoning_content",
        "tool_calls",
        "function_call",
        "refusal",
        "audio",
        "name",
    }
)
KNOWN_MESSAGE_FIELDS = frozenset(
    {
        "role",
        "content",
        "reasoning",
        "reasoning_content",
        "tool_calls",
        "function_call",
        "refusal",
        "audio",
        "name",
        "annotations",
    }
)


def endpoint_url(base_url: str) -> str:
    """Build the chat completions URL from an Ollama root base URL."""
    base = base_url.rstrip("/")
    if base.endswith("/v1"):
        return base + "/chat/completions"
    return base + "/v1/chat/completions"


def make_client(timeout_s: float, max_connections: int = 100) -> httpx.Client:
    limits = httpx.Limits(
        max_connections=max_connections,
        max_keepalive_connections=min(20, max_connections),
    )
    timeout = httpx.Timeout(timeout_s, connect=min(10.0, timeout_s))
    return httpx.Client(timeout=timeout, limits=limits)


def _excerpt(text: str, limit: int = BODY_EXCERPT_CHARS) -> str:
    return text[:limit]


def _error_text(exc: Exception) -> str:
    message = str(exc)
    if message:
        return f"{type(exc).__name__}: {message}"
    return type(exc).__name__


def _extract_text(value) -> str:
    if isinstance(value, str):
        return value
    if isinstance(value, list):
        parts = []
        for part in value:
            if isinstance(part, dict) and isinstance(part.get("text"), str):
                parts.append(part["text"])
        return "".join(parts)
    return ""


def usage_token(usage, key: str) -> int | None:
    """Read an integer token count from an OpenAI usage object, if present."""
    if not isinstance(usage, dict):
        return None
    value = usage.get(key)
    if isinstance(value, int) and not isinstance(value, bool):
        return value
    return None


def stream_chat(client: httpx.Client, url: str, payload: dict) -> dict:
    """Send one streaming request and return raw timings plus parsed results.

    Recorded raw perf_counter values:
      t_sent, t_headers, t_first_any_chunk (alias t_first_chunk),
      t_first_reasoning_chunk, t_first_content_chunk, t_last_chunk,
      t_stream_end.

    Reasoning deltas are recognized in ``delta.reasoning`` or
    ``delta.reasoning_content``. Reasoning and content chunk counts are kept
    separately, and delta field names outside the known set are recorded in
    ``unknown_delta_fields``.
    """
    result = {
        "status": None,
        "error": None,
        "t_sent": None,
        "t_headers": None,
        "t_first_chunk": None,
        "t_first_any_chunk": None,
        "t_first_reasoning_chunk": None,
        "t_first_content_chunk": None,
        "t_last_chunk": None,
        "t_stream_end": None,
        "chunk_count": 0,
        "reasoning_chunks": 0,
        "content_chunks": 0,
        "usage": None,
        "finish_reason": None,
        "reasoning_chars": 0,
        "reasoning_excerpt": "",
        "content_chars": 0,
        "content_excerpt": "",
        "delta_fields_seen": [],
        "unknown_delta_fields": [],
        "reasoning_fields_seen": [],
        "saw_done": False,
        "parse_errors": 0,
        "body_excerpt": "",
    }
    data_lines: list[str] = []
    raw_excerpt_parts: list[str] = []
    raw_excerpt_len = 0
    content_parts: list[str] = []
    reasoning_parts: list[str] = []
    delta_fields_seen: set[str] = set()
    unknown_delta_fields: set[str] = set()
    reasoning_fields_seen: set[str] = set()

    def handle_event(event_text: str, event_time: float) -> None:
        if event_text == "[DONE]":
            result["saw_done"] = True
            return
        try:
            chunk = json.loads(event_text)
        except json.JSONDecodeError:
            result["parse_errors"] += 1
            return
        if not isinstance(chunk, dict):
            result["parse_errors"] += 1
            return

        # WHY t_first_any_chunk: first parsed SSE JSON event (may only carry
        # role metadata). It separates headers->first event from the first
        # generated token and is the "first-any-chunk" TTFT anchor.
        if result["t_first_any_chunk"] is None:
            result["t_first_any_chunk"] = event_time
        if result["t_first_chunk"] is None:
            result["t_first_chunk"] = event_time
        result["chunk_count"] += 1
        # WHY t_last_chunk: every JSON event advances the end of the stream;
        # the final value closes the decode window used for tokens/s.
        result["t_last_chunk"] = event_time

        usage = chunk.get("usage")
        if isinstance(usage, dict):
            result["usage"] = usage

        choices = chunk.get("choices")
        if isinstance(choices, list) and choices:
            choice = choices[0]
            if isinstance(choice, dict):
                delta = choice.get("delta")
                text = ""
                reasoning_text = ""
                if isinstance(delta, dict):
                    for key in delta:
                        if isinstance(key, str):
                            delta_fields_seen.add(key)
                            if key not in KNOWN_DELTA_FIELDS:
                                unknown_delta_fields.add(key)
                    text = _extract_text(delta.get("content"))
                    for reasoning_key in ("reasoning", "reasoning_content"):
                        part = _extract_text(delta.get(reasoning_key))
                        if part:
                            reasoning_fields_seen.add(reasoning_key)
                            reasoning_text += part
                if reasoning_text:
                    # WHY t_first_reasoning_chunk: thinking models emit
                    # reasoning before content; this marks the first generated
                    # token when the backend streams reasoning first.
                    if result["t_first_reasoning_chunk"] is None:
                        result["t_first_reasoning_chunk"] = event_time
                    result["reasoning_chunks"] += 1
                    result["reasoning_chars"] += len(reasoning_text)
                    if len(reasoning_parts) < 64:
                        reasoning_parts.append(reasoning_text)
                if text:
                    # WHY t_first_content_chunk: first non-empty content delta
                    # is the first answer token delivered to the client.
                    if result["t_first_content_chunk"] is None:
                        result["t_first_content_chunk"] = event_time
                    result["content_chunks"] += 1
                    result["content_chars"] += len(text)
                    if len(content_parts) < 64:
                        content_parts.append(text)
                finish = choice.get("finish_reason")
                if isinstance(finish, str) and finish:
                    result["finish_reason"] = finish

    try:
        # Build/serialize before t_sent so only the network send and backend
        # handling are inside the measured interval.
        request = client.build_request("POST", url, json=payload)
    except Exception as exc:
        result["error"] = _error_text(exc)
        result["t_stream_end"] = time.perf_counter()
        return result
    # WHY t_sent: captured immediately before the request leaves the client;
    # it is the zero point for TTFT and end-to-end latency.
    t_sent = time.perf_counter()
    result["t_sent"] = t_sent
    response = None
    try:
        response = client.send(request, stream=True)
        # WHY t_headers: marks arrival of response headers. The gap from here
        # to the first content token is the headers-vs-first-token gap (E1).
        result["t_headers"] = time.perf_counter()
        result["status"] = response.status_code

        if response.status_code < 200 or response.status_code >= 300:
            text = response.read().decode("utf-8", errors="replace")
            result["body_excerpt"] = _excerpt(text)
            result["error"] = f"HTTP {response.status_code}: {result['body_excerpt']}"
            return result

        for raw_line in response.iter_lines():
            # SSE event boundaries are blank lines; timestamp the event when
            # the blank separator arrives (same network chunk for Ollama).
            line = raw_line.rstrip("\r")
            event_time = time.perf_counter()
            if raw_excerpt_len < BODY_EXCERPT_CHARS:
                piece = line + "\n"
                raw_excerpt_parts.append(piece)
                raw_excerpt_len += len(piece)
            if line == "":
                if data_lines:
                    handle_event("\n".join(data_lines), event_time)
                    data_lines = []
                continue
            if line.startswith(":"):
                continue
            if line.startswith("data:"):
                data = line[5:]
                if data.startswith(" "):
                    data = data[1:]
                data_lines.append(data)
        if data_lines:
            handle_event("\n".join(data_lines), time.perf_counter())

        result["body_excerpt"] = "".join(raw_excerpt_parts)[:BODY_EXCERPT_CHARS]
        if result["parse_errors"] and result["chunk_count"] == 0:
            result["error"] = (
                f"no valid SSE chunks ({result['parse_errors']} parse errors)"
            )
    except Exception as exc:
        result["error"] = _error_text(exc)
    finally:
        # WHY t_stream_end: marks when reading finished (EOF, [DONE], or
        # error). The gap from t_last_chunk is trailing protocol/EOF overhead.
        result["t_stream_end"] = time.perf_counter()
        result["delta_fields_seen"] = sorted(delta_fields_seen)
        result["unknown_delta_fields"] = sorted(unknown_delta_fields)
        result["reasoning_fields_seen"] = sorted(reasoning_fields_seen)
        if content_parts:
            result["content_excerpt"] = "".join(content_parts)[:CONTENT_EXCERPT_CHARS]
        if reasoning_parts:
            result["reasoning_excerpt"] = "".join(reasoning_parts)[
                :CONTENT_EXCERPT_CHARS
            ]
        if raw_excerpt_parts and not result["body_excerpt"]:
            result["body_excerpt"] = "".join(raw_excerpt_parts)[:BODY_EXCERPT_CHARS]
        if response is not None:
            try:
                response.close()
            except Exception:
                pass
    return result


def post_chat(client: httpx.Client, url: str, payload: dict) -> dict:
    """Send one non-streaming request; transport/HTTP errors are data."""
    result = {
        "status": None,
        "error": None,
        "t_sent": None,
        "t_response": None,
        "elapsed_ms": None,
        "body_excerpt": "",
        "usage": None,
        "content_chars": None,
        "content_excerpt": "",
        "reasoning_chars": None,
        "reasoning_excerpt": "",
        "reasoning_field": None,
        "finish_reason": None,
        "message_fields_seen": [],
        "unknown_message_fields": [],
    }
    try:
        # Build/serialize before t_sent so prompt JSON serialization (large in
        # E5) is not charged to the backend latency measurement.
        request = client.build_request("POST", url, json=payload)
    except Exception as exc:
        result["error"] = _error_text(exc)
        return result
    # WHY t_sent: immediately before send; baseline for non-streaming latency.
    t_sent = time.perf_counter()
    result["t_sent"] = t_sent
    try:
        response = client.send(request)
        # WHY t_response: after the full body arrived, because a non-streaming
        # client cannot observe first content separately from headers, so the
        # elapsed time is end-to-end rather than TTFT.
        t_response = time.perf_counter()
        result["t_response"] = t_response
        result["elapsed_ms"] = (t_response - t_sent) * 1000.0
        result["status"] = response.status_code
        text = response.text
        result["body_excerpt"] = _excerpt(text)

        if response.status_code < 200 or response.status_code >= 300:
            result["error"] = f"HTTP {response.status_code}: {result['body_excerpt']}"
            return result
        try:
            body = response.json()
        except Exception as exc:
            result["error"] = f"invalid JSON response: {_error_text(exc)}"
            return result
        if not isinstance(body, dict):
            result["error"] = "response JSON is not an object"
            return result

        usage = body.get("usage")
        if isinstance(usage, dict):
            result["usage"] = usage
        choices = body.get("choices")
        if isinstance(choices, list) and choices and isinstance(choices[0], dict):
            choice = choices[0]
            message = choice.get("message")
            if isinstance(message, dict):
                result["message_fields_seen"] = sorted(
                    key for key in message if isinstance(key, str)
                )
                result["unknown_message_fields"] = sorted(
                    key
                    for key in message
                    if isinstance(key, str) and key not in KNOWN_MESSAGE_FIELDS
                )
                content = message.get("content")
                if isinstance(content, str):
                    result["content_chars"] = len(content)
                    result["content_excerpt"] = content[:CONTENT_EXCERPT_CHARS]
                elif content is None:
                    result["content_chars"] = 0
                reasoning_parts = []
                for reasoning_key in ("reasoning", "reasoning_content"):
                    part = _extract_text(message.get(reasoning_key))
                    if part:
                        if result["reasoning_field"] is None:
                            result["reasoning_field"] = reasoning_key
                        reasoning_parts.append(part)
                result["reasoning_chars"] = sum(
                    len(part) for part in reasoning_parts
                )
                result["reasoning_excerpt"] = "".join(reasoning_parts)[
                    :CONTENT_EXCERPT_CHARS
                ]
            finish = choice.get("finish_reason")
            if isinstance(finish, str) and finish:
                result["finish_reason"] = finish
    except Exception as exc:
        result["error"] = _error_text(exc)
        result["elapsed_ms"] = (time.perf_counter() - t_sent) * 1000.0
    return result
