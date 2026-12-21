# Stage 4a.3 Ollama probe - config B summary

## Environment

- Model: `qwen3:4b` (ID `359d7dd4bcda`; Qwen3-4B-Thinking-2507)
- Ollama: 0.30.8 on Windows; server process `ollama.exe serve` PID 26648; live `llama-server.exe` PID 1556 (port 58466).
- Config B (as specified for the run): `OLLAMA_CONTEXT_LENGTH=4096`, `OLLAMA_NUM_PARALLEL=2`.
- Probe note: `qwen3:4b Thinking-2507, config B: ctx 4096, np 2`
- Run timestamp (UTC): E3 `2026-12-21T06:10:36Z` (local +03:30: 09:40:36; pre-run state checked 09:40:31, post-run state checked 09:41:50).
- Flags: `concurrency --levels 1,2 --repeat 3 --timeout 600 --vary-prompt`; `max_tokens=1024` (default); temperature 0; streaming with `stream_options.include_usage: true`.
- `ollama ps` before the run (2026-12-21 09:40:31 +03:30):

```text
NAME        ID              SIZE      PROCESSOR    CONTEXT    UNTIL
qwen3:4b    359d7dd4bcda    3.9 GB    100% GPU     4096       2 minutes from now
```

- `ollama ps` after the run (2026-12-21 09:41:50 +03:30):

```text
NAME        ID              SIZE      PROCESSOR    CONTEXT    UNTIL
qwen3:4b    359d7dd4bcda    3.9 GB    100% GPU     4096       4 minutes from now
```

- Live `llama-server.exe` command line (PID 1556, same before and after the run):

```text
C:\Users\<user>\AppData\Local\Programs\Ollama\lib\ollama\llama-server.exe --model C:\Users\<user>\.ollama\models\blobs\sha256-3e4cb14174460404e7a233e531675303b2fbf7749c02f91864fe311ab6344e4f --port 58466 --host 127.0.0.1 --no-webui --offline -c 8192 -np 2 --log-verbosity 4 --no-log-prefix --no-log-timestamps --no-jinja --chat-template chatml --no-mmap --flash-attn auto -b 1024 -ub 1024 --context-shift --keep 4
```

- Observed live flags: `-c 8192`, `-np 2`, `-b 1024`, `-ub 1024`, `--context-shift`, `--keep 4`. `ollama ps` reported `CONTEXT 4096` and `100% GPU` both before and after the run.
- `server.log` is stale for this server; see Anomalies.
- Raw JSON: `results/concurrency-qwen3-4b-20261221T061036Z.json`.
- All 9 requests in the run recorded HTTP 200 with no request errors, `finish_reason=stop`, `saw_done=true`, `parse_errors=0`, and reasoning delta field `reasoning`.

## E3 concurrency

Base prompt for all streams: approx 141 tokens, 562 chars. `--vary-prompt` prepends a unique `[vary-<hex>] ` token to every request prompt; each per-request prompt is approx 147 tokens, 586 chars (prefix included). 9 requests, 9 unique 16-hex vary tokens. `max_tokens=1024`; temperature=0; streaming.

### Per level

| level | batches | completed/total | mean aggregate tok/s | mean TTFT first-any ms | mean TTFT content ms | mean decode tok/s |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 3 | 3/3 | 73.79 | 335.5 | 7855.1 | 76.62 |
| 2 | 3 | 6/6 | 105.44 | 574.1 | 9794.8 | 58.88 |

### Per batch

| level | repeat | completed/failed | wall s | window s | total completion_tokens | aggregate tok/s |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 1 | 1/0 | 9.803 | 9.799 | 731 | 74.60 |
| 1 | 2 | 1/0 | 9.043 | 9.041 | 667 | 73.77 |
| 1 | 3 | 1/0 | 8.468 | 8.466 | 618 | 73.00 |
| 2 | 1 | 2/0 | 11.370 | 11.366 | 1205 | 106.02 |
| 2 | 2 | 2/0 | 14.472 | 14.470 | 1466 | 101.31 |
| 2 | 3 | 2/0 | 10.479 | 10.478 | 1142 | 108.99 |

### Per request

| level | rep | req | vary token | status | prompt_tok | approx tok | sent chars | completion_tok | headers ms | TTFT first-any ms | TTFT content ms | decode ms | total ms | decode tok/s | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 1 | 0 | 5b66fcd8299884a1 | 200 | 138 | 147 | 586 | 731 | 366.4 | 366.7 | 8589.2 | 9432.5 | 9799.2 | 77.50 | - |
| 1 | 2 | 0 | 4bca08baaab912e1 | 200 | 135 | 147 | 586 | 667 | 285.3 | 285.9 | 7584.2 | 8755.5 | 9041.4 | 76.18 | - |
| 1 | 3 | 0 | 3aae407d0aab5a9b | 200 | 136 | 147 | 586 | 618 | 353.6 | 354.0 | 7391.8 | 8111.6 | 8465.6 | 76.19 | - |
| 2 | 1 | 0 | cb01ef874fc639f0 | 200 | 136 | 147 | 586 | 620 | 555.1 | 555.3 | 10031.5 | 10810.0 | 11365.3 | 57.35 | - |
| 2 | 1 | 1 | ece4a02156d76ff6 | 200 | 136 | 147 | 586 | 585 | 556.3 | 556.4 | 8992.5 | 10318.3 | 10874.7 | 56.70 | - |
| 2 | 2 | 0 | 73587b755feaa270 | 200 | 137 | 147 | 586 | 869 | 570.4 | 570.5 | 12844.8 | 13898.7 | 14469.1 | 62.52 | - |
| 2 | 2 | 1 | b7cd66d9d008cc48 | 200 | 136 | 147 | 586 | 597 | 570.7 | 570.8 | 9253.8 | 10231.8 | 10802.7 | 58.35 | - |
| 2 | 3 | 0 | 205e8b387615a6ee | 200 | 138 | 147 | 586 | 589 | 595.8 | 595.8 | 9022.1 | 9881.7 | 10477.6 | 59.61 | - |
| 2 | 3 | 1 | cf512ae1fa318a09 | 200 | 136 | 147 | 586 | 553 | 595.3 | 595.6 | 8623.9 | 9414.9 | 10010.6 | 58.74 | - |

Prefix-cache variation: every request prompt starts with a unique random token (`[vary-<hex>] `); per-request approx tok and sent chars include the prefix; see `vary_token` in the JSON.

Notes: per-request decode tok/s = `completion_tokens` / (`t_last_chunk` - first generated token), where the first generated token is the earliest non-empty reasoning or content delta. Per-level aggregate tok/s = sum(`completion_tokens` in a repeat) / concurrent window (first `t_sent` to last chunk), averaged over repeats. Backend `usage.prompt_tokens` and `usage.completion_tokens` are the truth. Raw numbers are in the JSON.

Additional facts: backend `prompt_tokens` ranged 135-138 across the 9 requests; `completion_tokens` ranged 553-869 (max_tokens 1024, all `finish_reason=stop`); `reasoning_chars` ranged 2204-3577; `content_chars` ranged 372-580.

## Anomalies

- `ollama ps` reported `CONTEXT 4096` both before and after the run while the live `llama-server.exe` command line (PID 1556) contained `-c 8192 -np 2` with `--context-shift --keep 4`; `ollama ps` also reported `100% GPU` both times.
- `server.log` (`C:\Users\<user>\AppData\Local\Ollama\server.log`) was last modified 2026-12-20 22:58:44; its last `starting llama-server` line is from 22:50:37 with `-c 65536 -np 1 ... -b 512 -ub 512`, not the live config B server (PID 1556, `-c 8192 -np 2 ... -b 1024 -ub 1024`). `ollama.exe serve` PID 26648.
- `ollama ps` `UNTIL` changed from `2 minutes from now` before the run (09:40:31 +03:30) to `4 minutes from now` after the run (09:41:50 +03:30); the model was loaded both before and after.
- `--vary-prompt` added a 24-char `[vary-<16-hex>] ` prefix to the 562-char base prompt (586 chars per request; approx 141 -> 147 tokens); backend `prompt_tokens` ranged 135-138 across the 9 unique prefixes.
- No request errors: all 9 requests recorded HTTP 200, `finish_reason=stop`, `saw_done=true`, and `parse_errors=0`.
