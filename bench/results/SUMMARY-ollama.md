# Stage 5b real-backend benchmark (Ollama)

Generated: 2026-12-23 19:58:49 +03:30
Git: `115a407` (commit `115a407`)
Host: Microsoft Windows NT 10.0.28000.0; PowerShell 5.1.28000.3779
Raw directory: `bench/results/raw/ollama`
Measurement runs: 18 (2 modes x 3 rates x 3 seeds)
Calibration runs: 1

## Configuration

### Ollama backend

- Model: `qwen3:4b`; endpoint: `http://127.0.0.1:11434/v1/chat/completions`
- `ollama ps` at benchmark start: `qwen3:4b    359d7dd4bcda    3.9 GB    100% GPU     4096       29 minutes from now`
- The Ollama server was not restarted or reconfigured. Requests send `stream: true` with `stream_options.include_usage: true` and `max_tokens` per class.

### Load generator

- Open-loop Poisson arrivals; mix `small=0.76,large=0.19,oversize=0.05`; English prompts built from repeating three-letter English words.
- Arrival duration: 180 s per run; client timeout: 180 s; seeds: 1, 2, 3.
- Offered rates (req/s): 0.0941, 0.1176, 0.1528.

| class | prompt words (target tokens) | max_tokens |
| --- | --- | --- |
| small | 200 | 768 |
| large | 2500 | 1024 |
| oversize | 5000 | 1024 |

- Calibration: direct mode, rate 0.5 req/s, duration 30 s, seed 1.
- Calibration capacity: 0.1176 successful req/s (successful requests / loadgen wall_s).
- Rate factors: 0.8, 1, 1.3; resulting offered rates: 0.0941, 0.1176, 0.1528.

### Gateway

- `MAX_CONCURRENT=2`; `BACKEND_PARALLEL=2`; `BACKEND_CONTEXT_TOKENS=4096`; `TOKEN_BUDGET=8192`; `ALLOW_APPROX_TOKENIZER=1`.
- `MAX_QUEUE=64`; `QUEUE_WAIT_TIMEOUT_MS=60000`; `SCHEDULER_AGING_MS=2000`.
- Other gateway timeouts and output defaults were left at gateway defaults (`HEADER_TIMEOUT_MS=30000`, `IDLE_TIMEOUT_MS=15000`, `DEFAULT_MAX_OUTPUT_TOKENS=1024`, `MAX_OUTPUT_TOKENS=2048`); `stream: true` makes `NONSTREAM_TIMEOUT_MS` irrelevant.
- `direct`: loadgen -> Ollama, no gateway.
- `gateway`: fresh gateway per run, loadgen -> gateway -> Ollama.

## Results

### Per-class outcomes (pooled across seeds)

Counts are pooled across seeds for each mode and offered rate. Explicit-reject and failure cells show `count (error_code=count, ...)`; `0` means none.

| mode | offered req/s | class | n | success | explicit reject | failure |
| --- | --- | --- | --- | --- | --- | --- |
| direct | 0.0941 | small | 46 | 46 | 0 | 0 |
| direct | 0.0941 | large | 13 | 13 | 0 | 0 |
| direct | 0.0941 | oversize | 1 | 1 | 0 | 0 |
| direct | 0.1176 | small | 57 | 57 | 0 | 0 |
| direct | 0.1176 | large | 13 | 13 | 0 | 0 |
| direct | 0.1176 | oversize | 1 | 1 | 0 | 0 |
| direct | 0.1528 | small | 70 | 70 | 0 | 0 |
| direct | 0.1528 | large | 18 | 18 | 0 | 0 |
| direct | 0.1528 | oversize | 1 | 1 | 0 | 0 |
| gateway | 0.0941 | small | 46 | 46 | 0 | 0 |
| gateway | 0.0941 | large | 13 | 13 | 0 | 0 |
| gateway | 0.0941 | oversize | 1 | 0 | 1 (context_exceeded=1) | 0 |
| gateway | 0.1176 | small | 57 | 56 | 1 (queue_wait_timeout=1) | 0 |
| gateway | 0.1176 | large | 13 | 12 | 1 (queue_wait_timeout=1) | 0 |
| gateway | 0.1176 | oversize | 1 | 0 | 1 (context_exceeded=1) | 0 |
| gateway | 0.1528 | small | 70 | 66 | 4 (queue_wait_timeout=4) | 0 |
| gateway | 0.1528 | large | 18 | 15 | 3 (queue_wait_timeout=3) | 0 |
| gateway | 0.1528 | oversize | 1 | 0 | 1 (context_exceeded=1) | 0 |

### Successful responses with empty content

A successful response is counted as empty content when no non-empty `choices[].delta.content` chunk was observed in the stream before completion. Reasoning deltas are not counted as visible content.

| mode | offered req/s | class | successes | empty content | empty content % of successes |
| --- | --- | --- | --- | --- | --- |
| direct | 0.0941 | small | 46 | 32 | 69.57% |
| direct | 0.0941 | large | 13 | 1 | 7.69% |
| direct | 0.0941 | oversize | 1 | 0 | 0.00% |
| direct | 0.0941 | all | 60 | 33 | 55.00% |
| direct | 0.1176 | small | 57 | 43 | 75.44% |
| direct | 0.1176 | large | 13 | 0 | 0.00% |
| direct | 0.1176 | oversize | 1 | 0 | 0.00% |
| direct | 0.1176 | all | 71 | 43 | 60.56% |
| direct | 0.1528 | small | 70 | 45 | 64.29% |
| direct | 0.1528 | large | 18 | 1 | 5.56% |
| direct | 0.1528 | oversize | 1 | 0 | 0.00% |
| direct | 0.1528 | all | 89 | 46 | 51.69% |
| gateway | 0.0941 | small | 46 | 32 | 69.57% |
| gateway | 0.0941 | large | 13 | 1 | 7.69% |
| gateway | 0.0941 | oversize | 0 | 0 | - |
| gateway | 0.0941 | all | 59 | 33 | 55.93% |
| gateway | 0.1176 | small | 56 | 36 | 64.29% |
| gateway | 0.1176 | large | 12 | 1 | 8.33% |
| gateway | 0.1176 | oversize | 0 | 0 | - |
| gateway | 0.1176 | all | 68 | 37 | 54.41% |
| gateway | 0.1528 | small | 66 | 45 | 68.18% |
| gateway | 0.1528 | large | 15 | 1 | 6.67% |
| gateway | 0.1528 | oversize | 0 | 0 | - |
| gateway | 0.1528 | all | 81 | 46 | 56.79% |

### Pooled latency (successful requests, ms)

Latency percentiles are computed from the raw successful request records pooled across seeds using nearest-rank (`index = ceil(p * n) - 1`). `p50 [min - max]` shows the pooled p50 followed by the minimum and maximum per-seed p50. A percentile cell is `-` when the pooled successful sample is too small (`p95` requires at least 20 observations; `p99` requires at least 100 observations).

| mode | offered req/s | class | successes | total p50 [seed min-max] | total p95 | total p99 | TTFT p50 [seed min-max] | TTFT p95 | TTFT p99 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| direct | 0.0941 | small | 46 | 20546.5 [14899.1 - 26418.1] | 41949.1 | - | 5867.3 [749.3 - 12118.9] | 28885.2 | - |
| direct | 0.0941 | large | 13 | 24397.2 [20221.4 - 27095.2] | - | - | 5439.4 [785.5 - 6884.0] | - | - |
| direct | 0.0941 | oversize | 1 | 43314.2 [43314.2 - 43314.2] | - | - | 23088.7 [23088.7 - 23088.7] | - | - |
| direct | 0.1176 | small | 57 | 27763.1 [14026.9 - 50629.2] | 71102.6 | - | 14338.7 [1366.7 - 34366.6] | 56716.8 | - |
| direct | 0.1176 | large | 13 | 33845.9 [20581.7 - 42381.8] | - | - | 12999.0 [1556.2 - 22929.8] | - | - |
| direct | 0.1176 | oversize | 1 | 60112.9 [60112.9 - 60112.9] | - | - | 39527.0 [39527.0 - 39527.0] | - | - |
| direct | 0.1528 | small | 70 | 47652.1 [34373.5 - 90360.7] | 109850.7 | - | 33188.6 [20359.4 - 76949.1] | 96384.2 | - |
| direct | 0.1528 | large | 18 | 49168.8 [21140.7 - 65619.2] | - | - | 29368.1 [1563.4 - 45987.9] | - | - |
| direct | 0.1528 | oversize | 1 | 71258.9 [71258.9 - 71258.9] | - | - | 57641.0 [57641.0 - 57641.0] | - | - |
| gateway | 0.0941 | small | 46 | 22466.5 [15015.2 - 33042.5] | 57916.0 | - | 8688.9 [652.3 - 16912.5] | 40690.9 | - |
| gateway | 0.0941 | large | 13 | 35840.0 [20323.7 - 36335.2] | - | - | 13493.9 [1516.1 - 14520.4] | - | - |
| gateway | 0.0941 | oversize | 0 | - | - | - | - | - | - |
| gateway | 0.1176 | small | 56 | 34424.5 [24488.8 - 55775.4] | 72307.6 | - | 19294.1 [9245.5 - 40952.2] | 57465.3 | - |
| gateway | 0.1176 | large | 12 | 39589.7 [23191.1 - 49240.3] | - | - | 17570.8 [1661.0 - 27007.9] | - | - |
| gateway | 0.1176 | oversize | 0 | - | - | - | - | - | - |
| gateway | 0.1528 | small | 66 | 38993.0 [30379.5 - 66715.9] | 73378.7 | - | 25400.6 [17012.6 - 53796.8] | 59189.3 | - |
| gateway | 0.1528 | large | 15 | 40703.4 [21324.1 - 53712.8] | - | - | 22143.6 [1425.6 - 33927.1] | - | - |
| gateway | 0.1528 | oversize | 0 | - | - | - | - | - | - |

### Observed successful usage.prompt_tokens

Min / median / max of `usage.prompt_tokens` reported by the backend over successful requests pooled across seeds.

| mode | offered req/s | class | successes with usage | prompt_tokens min / median / max |
| --- | --- | --- | --- | --- |
| direct | 0.0941 | small | 46 | 211 / 212 / 212 |
| direct | 0.0941 | large | 13 | 2511 / 2512 / 2512 |
| direct | 0.0941 | oversize | 1 | 4095 / 4095 / 4095 |
| direct | 0.1176 | small | 57 | 211 / 212 / 212 |
| direct | 0.1176 | large | 13 | 2511 / 2512 / 2512 |
| direct | 0.1176 | oversize | 1 | 4095 / 4095 / 4095 |
| direct | 0.1528 | small | 70 | 211 / 212 / 212 |
| direct | 0.1528 | large | 18 | 2511 / 2512 / 2512 |
| direct | 0.1528 | oversize | 1 | 4095 / 4095 / 4095 |
| gateway | 0.0941 | small | 46 | 211 / 212 / 212 |
| gateway | 0.0941 | large | 13 | 2511 / 2512 / 2512 |
| gateway | 0.0941 | oversize | 0 | - |
| gateway | 0.1176 | small | 56 | 211 / 212 / 212 |
| gateway | 0.1176 | large | 12 | 2511 / 2512 / 2512 |
| gateway | 0.1176 | oversize | 0 | - |
| gateway | 0.1528 | small | 66 | 211 / 212 / 212 |
| gateway | 0.1528 | large | 15 | 2511 / 2512 / 2512 |
| gateway | 0.1528 | oversize | 0 | - |

### Goodput (successful completion tokens)

Goodput per seed is successful completion tokens for the class in that run divided by the run `wall_s`; cells show the mean over seeds followed by the per-seed min-max.

| mode | offered req/s | class | successful completion tokens (sum) | goodput tok/s mean [min - max] |
| --- | --- | --- | --- | --- |
| direct | 0.0941 | small | 35328 | 59.00 [51.76 - 69.80] |
| direct | 0.0941 | large | 13282 | 21.48 [5.31 - 39.41] |
| direct | 0.0941 | oversize | 1024 | 1.64 [0.00 - 4.93] |
| direct | 0.1176 | small | 43776 | 68.58 [60.27 - 84.44] |
| direct | 0.1176 | large | 13295 | 19.42 [5.36 - 33.76] |
| direct | 0.1176 | oversize | 1024 | 1.60 [0.00 - 4.79] |
| direct | 0.1528 | small | 53760 | 71.27 [60.00 - 86.97] |
| direct | 0.1528 | large | 18181 | 22.51 [9.66 - 31.21] |
| direct | 0.1528 | oversize | 680 | 0.84 [0.00 - 2.53] |
| gateway | 0.0941 | small | 35328 | 57.98 [49.54 - 69.33] |
| gateway | 0.0941 | large | 12949 | 19.99 [5.44 - 34.21] |
| gateway | 0.0941 | oversize | 0 | 0.00 [0.00 - 0.00] |
| gateway | 0.1176 | small | 43008 | 67.58 [59.41 - 83.83] |
| gateway | 0.1176 | large | 12286 | 18.27 [5.32 - 30.86] |
| gateway | 0.1176 | oversize | 0 | 0.00 [0.00 - 0.00] |
| gateway | 0.1528 | small | 50688 | 75.34 [66.04 - 91.06] |
| gateway | 0.1528 | large | 14824 | 21.22 [10.12 - 29.50] |
| gateway | 0.1528 | oversize | 0 | 0.00 [0.00 - 0.00] |

### Oversize requests: silent truncation vs explicit 413

Silent truncation is counted as an HTTP 200 success whose usage.prompt_tokens is below 4500 (90% of the configured 5000-word oversize prompt target). Explicit 413 counts explicit rejections with HTTP status 413.

| mode | offered req/s | oversize n | HTTP 200 success | silent truncation (200, low prompt_tokens) | 200 not truncated | explicit 413 | other explicit reject | failure |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| direct | 0.0941 | 1 | 1 | 1 | 0 | 0 | 0 | 0 |
| direct | 0.1176 | 1 | 1 | 1 | 0 | 0 | 0 | 0 |
| direct | 0.1528 | 1 | 1 | 1 | 0 | 0 | 0 | 0 |
| gateway | 0.0941 | 1 | 0 | 0 | 0 | 1 | 0 | 0 |
| gateway | 0.1176 | 1 | 0 | 0 | 0 | 1 | 0 | 0 |
| gateway | 0.1528 | 1 | 0 | 0 | 0 | 1 | 0 | 0 |

### Gateway metrics (run-level, not class-specific)

Gateway metrics are captured once per run from `/metrics`. Counter cells show the sum across seeds with the per-seed min-max in brackets; `admission_wait_ms_max` shows the maximum across seeds with the per-seed min-max in brackets. `-` means no gateway metrics for that mode.

| mode | offered req/s | context_rejected_total | rejected_total | queue_timeout_total | completed_total | upstream_error_total | timeout_total | usage_missing_total | skipped_ahead_total | aged_barrier_total | admission_wait_ms_max |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| direct | 0.0941 | - | - | - | - | - | - | - | - | - | - |
| direct | 0.1176 | - | - | - | - | - | - | - | - | - | - |
| direct | 0.1528 | - | - | - | - | - | - | - | - | - | - |
| gateway | 0.0941 | 1 [0 - 1] | 0 [0 - 0] | 0 [0 - 0] | 59 [18 - 23] | 0 [0 - 0] | 0 [0 - 0] | 0 [0 - 0] | 0 [0 - 0] | 33 [3 - 20] | 53019.0 [13909.0 - 53019.0] |
| gateway | 0.1176 | 1 [0 - 1] | 0 [0 - 0] | 2 [0 - 2] | 68 [21 - 25] | 0 [0 - 0] | 0 [0 - 0] | 0 [0 - 0] | 0 [0 - 0] | 55 [15 - 24] | 59997.0 [29137.0 - 59997.0] |
| gateway | 0.1528 | 1 [0 - 1] | 0 [0 - 0] | 7 [0 - 6] | 81 [26 - 28] | 0 [0 - 0] | 0 [0 - 0] | 0 [0 - 0] | 0 [0 - 0] | 74 [20 - 31] | 59597.0 [30611.0 - 59597.0] |

## Consistency checks

- Outcomes over all measurement runs: 440 requests, 428 successes, 12 explicit rejections, 0 failures.
- Explicit-reject error codes: context_exceeded (3), queue_wait_timeout (9).
- Failure error codes: none.
- Successful responses with empty content: 238 of 428 (55.61%).
- Oversize totals in direct mode: n=3, HTTP 200 success=3, silent truncation=3, 200 not truncated=0, explicit 413=0, other explicit reject=0, failure=0.
- Oversize totals in gateway mode: n=3, HTTP 200 success=0, silent truncation=0, 200 not truncated=0, explicit 413=3, other explicit reject=0, failure=0.
- Gateway runs with nonzero post-run `in_flight`/`queued`/`tokens_reserved`: 0 of 9.
- Gateway runs with `usage_missing_total > 0`: 0 of 9.
- Runs with client-side failure codes (client_timeout, stream_abort, incomplete_stream, sse_parse_error, sse_decode_error, sse_line_too_long, connect_error, request_error, request_build_failed, task_failed): 0 of 18.

## Notes

- Each measurement runs one loadgen process for the specified arrival duration; direct mode sends to Ollama `/v1/chat/completions`, gateway mode sends to a fresh gateway process that forwards to Ollama.
- `success` requires HTTP 2xx, normal `[DONE]`, and a usage chunk. `explicit_reject` is HTTP 413, 429, or 503. `failure` is any other non-2xx, stream abort/error, incomplete stream, or client timeout.
- `total_ms` is send to response stream EOF; `ttft_ms` is send to the first non-empty content or reasoning delta. Latency percentiles include only successful requests.
- Per-seed p50 ranges are computed from the successful requests of each seed run separately; pooled percentiles use all successful requests for the mode, rate, and class across seeds.
- Empty content is determined from the loadgen SSE stream: a successful response with no non-empty visible `content` delta counts as empty, even if reasoning deltas arrived or `completion_tokens` was nonzero.
- Oversize silent truncation is based on the backend-reported `usage.prompt_tokens`; the threshold is 90% of the configured oversize prompt-word target. This is a factual classification under that threshold, not a claim about the backend internals.
- The summary reports facts only; it does not rank modes or claim causal explanations.
