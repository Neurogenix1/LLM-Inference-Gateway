# Stage 5a.2 aging sweep on the calibrated simulator

Generated: 2026-12-23 15:53:26 +03:30
Git: `127d7d0` (commit `127d7d0`)
Host: Microsoft Windows NT 10.0.28000.0; PowerShell 5.1.28000.3779
Raw directory: `bench/results/raw/aging`
Measurement runs: 30 (5 modes x 2 rates x 3 seeds)
Calibration: skipped; explicit offered rates were used.

## Configuration

### Mock backend

- `SIM_PARALLEL=4`; `KV_POOL_TOKENS=8192`
- `SIM_PREFILL_TPS=1500`; `SIM_DECODE_TPS=76.6,58.9,39.48,38.44`
- Prompt tokens are whitespace-separated words. The mock reserves prompt tokens at start and one additional token per generated token, freeing the lease on completion or cancel.
- The mock does not preempt: a prompt that does not fit at start returns HTTP 500 `kv_pool_exhausted`, and a mid-stream growth failure aborts the stream.

### Gateway

- `MAX_CONCURRENT=4`; `MAX_QUEUE=64`; `QUEUE_WAIT_TIMEOUT_MS=60000`
- `ALLOW_APPROX_TOKENIZER=1`; `BACKEND_CONTEXT_TOKENS=0`; `DEFAULT_MAX_OUTPUT_TOKENS=2048`; `MAX_OUTPUT_TOKENS=2048`.
- `direct`: loadgen -> mock, no gateway.

| mode | gateway | TOKEN_BUDGET | SCHEDULER_AGING_MS |
| --- | --- | --- | --- |
| direct | no | - | - |
| hybrid-aging-0 | yes | 8192 | 0 |
| hybrid-aging-2000 | yes | 8192 | 2000 |
| hybrid-aging-15000 | yes | 8192 | 15000 |
| hybrid-aging-600000 | yes | 8192 | 600000 |

### Load generator

- Open-loop Poisson arrivals; mix `small=0.8,large=0.2`.
- small: 200 prompt tokens, `max_tokens=150`; large: 2500 prompt tokens, `max_tokens=800`.
- Arrival duration: 300 s per run; client timeout: 180 s; seeds: 1, 2, 3.
- Offered rates (req/s): 0.4822, 0.6268.

## Results

### Per-class outcomes and pooled latency (successful requests, ms)

Counts are pooled across seeds for each mode and offered rate. Latency percentiles are computed from the raw successful request records pooled across seeds using nearest-rank (`index = ceil(p * n) - 1`). `p50 [min - max]` shows the pooled p50 followed by the minimum and maximum per-seed p50. A percentile cell is `-` when the pooled successful sample is too small (`p95` requires at least 20 observations; `p99` requires at least 100 observations). Explicit-reject and failure cells show `count (error_code=count, ...)`; `0` means none.

| mode | offered req/s | class | n | success | explicit reject | failure | total p50 [seed min-max] | total p95 | total p99 | TTFT p50 [seed min-max] | TTFT p95 | TTFT p99 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| direct | 0.4822 | small | 377 | 376 | 0 | 1 (kv_pool_exhausted=1) | 5943.4 [5100.3 - 9634.0] | 14168.3 | 16913.7 | 1053.4 [149.6 - 4683.9] | 9239.2 | 11960.3 |
| direct | 0.4822 | large | 87 | 43 | 0 | 44 (kv_pool_exhausted=39, stream_abort=5) | 28330.9 [27128.1 - 29633.6] | 33155.0 | - | 1684.5 [1676.2 - 5333.5] | 9320.0 | - |
| direct | 0.6268 | small | 488 | 488 | 0 | 0 | 17605.6 [11703.7 - 24455.5] | 45918.1 | 55850.0 | 12576.9 [6813.5 - 19518.2] | 40917.0 | 50883.8 |
| direct | 0.6268 | large | 112 | 53 | 0 | 59 (kv_pool_exhausted=52, stream_abort=7) | 38841.4 [34452.6 - 43288.6] | 69796.7 | - | 12034.2 [7543.9 - 16622.9] | 42965.6 | - |
| hybrid-aging-0 | 0.4822 | small | 377 | 358 | 19 (queue_wait_timeout=19) | 0 | 53966.8 [49596.5 - 56206.8] | 63832.4 | 64908.3 | 48997.5 [44596.0 - 51273.9] | 58780.2 | 60032.7 |
| hybrid-aging-0 | 0.4822 | large | 87 | 63 | 24 (queue_wait_timeout=24) | 0 | 71199.2 [67696.2 - 76250.3] | 86252.2 | - | 47000.3 [42910.4 - 50912.4] | 60087.5 | - |
| hybrid-aging-0 | 0.6268 | small | 488 | 421 | 67 (queue_wait_timeout=67) | 0 | 60846.9 [58994.7 - 61290.3] | 64738.9 | 64974.8 | 55874.9 [54204.4 - 56338.6] | 59805.2 | 60036.6 |
| hybrid-aging-0 | 0.6268 | large | 112 | 63 | 49 (queue_wait_timeout=49) | 0 | 80731.0 [77482.3 - 81440.5] | 86966.9 | - | 54923.7 [51966.2 - 56829.5] | 61147.2 | - |
| hybrid-aging-2000 | 0.4822 | small | 377 | 361 | 16 (queue_wait_timeout=16) | 0 | 53997.0 [50306.5 - 56261.5] | 63733.1 | 64827.2 | 49099.9 [45298.9 - 51251.1] | 58754.6 | 59836.8 |
| hybrid-aging-2000 | 0.4822 | large | 87 | 63 | 24 (queue_wait_timeout=24) | 0 | 70852.7 [66483.1 - 71226.3] | 86165.2 | - | 46945.6 [42316.0 - 47824.9] | 60070.2 | - |
| hybrid-aging-2000 | 0.6268 | small | 488 | 419 | 69 (queue_wait_timeout=69) | 0 | 60582.6 [60065.2 - 61482.1] | 64716.3 | 65022.9 | 55684.1 [55099.9 - 56536.3] | 59853.0 | 60082.9 |
| hybrid-aging-2000 | 0.6268 | large | 112 | 64 | 48 (queue_wait_timeout=48) | 0 | 81448.1 [81099.5 - 81750.9] | 86831.5 | - | 55567.6 [55300.1 - 56382.4] | 60868.8 | - |
| hybrid-aging-15000 | 0.4822 | small | 377 | 359 | 18 (queue_wait_timeout=18) | 0 | 55116.4 [49476.7 - 56955.5] | 64000.3 | 64934.6 | 50147.9 [44490.7 - 51881.8] | 58984.9 | 59979.5 |
| hybrid-aging-15000 | 0.4822 | large | 87 | 64 | 23 (queue_wait_timeout=23) | 0 | 72539.8 [67550.2 - 74936.7] | 86053.2 | - | 47444.7 [45015.1 - 48715.6] | 59517.6 | - |
| hybrid-aging-15000 | 0.6268 | small | 488 | 417 | 71 (queue_wait_timeout=71) | 0 | 60689.8 [57989.4 - 61723.7] | 64734.9 | 64986.3 | 55781.8 [53155.1 - 56864.4] | 59799.1 | 60035.8 |
| hybrid-aging-15000 | 0.6268 | large | 112 | 64 | 48 (queue_wait_timeout=48) | 0 | 80321.8 [78046.6 - 82381.6] | 87199.2 | - | 54600.2 [51976.4 - 56716.5] | 61074.2 | - |
| hybrid-aging-600000 | 0.4822 | small | 377 | 377 | 0 | 0 | 12733.5 [7386.5 - 17420.3] | 36852.5 | 46897.2 | 7823.9 [2431.1 - 12540.2] | 32032.9 | 42209.1 |
| hybrid-aging-600000 | 0.4822 | large | 87 | 71 | 16 (queue_wait_timeout=16) | 0 | 63434.9 [62276.1 - 64401.5] | 83031.6 | - | 37583.4 [36915.0 - 39354.3] | 57440.9 | - |
| hybrid-aging-600000 | 0.6268 | small | 488 | 459 | 29 (queue_wait_timeout=29) | 0 | 39220.6 [26845.1 - 50366.7] | 63837.6 | 64767.2 | 34229.2 [21895.1 - 45366.3] | 58866.8 | 59818.9 |
| hybrid-aging-600000 | 0.6268 | large | 112 | 68 | 44 (queue_wait_timeout=44) | 0 | 77669.1 [69932.4 - 80790.5] | 87728.0 | - | 51238.5 [43083.3 - 54030.6] | 60864.0 | - |

### Gateway scheduler metrics (run-level, not class-specific)

Gateway metrics are captured once per run from `/metrics`; they are not split by class. `skipped_ahead_total` and `aged_barrier_total` show the sum across seeds with the per-seed min-max in brackets; `admission_wait_ms_max` shows the maximum across seeds with the per-seed min-max in brackets. `-` means no gateway metrics for that mode.

| mode | offered req/s | skipped_ahead_total (sum [min - max]) | aged_barrier_total (sum [min - max]) | admission_wait_ms_max (max [min - max]) |
| --- | --- | --- | --- | --- |
| direct | 0.4822 | - | - | - |
| direct | 0.6268 | - | - | - |
| hybrid-aging-0 | 0.4822 | 0 [0 - 0] | 355 [101 - 130] | 59999.0 [59919.0 - 59999.0] |
| hybrid-aging-0 | 0.6268 | 0 [0 - 0] | 503 [155 - 177] | 59985.0 [59903.0 - 59985.0] |
| hybrid-aging-2000 | 0.4822 | 0 [0 - 0] | 338 [91 - 127] | 59947.0 [58827.0 - 59947.0] |
| hybrid-aging-2000 | 0.6268 | 0 [0 - 0] | 484 [144 - 170] | 59983.0 [59932.0 - 59983.0] |
| hybrid-aging-15000 | 0.4822 | 22 [7 - 8] | 319 [86 - 123] | 59971.0 [59903.0 - 59971.0] |
| hybrid-aging-15000 | 0.6268 | 17 [3 - 8] | 462 [136 - 164] | 59987.0 [59888.0 - 59987.0] |
| hybrid-aging-600000 | 0.4822 | 284 [77 - 110] | 0 [0 - 0] | 59520.0 [55768.0 - 59520.0] |
| hybrid-aging-600000 | 0.6268 | 220 [68 - 84] | 0 [0 - 0] | 59962.0 [59672.0 - 59962.0] |

## Consistency checks

- Outcomes over all measurement runs: 5320 requests, 4651 successes, 565 explicit rejections, 104 failures.
- Explicit-reject error codes: queue_wait_timeout (565).
- Failure error codes: kv_pool_exhausted (92), stream_abort (12).
- Runs with nonzero post-run mock `current`/`kv_used` or gateway `in_flight`/`queued`/`tokens_reserved`: 0 of 30.
- Runs with gateway `usage_missing_total > 0`: 0 of 30.
- Runs with client-side failure codes (client_timeout, stream_abort, incomplete_stream, sse_parse_error, sse_decode_error, sse_line_too_long, connect_error, request_error, request_build_failed, task_failed): 4 of 30.
- Observed client-side failure codes: stream_abort.

## Notes

- Each measurement starts a fresh mock backend (and gateway for gateway modes), runs one loadgen process, captures `/stats` and `/metrics`, and stops the processes. Raw per-run files are under the raw directory.
- `success` requires HTTP 2xx, normal `[DONE]`, and a usage chunk. `explicit_reject` is HTTP 413, 429, or 503. `failure` is any other non-2xx, stream abort/error, incomplete stream, or client timeout.
- Latency percentiles include only successful requests. `total_ms` is send to response stream EOF; `ttft_ms` is send to the first non-empty content or reasoning delta.
- Per-seed p50 ranges are computed from the successful requests of each seed run separately; pooled percentiles use all successful requests for the mode, rate, and class across seeds.
- The summary reports facts only; it does not rank modes or claim causal explanations.
