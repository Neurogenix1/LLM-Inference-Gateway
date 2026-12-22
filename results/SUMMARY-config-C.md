# Stage 4a.3 Ollama probe - config C summary

## Environment

- Model: `qwen3:4b` (ID `359d7dd4bcda`; Qwen3-4B-Thinking-2507)
- Ollama: 0.30.8 on Windows; server process `ollama.exe serve` PID 7756 (started 2026-12-22 11:17:32 +03:30); live `llama-server.exe` PID 12420 (port 49567).
- Config C (as specified for the run): `OLLAMA_CONTEXT_LENGTH=2048`, `OLLAMA_NUM_PARALLEL=4`.
- Probe note: `qwen3:4b Thinking-2507, config C: ctx 2048, np 4`
- Run timestamp (UTC): E3 `2026-12-22T07:50:02Z` (local +03:30: 11:20:02; JSON written 11:22:44; post-run state checked 11:24:40).
- Flags: `concurrency --levels 1,2,3,4 --repeat 3 --timeout 600 --vary-prompt`; `max_tokens=1024` (default); temperature 0; streaming with `stream_options.include_usage: true`.
- Server state before loading the model: `ollama ps` was empty and no `llama-server.exe` process existed at 2026-12-22 11:18:35 +03:30. One minimal `POST /api/generate` request (`qwen3:4b`, prompt `hi`, `stream: false`, `num_predict: 1`) was sent to the already running server to load the model; the server was not restarted or reconfigured. Response: `done=true`, `done_reason=length`, `prompt_eval_count=11`, `eval_count=1`.
- `ollama ps` before the E3 run (2026-12-22 11:19:23 +03:30):

```text
NAME        ID              SIZE      PROCESSOR    CONTEXT    UNTIL
qwen3:4b    359d7dd4bcda    3.9 GB    100% GPU     2048       4 minutes from now
```

- `ollama ps` after the run (2026-12-22 11:24:40 +03:30):

```text
NAME        ID              SIZE      PROCESSOR    CONTEXT    UNTIL
qwen3:4b    359d7dd4bcda    3.9 GB    100% GPU     2048       3 minutes from now
```

- Live `llama-server.exe` command line (PID 12420, same before and after the run):

```text
C:\Users\<user>\AppData\Local\Programs\Ollama\lib\ollama\llama-server.exe --model C:\Users\<user>\.ollama\models\blobs\sha256-3e4cb14174460404e7a233e531675303b2fbf7749c02f91864fe311ab6344e4f --port 49567 --host 127.0.0.1 --no-webui --offline -c 8192 -np 4 --log-verbosity 4 --no-log-prefix --no-log-timestamps --no-jinja --chat-template chatml --no-mmap --flash-attn auto -b 1024 -ub 1024 --context-shift --keep 4
```

- Observed live flags: `-c 8192`, `-np 4`, `-b 1024`, `-ub 1024`, `--context-shift`, `--keep 4`. `ollama ps` reported `CONTEXT 2048` and `100% GPU` both before and after the run.
- Raw JSON: `results/concurrency-qwen3-4b-20261222T075002Z.json`.
- All 30 requests in the run recorded HTTP 200 with no request errors, `finish_reason=stop`, `saw_done=true`, `parse_errors=0`, and reasoning delta field `reasoning`.

## E3 concurrency

Base prompt for all streams: approx 141 tokens, 562 chars. `--vary-prompt` prepends a unique `[vary-<hex>] ` token to every request prompt; each per-request prompt is approx 147 tokens, 586 chars (prefix included). 30 requests, 30 unique 16-hex vary tokens. `max_tokens=1024`; temperature=0; streaming.

### Per level

| level | batches | completed/total | mean aggregate tok/s | mean TTFT first-any ms | mean TTFT content ms | mean decode tok/s |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 3 | 3/3 | 75.72 | 352.5 | 6434.1 | 79.58 |
| 2 | 3 | 6/6 | 107.52 | 544.4 | 8465.2 | 62.03 |
| 3 | 3 | 9/9 | 107.58 | 770.1 | 14236.4 | 39.48 |
| 4 | 3 | 12/12 | 128.96 | 1079.0 | 14310.9 | 38.44 |

### Per batch

| level | repeat | completed/failed | wall s | window s | total completion_tokens | aggregate tok/s |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 1 | 1/0 | 6.607 | 6.601 | 483 | 73.17 |
| 1 | 2 | 1/0 | 8.946 | 8.945 | 702 | 78.48 |
| 1 | 3 | 1/0 | 7.523 | 7.522 | 568 | 75.51 |
| 2 | 1 | 2/0 | 10.131 | 10.129 | 1103 | 108.89 |
| 2 | 2 | 2/0 | 12.258 | 12.256 | 1312 | 107.05 |
| 2 | 3 | 2/0 | 10.159 | 10.157 | 1083 | 106.63 |
| 3 | 1 | 3/0 | 18.030 | 18.029 | 1690 | 93.74 |
| 3 | 2 | 3/0 | 14.106 | 14.105 | 1908 | 135.27 |
| 3 | 3 | 3/0 | 19.429 | 19.428 | 1821 | 93.73 |
| 4 | 1 | 4/0 | 18.471 | 18.469 | 2367 | 128.16 |
| 4 | 2 | 4/0 | 18.587 | 18.584 | 2460 | 132.37 |
| 4 | 3 | 4/0 | 18.166 | 18.164 | 2295 | 126.35 |

### Per request

| level | rep | req | vary token | status | prompt_tok | approx tok | sent chars | completion_tok | headers ms | TTFT first-any ms | TTFT content ms | decode ms | total ms | decode tok/s | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 1 | 0 | d3269eec33d7c001 | 200 | 136 | 147 | 586 | 483 | 550.8 | 551.3 | 5560.6 | 6050.2 | 6601.5 | 79.83 | - |
| 1 | 2 | 0 | 25a2c4c9bd8711f7 | 200 | 138 | 147 | 586 | 702 | 250.7 | 250.9 | 7565.0 | 8694.0 | 8944.8 | 80.75 | - |
| 1 | 3 | 0 | 02d1246b748829c0 | 200 | 139 | 147 | 586 | 568 | 255.1 | 255.4 | 6176.7 | 7266.5 | 7521.9 | 78.17 | - |
| 2 | 1 | 0 | 0530a415305177ac | 200 | 138 | 147 | 586 | 620 | 432.2 | 432.6 | 8949.3 | 9696.6 | 10129.2 | 63.94 | - |
| 2 | 1 | 1 | e2e7820d09f3b1ba | 200 | 137 | 147 | 586 | 483 | 433.2 | 433.3 | 6823.5 | 7992.8 | 8426.1 | 60.43 | - |
| 2 | 2 | 0 | dc453da0f0b3cec3 | 200 | 135 | 147 | 586 | 747 | 591.2 | 591.5 | 10535.1 | 11664.2 | 12255.7 | 64.04 | - |
| 2 | 2 | 1 | 6589354ec27c58c7 | 200 | 138 | 147 | 586 | 565 | 593.3 | 593.4 | 8506.5 | 9306.3 | 9899.7 | 60.71 | - |
| 2 | 3 | 0 | 21228820d9b3c3b7 | 200 | 139 | 147 | 586 | 603 | 607.1 | 607.3 | 8759.4 | 9549.1 | 10156.4 | 63.15 | - |
| 2 | 3 | 1 | 18cbf7fb2ac8b536 | 200 | 136 | 147 | 586 | 480 | 608.2 | 608.3 | 7217.3 | 8013.9 | 8622.2 | 59.90 | - |
| 3 | 1 | 0 | 4351b94067b13468 | 200 | 139 | 147 | 586 | 615 | 769.9 | 769.9 | 15497.7 | 17258.4 | 18028.3 | 35.63 | - |
| 3 | 1 | 1 | de8386a8aa4f0a0b | 200 | 136 | 147 | 586 | 499 | 769.0 | 769.4 | 13092.2 | 14727.8 | 15497.2 | 33.88 | - |
| 3 | 1 | 2 | ec6f654ca3650187 | 200 | 137 | 147 | 586 | 576 | 768.0 | 768.3 | 14601.8 | 16761.2 | 17529.5 | 34.37 | - |
| 3 | 2 | 0 | 17537bf6205e027a | 200 | 138 | 147 | 586 | 650 | 765.0 | 765.1 | 12053.7 | 13339.4 | 14104.5 | 48.73 | - |
| 3 | 2 | 1 | 9cd25cfef9ea7d2e | 200 | 135 | 147 | 586 | 637 | 763.2 | 763.3 | 12155.6 | 13156.3 | 13919.6 | 48.42 | - |
| 3 | 2 | 2 | cd9fc7ec5df3d65d | 200 | 135 | 147 | 586 | 621 | 762.8 | 763.1 | 12613.0 | 12842.8 | 13606.0 | 48.35 | - |
| 3 | 3 | 0 | 9c7f994626132ad8 | 200 | 138 | 147 | 586 | 602 | 776.7 | 776.8 | 16039.7 | 17177.0 | 17953.7 | 35.05 | - |
| 3 | 3 | 1 | 8b31c1c400694321 | 200 | 139 | 147 | 586 | 500 | 777.9 | 778.0 | 13980.6 | 15479.8 | 16257.8 | 32.30 | - |
| 3 | 3 | 2 | 4c2c68ea28581d9c | 200 | 138 | 147 | 586 | 719 | 776.5 | 776.8 | 18093.1 | 18650.7 | 19427.5 | 38.55 | - |
| 4 | 1 | 0 | f6db3e8c7dacd0c9 | 200 | 135 | 147 | 586 | 673 | 1001.2 | 1001.4 | 15572.8 | 17467.0 | 18468.4 | 38.53 | - |
| 4 | 1 | 1 | a915d3b688825db4 | 200 | 137 | 147 | 586 | 547 | 1001.6 | 1001.9 | 13137.7 | 14334.3 | 15336.2 | 38.16 | - |
| 4 | 1 | 2 | 2404d1f3de2ef026 | 200 | 137 | 147 | 586 | 487 | 1003.1 | 1003.2 | 10968.6 | 12547.0 | 13550.2 | 38.81 | - |
| 4 | 1 | 3 | 14c4a33795d5527a | 200 | 139 | 147 | 586 | 660 | 1006.6 | 1006.8 | 16457.8 | 17290.5 | 18297.3 | 38.17 | - |
| 4 | 2 | 0 | 7f2030513f6264cf | 200 | 138 | 147 | 586 | 696 | 955.2 | 955.3 | 17456.1 | 17627.6 | 18582.9 | 39.48 | - |
| 4 | 2 | 1 | 9fadfe884fd14b03 | 200 | 135 | 147 | 586 | 625 | 953.2 | 953.4 | 15444.0 | 16606.8 | 17560.3 | 37.64 | - |
| 4 | 2 | 2 | b52e4dfb98465997 | 200 | 137 | 147 | 586 | 559 | 956.5 | 956.6 | 14089.9 | 14953.6 | 15910.2 | 37.38 | - |
| 4 | 2 | 3 | 0cc889986c7245a9 | 200 | 138 | 147 | 586 | 580 | 954.9 | 955.0 | 13879.5 | 15402.6 | 16357.6 | 37.66 | - |
| 4 | 3 | 0 | c39dcec1b459b7c6 | 200 | 136 | 147 | 586 | 543 | 1282.6 | 1282.8 | 13575.0 | 14533.1 | 15815.9 | 37.36 | - |
| 4 | 3 | 1 | 7ae8c4df58e5060e | 200 | 137 | 147 | 586 | 722 | 1274.2 | 1274.4 | 16570.2 | 16889.2 | 18163.6 | 42.75 | - |
| 4 | 3 | 2 | cca6dd027eccb909 | 200 | 134 | 147 | 586 | 539 | 1275.1 | 1275.1 | 12614.8 | 14433.4 | 15708.6 | 37.34 | - |
| 4 | 3 | 3 | fdf1bc1ab743dd35 | 200 | 134 | 147 | 586 | 491 | 1281.7 | 1282.1 | 11964.9 | 12928.5 | 14210.5 | 37.98 | - |

Prefix-cache variation: every request prompt starts with a unique random token (`[vary-<hex>] `); per-request approx tok and sent chars include the prefix; see `vary_token` in the JSON.

Notes: per-request decode tok/s = `completion_tokens` / (`t_last_chunk` - first generated token), where the first generated token is the earliest non-empty reasoning or content delta. Per-level aggregate tok/s = sum(`completion_tokens` in a repeat) / concurrent window (first `t_sent` to last chunk), averaged over repeats. Backend `usage.prompt_tokens` and `usage.completion_tokens` are the truth. Raw numbers are in the JSON.

Additional facts: backend `prompt_tokens` ranged 134-139 across the 30 requests; `completion_tokens` ranged 480-747 (max_tokens 1024, all `finish_reason=stop`); `reasoning_chars` ranged 1950-3193; `content_chars` ranged 229-625; `headers_ms` ranged with maximum 1282.6; `total_ms` maximum 19427.5. All 30 requests used unique vary tokens.

## Anomalies

- `ollama ps` was empty and no `llama-server.exe` process was running at 2026-12-22 11:18:35 +03:30. One minimal `POST /api/generate` request (prompt `hi`, `stream: false`, `num_predict: 1`) loaded `qwen3:4b`; after loading, `ollama ps` reported `100% GPU` and `CONTEXT 2048`. The running server was not restarted or reconfigured.
- `ollama ps` reported `CONTEXT 2048` both before and after the run while the live `llama-server.exe` command line (PID 12420) contained `-c 8192 -np 4` with `--context-shift --keep 4`; `ollama ps` also reported `100% GPU` both times.
- All 30 E3 requests recorded HTTP 200 with no request errors; all had `finish_reason=stop`, `saw_done=true`, and `parse_errors=0`; no request reached the 1024-token `max_tokens` limit.
- The model remained loaded on `100% GPU` after the run; `ollama ps` `UNTIL` changed from `4 minutes from now` before the run to `3 minutes from now` at the post-run check.
