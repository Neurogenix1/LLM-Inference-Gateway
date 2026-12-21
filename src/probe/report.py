"""Markdown summary tables printed to stdout for each probe experiment."""

from __future__ import annotations


def _text(value, limit: int | None = None) -> str:
    if value is None:
        return "-"
    cleaned = " ".join(str(value).split())
    if not cleaned:
        return "-"
    if limit is not None and len(cleaned) > limit:
        return cleaned[: max(0, limit - 3)] + "..."
    return cleaned


def _num(value, digits: int = 1) -> str:
    if value is None:
        return "-"
    if isinstance(value, bool):
        return str(value)
    if isinstance(value, int):
        return str(value)
    try:
        return f"{float(value):.{digits}f}"
    except (TypeError, ValueError):
        return str(value)


def _int(value) -> str:
    if value is None:
        return "-"
    return str(value)


def _ms(value) -> str:
    return _num(value, 1)


def _rate(value) -> str:
    return _num(value, 2)


def _ratio(value) -> str:
    return _num(value, 3)


def _yes_no(value) -> str:
    if value is None:
        return "-"
    return "yes" if value else "no"


def _error(value) -> str:
    return _text(value, 90)


def _cell(value) -> str:
    return str(value).replace("|", "\\|")


def _table(headers: list[str], rows: list[list]) -> None:
    print("| " + " | ".join(headers) + " |")
    print("| " + " | ".join("---" for _ in headers) + " |")
    for row in rows:
        print("| " + " | ".join(_cell(value) for value in row) + " |")
    print()


def _heading(environment: dict, experiment: str, title: str, extra: str = "") -> None:
    suffix = f" ({extra})" if extra else ""
    print(
        f"## {experiment} {title} - model `{environment.get('model', '-')}`{suffix}"
    )
    print()


def _report_stream(environment: dict, data: dict) -> None:
    _heading(
        environment,
        "E1",
        "stream",
        f"label: {data.get('label', '-')}, repeat: {environment.get('repeat')}",
    )
    print(
        f"Prompt approx tokens: {_int(data.get('prompt_approx_tokens'))}; "
        f"max_tokens={_int(data.get('max_tokens'))}; temperature=0."
    )
    print()
    headers = [
        "repeat",
        "label",
        "status",
        "prompt_tok (truth)",
        "completion_tok",
        "headers ms",
        "TTFT first-any ms",
        "TTFT content ms",
        "total ms",
        "reasoning chunks",
        "content chunks",
        "reasoning chars",
        "decode tok/s",
        "error",
    ]
    rows = []
    for row in data.get("requests", []):
        rows.append(
            [
                _int(row.get("repeat")),
                _text(row.get("label")),
                _int(row.get("status")),
                _int(row.get("prompt_tokens")),
                _int(row.get("completion_tokens")),
                _ms(row.get("headers_ms")),
                _ms(row.get("ttft_first_any_ms")),
                _ms(row.get("ttft_content_ms")),
                _ms(row.get("total_ms")),
                _int(row.get("reasoning_chunks")),
                _int(row.get("content_chunks")),
                _int(row.get("reasoning_chars")),
                _rate(row.get("decode_tokens_per_s")),
                _error(row.get("error")),
            ]
        )
    _table(headers, rows)
    requests = data.get("requests", [])
    delta_fields = sorted(
        {
            field
            for row in requests
            for field in (row.get("delta_fields_seen") or [])
        }
    )
    unknown_delta_fields = sorted(
        {
            field
            for row in requests
            for field in (row.get("unknown_delta_fields") or [])
        }
    )
    reasoning_fields = sorted(
        {
            field
            for row in requests
            for field in (row.get("reasoning_fields_seen") or [])
        }
    )
    if delta_fields:
        print("Delta fields seen: " + ", ".join(delta_fields))
    if unknown_delta_fields:
        print("Unknown delta fields seen: " + ", ".join(unknown_delta_fields))
    if reasoning_fields:
        print("Reasoning delta fields seen: " + ", ".join(reasoning_fields))
    if delta_fields or unknown_delta_fields or reasoning_fields:
        print()
    print(
        "Notes: prompt_tok is the backend's usage.prompt_tokens (truth). "
        "TTFT first-any ms = t_first_any_chunk - t_sent; TTFT content ms = "
        "t_first_content_chunk - t_sent. Decode tok/s = completion_tokens / "
        "(t_last_chunk - first generated token), where the first generated "
        "token is the earliest non-empty reasoning or content delta; "
        "completion_tokens includes reasoning tokens. Raw perf_counter values "
        "are in the JSON."
    )
    print()


def _report_usage(environment: dict, data: dict) -> None:
    _heading(
        environment,
        "E2",
        "usage",
        f"repeat: {environment.get('repeat')}, lang: {data.get('language', 'en')}",
    )
    print(
        f"Each conversation message carries the same {data.get('language', 'en')} "
        f"text (target ~{_int(data.get('message_target_tokens'))} tokens; "
        f"{_int(data.get('message_text_chars'))} chars per message). "
        "Approx count = sum(ceil(chars/4) + 4) over messages (gateway formula)."
    )
    if data.get("tokenizer_path"):
        print(
            "Tokenizer count = sum(tokenizer tokens without special tokens + 4) "
            "per message (gateway formula)."
        )
    else:
        print("No --tokenizer supplied; tokenizer columns are '-'.")
    if data.get("tokenizer_error"):
        print(f"Tokenizer note: {_text(data.get('tokenizer_error'), 300)}")
    print()
    headers = [
        "msgs",
        "repeat",
        "status",
        "backend prompt_tok (truth)",
        "approx count",
        "approx delta",
        "approx delta/msg",
        "ratio (backend/approx)",
        "tokenizer count",
        "tok delta",
        "tok delta/msg",
        "error",
    ]
    rows = []
    for row in data.get("requests", []):
        rows.append(
            [
                _int(row.get("message_count")),
                _int(row.get("repeat")),
                _int(row.get("status")),
                _int(row.get("prompt_tokens")),
                _int(row.get("approx_prompt_tokens")),
                _int(row.get("approx_difference")),
                _num(row.get("approx_difference_per_message"), 2),
                _ratio(row.get("backend_to_approx_ratio")),
                _int(row.get("tokenizer_prompt_tokens")),
                _int(row.get("tokenizer_difference")),
                _num(row.get("tokenizer_difference_per_message"), 2),
                _error(row.get("error")),
            ]
        )
    _table(headers, rows)
    print(
        "Notes: delta = backend prompt_tokens - our count; delta/msg = delta / "
        "message_count; ratio = backend prompt_tokens / approx count. Backend "
        "usage.prompt_tokens is always the truth. Raw numbers are in the JSON."
    )
    print()


def _report_concurrency(environment: dict, data: dict) -> None:
    _heading(
        environment,
        "E3",
        "concurrency",
        f"repeat: {environment.get('repeat')}, levels: {environment.get('levels')}",
    )
    if data.get("vary_prompt"):
        print(
            f"Base prompt for all streams (approx "
            f"{_int(data.get('prompt_approx_tokens'))} tokens, "
            f"{_int(data.get('prompt_sent_chars'))} chars); each stream prepends "
            "a unique random token ([vary-<hex>] ), so prompts vary per "
            f"request; max_tokens={_int(data.get('max_tokens'))}; "
            "temperature=0."
        )
    else:
        print(
            f"Same prompt for all streams (approx "
            f"{_int(data.get('prompt_approx_tokens'))} tokens); "
            f"max_tokens={_int(data.get('max_tokens'))}; temperature=0."
        )
    print()
    print("### Per level")
    print()
    level_headers = [
        "level",
        "batches",
        "completed/total",
        "mean aggregate tok/s",
        "mean TTFT first-any ms",
        "mean TTFT content ms",
        "mean decode tok/s",
    ]
    level_rows = []
    for level in data.get("levels", []):
        level_rows.append(
            [
                _int(level.get("level")),
                _int(len(level.get("batches", []))),
                f"{_int(level.get('completed'))}/{_int(level.get('total_requests'))}",
                _rate(level.get("mean_aggregate_tokens_per_s")),
                _ms(level.get("mean_ttft_first_any_ms")),
                _ms(level.get("mean_ttft_content_ms")),
                _rate(level.get("mean_decode_tokens_per_s")),
            ]
        )
    _table(level_headers, level_rows)

    print("### Per request")
    print()
    request_headers = [
        "level",
        "rep",
        "req",
        "vary token",
        "status",
        "prompt_tok",
        "approx tok",
        "sent chars",
        "completion_tok",
        "headers ms",
        "TTFT first-any ms",
        "TTFT content ms",
        "decode ms",
        "total ms",
        "decode tok/s",
        "error",
    ]
    request_rows = []
    for level in data.get("levels", []):
        level_value = _int(level.get("level"))
        for batch in level.get("batches", []):
            for row in batch.get("requests", []):
                request_rows.append(
                    [
                        level_value,
                        _int(batch.get("repeat")),
                        _int(row.get("request_index")),
                        _text(row.get("vary_token")),
                        _int(row.get("status")),
                        _int(row.get("prompt_tokens")),
                        _int(row.get("prompt_approx_tokens")),
                        _int(row.get("sent_chars")),
                        _int(row.get("completion_tokens")),
                        _ms(row.get("headers_ms")),
                        _ms(row.get("ttft_first_any_ms")),
                        _ms(row.get("ttft_content_ms")),
                        _ms(row.get("first_to_last_ms")),
                        _ms(row.get("total_ms")),
                        _rate(row.get("decode_tokens_per_s")),
                        _error(row.get("error")),
                    ]
                )
    _table(request_headers, request_rows)
    if data.get("vary_prompt"):
        print(
            "Prefix-cache variation: every request prompt starts with a unique "
            "random token ([vary-<hex>] ); per-request approx tok and sent "
            "chars include the prefix; see vary_token in the JSON."
        )
    print(
        "Notes: per-request decode tok/s = completion_tokens / "
        "(t_last_chunk - first generated token), where the first generated "
        "token is the earliest non-empty reasoning or content delta. Per-level "
        "aggregate tok/s = sum(completion_tokens in a repeat) / concurrent "
        "window (first t_sent to last chunk), averaged over repeats. Raw "
        "numbers are in the JSON."
    )
    print()


def _report_length(environment: dict, data: dict) -> None:
    _heading(
        environment,
        "E4",
        "length",
        f"repeat: {environment.get('repeat')}, sizes: {environment.get('sizes')}",
    )
    print(
        f"Target prompt lengths are approximate; backend usage.prompt_tokens is "
        f"the truth. max_tokens={_int(data.get('max_tokens'))}; temperature=0."
    )
    if data.get("vary_prompt"):
        print(
            "Prefix-cache variation: every request prompt starts with a unique "
            "random token ([vary-<hex>]); see vary_token in the JSON."
        )
    print()
    headers = [
        "target tok",
        "repeat",
        "status",
        "prompt_tok (truth)",
        "approx tok",
        "completion_tok",
        "headers ms",
        "TTFT first-any ms",
        "TTFT content ms",
        "total ms",
        "prompt tok/s",
        "decode tok/s",
        "error",
    ]
    rows = []
    for size in data.get("sizes", []):
        for row in size.get("requests", []):
            rows.append(
                [
                    _int(size.get("target_tokens")),
                    _int(row.get("repeat")),
                    _int(row.get("status")),
                    _int(row.get("prompt_tokens")),
                    _int(row.get("prompt_approx_tokens")),
                    _int(row.get("completion_tokens")),
                    _ms(row.get("headers_ms")),
                    _ms(row.get("ttft_first_any_ms")),
                    _ms(row.get("ttft_content_ms")),
                    _ms(row.get("total_ms")),
                    _rate(row.get("prompt_tokens_per_s")),
                    _rate(row.get("decode_tokens_per_s")),
                    _error(row.get("error")),
                ]
            )
    _table(headers, rows)
    print(
        "Notes: prompt_tok is backend usage.prompt_tokens (truth). prompt tok/s = "
        "prompt_tokens / (first generated token - t_sent), where the first "
        "generated token is the earliest non-empty reasoning or content delta "
        "(falls back to first-any chunk). decode tok/s = completion_tokens / "
        "(t_last_chunk - first generated token). Raw numbers are in the JSON."
    )
    print()


def _report_context(environment: dict, data: dict) -> None:
    _heading(
        environment,
        "E5",
        "ctx",
        f"repeat: {environment.get('repeat')}",
    )
    calibration = data.get("calibration", {})
    context_info = data.get("context", {})
    print(
        "Calibration: approx "
        f"{_int(calibration.get('approx_tokens'))} tokens "
        f"({_int(calibration.get('sent_chars'))} chars) -> status "
        f"{_int(calibration.get('status'))}, backend prompt_tokens "
        f"{_int(calibration.get('backend_prompt_tokens'))}, ratio "
        f"{_ratio(calibration.get('ratio'))}."
    )
    if calibration.get("error"):
        print(f"Calibration error: {_error(calibration.get('error'))}")
    print(
        f"Context: {_int(context_info.get('value'))} "
        f"(source: {_text(context_info.get('source'))})."
    )
    ps_info = context_info.get("ollama_ps") or {}
    if ps_info.get("error"):
        print(f"ollama ps note: {_error(ps_info.get('error'))}")
    print(
        f"Classification: error = non-2xx/transport; truncated = backend "
        f"prompt_tokens <= context while calibrated sent length > "
        f"{_num(data.get('truncation_margin'), 2)} x context; works = backend "
        f"prompt_tokens >= {_num(data.get('works_ratio_threshold'), 2)} x "
        f"calibrated sent length. max_tokens={_int(data.get('max_tokens'))}; "
        "temperature=0."
    )
    print()
    if not data.get("targets"):
        print("No calibrated target prompts were run.")
        print()
        return
    headers = [
        "multiplier",
        "target real tok",
        "approx tok",
        "repeat",
        "status",
        "outcome",
        "sent chars",
        "calibrated sent tok",
        "backend prompt_tok (truth)",
        "backend/calibrated ratio",
        "finish_reason",
        "completion_tokens",
        "error",
        "error body",
    ]
    rows = []
    for target in data.get("targets", []):
        for row in target.get("requests", []):
            rows.append(
                [
                    _num(target.get("multiplier"), 2),
                    _num(target.get("target_real_tokens"), 1),
                    _int(row.get("approx_tokens")),
                    _int(row.get("repeat")),
                    _int(row.get("status")),
                    _text(row.get("outcome")),
                    _int(row.get("sent_chars")),
                    _num(row.get("calibrated_sent_tokens"), 1),
                    _int(row.get("backend_prompt_tokens")),
                    _ratio(row.get("backend_to_calibrated_ratio")),
                    _text(row.get("finish_reason")),
                    _int(row.get("completion_tokens")),
                    _error(row.get("error")),
                    _text(row.get("error_body"), 110),
                ]
            )
    _table(headers, rows)
    print(
        "Notes: calibration ratio = backend usage.prompt_tokens / approx tokens "
        "for the ~1000-token prompt. Target approx tokens = round(target real "
        "tokens / calibration ratio); calibrated sent tokens = approx tokens x "
        "calibration ratio. Classification uses backend usage.prompt_tokens as "
        "the truth. Raw numbers are in the JSON."
    )
    print()


def _report_context_max_tokens(environment: dict, data: dict) -> None:
    _heading(
        environment,
        "E5b",
        "ctx-max-tokens",
        f"repeat: {environment.get('repeat')}",
    )
    calibration = data.get("calibration", {})
    context_info = data.get("context", {})
    target = data.get("target") or {}
    print(
        "Calibration: approx "
        f"{_int(calibration.get('approx_tokens'))} tokens "
        f"({_int(calibration.get('sent_chars'))} chars) -> status "
        f"{_int(calibration.get('status'))}, backend prompt_tokens "
        f"{_int(calibration.get('backend_prompt_tokens'))}, completion_tokens "
        f"{_int(calibration.get('completion_tokens'))}, finish_reason "
        f"{_text(calibration.get('finish_reason'))}, ratio "
        f"{_ratio(calibration.get('ratio'))}."
    )
    if calibration.get("error"):
        print(f"Calibration error: {_error(calibration.get('error'))}")
    print(
        f"Context: {_int(context_info.get('value'))} "
        f"(source: {_text(context_info.get('source'))})."
    )
    ps_info = context_info.get("ollama_ps") or {}
    if ps_info.get("error"):
        print(f"ollama ps note: {_error(ps_info.get('error'))}")
    if target:
        print(
            f"1.25x context target: real "
            f"{_num(target.get('target_real_tokens'), 1)} tokens, approx "
            f"requested {_int(target.get('approx_tokens_requested'))}, actual "
            f"approx {_int(target.get('approx_tokens'))}, sent chars "
            f"{_int(target.get('sent_chars'))}, calibrated sent "
            f"{_num(target.get('calibrated_sent_tokens'), 1)}."
        )
    print(
        "Cut classification: ctx-1 = backend prompt_tokens == context - 1; "
        "ctx-max_tokens = backend prompt_tokens == context - max_tokens; "
        "not cut = backend prompt_tokens >= "
        f"{_num(data.get('works_ratio_threshold'), 2)} x calibrated sent "
        "tokens; error/unknown/other otherwise. temperature=0."
    )
    print()
    runs = data.get("max_tokens_runs", [])
    if not runs:
        print("No calibrated target prompts were run.")
        print()
    else:
        headers = [
            "max_tokens",
            "repeat",
            "status",
            "backend prompt_tok (truth)",
            "completion_tokens",
            "finish_reason",
            "cut",
            "ctx - prompt_tok",
            "sent chars",
            "approx tok",
            "calibrated sent tok",
            "elapsed ms",
            "error",
            "error body",
        ]
        rows = []
        for run in runs:
            for row in run.get("requests", []):
                rows.append(
                    [
                        _int(row.get("max_tokens")),
                        _int(row.get("repeat")),
                        _int(row.get("status")),
                        _int(row.get("backend_prompt_tokens")),
                        _int(row.get("completion_tokens")),
                        _text(row.get("finish_reason")),
                        _text(row.get("prompt_cut")),
                        _int(row.get("context_minus_prompt_tokens")),
                        _int(row.get("sent_chars")),
                        _int(row.get("approx_tokens")),
                        _num(row.get("calibrated_sent_tokens"), 1),
                        _ms(row.get("elapsed_ms")),
                        _error(row.get("error")),
                        _text(row.get("error_body"), 110),
                    ]
                )
        _table(headers, rows)
    baseline = data.get("baseline")
    if not baseline:
        print("No baseline request was run.")
        print()
    else:
        print(
            "Baseline: target real "
            f"{_num(baseline.get('target_real_tokens'), 1)} tokens, max_tokens="
            f"{_int(baseline.get('max_tokens'))}, approx requested "
            f"{_int(baseline.get('approx_tokens_requested'))}, actual approx "
            f"{_int(baseline.get('approx_tokens'))}, sent chars "
            f"{_int(baseline.get('sent_chars'))}, calibrated sent "
            f"{_num(baseline.get('calibrated_sent_tokens'), 1)}."
        )
        headers = [
            "target real tok",
            "max_tokens",
            "repeat",
            "status",
            "backend prompt_tok (truth)",
            "completion_tokens",
            "finish_reason",
            "cut",
            "ctx - prompt_tok",
            "sent chars",
            "approx tok",
            "calibrated sent tok",
            "elapsed ms",
            "error",
            "error body",
        ]
        rows = []
        for row in baseline.get("requests", []):
            rows.append(
                [
                    _num(baseline.get("target_real_tokens"), 1),
                    _int(row.get("max_tokens")),
                    _int(row.get("repeat")),
                    _int(row.get("status")),
                    _int(row.get("backend_prompt_tokens")),
                    _int(row.get("completion_tokens")),
                    _text(row.get("finish_reason")),
                    _text(row.get("prompt_cut")),
                    _int(row.get("context_minus_prompt_tokens")),
                    _int(row.get("sent_chars")),
                    _int(row.get("approx_tokens")),
                    _num(row.get("calibrated_sent_tokens"), 1),
                    _ms(row.get("elapsed_ms")),
                    _error(row.get("error")),
                    _text(row.get("error_body"), 110),
                ]
            )
        _table(headers, rows)
    print(
        "Notes: calibration ratio = backend usage.prompt_tokens / approx tokens "
        "for the ~1000-token prompt. Target approx tokens = round(target real "
        "tokens / calibration ratio); calibrated sent tokens = approx tokens x "
        "calibration ratio. Backend usage.prompt_tokens is the truth; "
        "completion_tokens and finish_reason come from the backend response. "
        "Raw numbers are in the JSON."
    )
    print()


def _report_compat(environment: dict, data: dict) -> None:
    _heading(
        environment,
        "E6",
        "compat",
        f"repeat: {environment.get('repeat')}",
    )
    print(
        f"Three compatibility probes with temperature=0, "
        f"max_tokens={_int(data.get('max_tokens'))}."
    )
    print()
    headers = [
        "case",
        "description",
        "repeat",
        "status",
        "ok",
        "usage",
        "chunks",
        "error",
        "body excerpt",
    ]
    rows = []
    for case in data.get("cases", []):
        for row in case.get("requests", []):
            rows.append(
                [
                    _text(case.get("case")),
                    _text(case.get("description"), 45),
                    _int(row.get("repeat")),
                    _int(row.get("status")),
                    _yes_no(row.get("ok")),
                    _yes_no(row.get("usage_present")),
                    _int(row.get("chunk_count")),
                    _error(row.get("error")),
                    _text(row.get("body_excerpt"), 110),
                ]
            )
    _table(headers, rows)
    print(
        "Notes: status and a short body excerpt are reported per probe. "
        "Longer excerpts (up to 500 chars) and parsed usage are in the JSON."
    )
    print()


def _report_maxtokens(environment: dict, data: dict) -> None:
    _heading(
        environment,
        "E7",
        "maxtokens",
        f"repeat: {environment.get('repeat')}",
    )
    print(
        f"Requested a long answer with max_tokens="
        f"{_int(data.get('requested_max_tokens'))}; temperature=0. "
        "completion_tokens comes from backend usage."
    )
    print()
    headers = [
        "repeat",
        "status",
        "completion_tokens",
        "prompt_tokens",
        "total_tokens",
        "finish_reason",
        "within limit",
        "content chars",
        "reasoning chars",
        "content empty while reasoning",
        "elapsed ms",
        "error",
    ]
    rows = []
    for row in data.get("requests", []):
        rows.append(
            [
                _int(row.get("repeat")),
                _int(row.get("status")),
                _int(row.get("completion_tokens")),
                _int(row.get("prompt_tokens")),
                _int(row.get("total_tokens")),
                _text(row.get("finish_reason")),
                _yes_no(row.get("within_requested_limit")),
                _int(row.get("content_chars")),
                _int(row.get("reasoning_chars")),
                _yes_no(row.get("content_empty_while_reasoning")),
                _ms(row.get("elapsed_ms")),
                _error(row.get("error")),
            ]
        )
    _table(headers, rows)
    print(
        "Notes: completion_tokens is the backend's usage.completion_tokens for a "
        "request that asked for a long answer with max_tokens="
        f"{_int(data.get('requested_max_tokens'))}. 'content empty while "
        "reasoning' = content_chars is 0 and reasoning_chars > 0. Reasoning "
        "excerpts and raw numbers are in the JSON."
    )
    print()


def print_report(command: str, environment: dict, data: dict) -> None:
    """Print the markdown summary for an experiment to stdout."""
    note = environment.get("note")
    if note:
        print(f"Note: {_text(note)}")
        print()
    if command == "stream":
        _report_stream(environment, data)
    elif command == "usage":
        _report_usage(environment, data)
    elif command == "concurrency":
        _report_concurrency(environment, data)
    elif command == "length":
        _report_length(environment, data)
    elif command == "ctx":
        _report_context(environment, data)
    elif command == "ctxb":
        _report_context_max_tokens(environment, data)
    elif command == "compat":
        _report_compat(environment, data)
    elif command == "maxtokens":
        _report_maxtokens(environment, data)
    else:
        print(f"Unknown command reported: {command}")
