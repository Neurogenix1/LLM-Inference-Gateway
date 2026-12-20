# Stage 4a.2 Ollama probe - config A2 summary

## Environment

- Model: `qwen3:4b` (ID `359d7dd4bcda`; Qwen3-4B-Thinking-2507)
- Ollama: 0.30.8 on Windows; server process `ollama.exe serve` PID 28360 (same config A server; not restarted for these runs)
- Probe note: `qwen3:4b Thinking-2507, config A: ctx 8192, np 1`
- Run timestamps (UTC): E2 en `20:00:32Z`, E5 `20:00:55Z`, E2 fa `20:01:13Z`, E2 code `20:01:27Z`, E4 vary `20:01:37Z` (local +03:30: 23:30:32 to 23:32:29)
- Flags: `--repeat 3 --timeout 600`, temperature 0; E2/E5 `max_tokens=1`; E4 `--max-tokens 1024` (default) with `--vary-prompt --sizes 500,3000`.
- E2 tokenizer: no `tokenizer.json` exists under `tools/probe/`; `--tokenizer` was not passed; tokenizer columns are `-`.
- All probe requests in these runs recorded HTTP 200 with no request errors; E4 requests all finished with `finish_reason=stop`; E5 requests all finished with `finish_reason=length`.
- Model state before the runs: `ollama ps` was empty at 2026-12-20 23:26:56 +03:30; E2 en loaded `qwen3:4b` (new `llama-server.exe` PID 8880).
- `ollama ps` after E2 en (23:30:45 +03:30) and after all runs (23:32:44 +03:30) was identical:

```text
NAME        ID              SIZE      PROCESSOR    CONTEXT    UNTIL
qwen3:4b    359d7dd4bcda    3.9 GB    100% GPU     8192       4 minutes from now
```

- `-c 8192`, `-np 1` (live `llama-server.exe` PID 8880 command line: `... --port 64981 ... -c 8192 -np 1 ... -b 1024 -ub 1024`; `ollama ps` reports `CONTEXT 8192`).
- `server.log` is stale for this server; see Anomalies.
- Raw JSON: `results/usage-qwen3-4b-20261220T200032Z.json` (E2 en), `results/ctx-qwen3-4b-20261220T200055Z.json` (E5), `results/usage-qwen3-4b-20261220T200113Z.json` (E2 fa), `results/usage-qwen3-4b-20261220T200127Z.json` (E2 code), `results/length-qwen3-4b-20261220T200137Z.json` (E4 vary); cached E4 comparison: `results/length-qwen3-4b-20261220T194935Z.json`.

## E5 ctx (calibrated)

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Calibration: 4046 chars, approx 1012 tokens -> status 200, backend prompt_tokens 763, completion_tokens 1, finish_reason `length`, ratio 0.754, elapsed 804.7 ms. Response message: `"content":"","reasoning":"Okay"`; error body `-`.

Context: 8192 (source: `ollama ps`; `qwen3:4b`, ID `359d7dd4bcda`, 3.9 GB, 100% GPU).

Targets: 1.25x -> target real 10240.0 tokens, approx requested 13582, actual approx 13598, sent chars 54392, calibrated sent tokens 10252.2. 1.60x -> target real 13107.2 tokens, approx requested 17385, actual approx 17402, sent chars 69605, calibrated sent tokens 13120.3.

Classification: error = non-2xx/transport; truncated = backend `prompt_tokens <= context` while calibrated sent length > 1.10 x context; works = backend `prompt_tokens >= 0.90` x calibrated sent length. `max_tokens=1`; temperature=0.

| multiplier | target real tok | approx tok | repeat | status | outcome | sent chars | calibrated sent tok | backend prompt_tok (truth) | backend/calibrated ratio | finish_reason | completion_tokens | error | error body |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1.25 | 10240.0 | 13598 | 1 | 200 | truncated | 54392 | 10252.2 | 8191 | 0.799 | length | 1 | - | - |
| 1.25 | 10240.0 | 13598 | 2 | 200 | truncated | 54392 | 10252.2 | 8191 | 0.799 | length | 1 | - | - |
| 1.25 | 10240.0 | 13598 | 3 | 200 | truncated | 54392 | 10252.2 | 8191 | 0.799 | length | 1 | - | - |
| 1.60 | 13107.2 | 17402 | 1 | 200 | truncated | 69605 | 13120.3 | 8191 | 0.624 | length | 1 | - | - |
| 1.60 | 13107.2 | 17402 | 2 | 200 | truncated | 69605 | 13120.3 | 8191 | 0.624 | length | 1 | - | - |
| 1.60 | 13107.2 | 17402 | 3 | 200 | truncated | 69605 | 13120.3 | 8191 | 0.624 | length | 1 | - | - |

Notes: calibration ratio = backend `usage.prompt_tokens` / approx tokens for the ~1000-approx-token prompt. Target approx tokens = round(target real tokens / calibration ratio); calibrated sent tokens = approx tokens x calibration ratio. Classification uses backend `usage.prompt_tokens` as the truth. Raw numbers are in the JSON.

## E2 usage - en

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Each conversation message carries the same `en` text (repeated synthetic English sentences; target ~80 tokens; 347 chars per message). Approx count = sum(ceil(chars/4) + 4) over messages (gateway formula). No `--tokenizer` supplied; tokenizer columns are `-`.

| msgs | repeat | status | backend prompt_tok (truth) | approx count | approx delta | approx delta/msg | ratio (backend/approx) | completion_tokens | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 1 | 200 | 78 | 91 | -13 | -13.00 | 0.857 | 1 | - |
| 1 | 2 | 200 | 78 | 91 | -13 | -13.00 | 0.857 | 1 | - |
| 1 | 3 | 200 | 78 | 91 | -13 | -13.00 | 0.857 | 1 | - |
| 3 | 1 | 200 | 224 | 273 | -49 | -16.33 | 0.821 | 1 | - |
| 3 | 2 | 200 | 224 | 273 | -49 | -16.33 | 0.821 | 1 | - |
| 3 | 3 | 200 | 224 | 273 | -49 | -16.33 | 0.821 | 1 | - |
| 6 | 1 | 200 | 443 | 546 | -103 | -17.17 | 0.811 | 1 | - |
| 6 | 2 | 200 | 443 | 546 | -103 | -17.17 | 0.811 | 1 | - |
| 6 | 3 | 200 | 443 | 546 | -103 | -17.17 | 0.811 | 1 | - |

Notes: delta = backend prompt_tokens - our approx count; delta/msg = delta / message_count; ratio = backend prompt_tokens / approx count. Backend `usage.prompt_tokens` is the truth. Repeats 1-3 were identical for each message count. Raw numbers are in the JSON.

## E2 usage - fa

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Each conversation message carries the same `fa` text (varied Persian prose with distinct sentences; target ~80 tokens; 347 chars per message). Approx count = sum(ceil(chars/4) + 4) over messages (gateway formula). No `--tokenizer` supplied; tokenizer columns are `-`.

| msgs | repeat | status | backend prompt_tok (truth) | approx count | approx delta | approx delta/msg | ratio (backend/approx) | completion_tokens | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 1 | 200 | 216 | 91 | 125 | 125.00 | 2.374 | 1 | - |
| 1 | 2 | 200 | 216 | 91 | 125 | 125.00 | 2.374 | 1 | - |
| 1 | 3 | 200 | 216 | 91 | 125 | 125.00 | 2.374 | 1 | - |
| 3 | 1 | 200 | 638 | 273 | 365 | 121.67 | 2.337 | 1 | - |
| 3 | 2 | 200 | 638 | 273 | 365 | 121.67 | 2.337 | 1 | - |
| 3 | 3 | 200 | 638 | 273 | 365 | 121.67 | 2.337 | 1 | - |
| 6 | 1 | 200 | 1272 | 546 | 726 | 121.00 | 2.330 | 1 | - |
| 6 | 2 | 200 | 1272 | 546 | 726 | 121.00 | 2.330 | 1 | - |
| 6 | 3 | 200 | 1272 | 546 | 726 | 121.00 | 2.330 | 1 | - |

Notes: delta = backend prompt_tokens - our approx count; delta/msg = delta / message_count; ratio = backend prompt_tokens / approx count. Backend `usage.prompt_tokens` is the truth. Repeats 1-3 were identical for each message count. Raw numbers are in the JSON.

## E2 usage - code

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Each conversation message carries the same `code` text (Python snippet repeated with varied identifiers; target ~80 tokens; 347 chars per message). Approx count = sum(ceil(chars/4) + 4) over messages (gateway formula). No `--tokenizer` supplied; tokenizer columns are `-`.

| msgs | repeat | status | backend prompt_tok (truth) | approx count | approx delta | approx delta/msg | ratio (backend/approx) | completion_tokens | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 1 | 200 | 144 | 91 | 53 | 53.00 | 1.582 | 1 | - |
| 1 | 2 | 200 | 144 | 91 | 53 | 53.00 | 1.582 | 1 | - |
| 1 | 3 | 200 | 144 | 91 | 53 | 53.00 | 1.582 | 1 | - |
| 3 | 1 | 200 | 422 | 273 | 149 | 49.67 | 1.546 | 1 | - |
| 3 | 2 | 200 | 422 | 273 | 149 | 49.67 | 1.546 | 1 | - |
| 3 | 3 | 200 | 422 | 273 | 149 | 49.67 | 1.546 | 1 | - |
| 6 | 1 | 200 | 840 | 546 | 294 | 49.00 | 1.538 | 1 | - |
| 6 | 2 | 200 | 840 | 546 | 294 | 49.00 | 1.538 | 1 | - |
| 6 | 3 | 200 | 840 | 546 | 294 | 49.00 | 1.538 | 1 | - |

Notes: delta = backend prompt_tokens - our approx count; delta/msg = delta / message_count; ratio = backend prompt_tokens / approx count. Backend `usage.prompt_tokens` is the truth. Repeats 1-3 were identical for each message count. Raw numbers are in the JSON.

## E4 length - cached vs --vary-prompt

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Cached = earlier Stage 4a.1 E4 run (`19:49:35Z`, no `--vary-prompt`; identical prompt for every repeat). Vary = this run (`20:01:37Z`, `--vary-prompt`; unique `[vary-<hex>] ` prefix at the start of every request prompt). `max_tokens=1024`; temperature=0; sizes 500 and 3000; repeat 3. Target prompt lengths are approximate; backend `usage.prompt_tokens` is the truth. `approx tok` and `sent chars` include the vary prefix in the vary rows.

- Cached `approx tok` / `sent chars`: 533 / 2130 at size 500; 3034 / 12133 at size 3000.
- Vary `approx tok` / `sent chars`: 539 / 2154 at size 500; 3040 / 12157 at size 3000.
- Vary tokens (6 unique, one per request): 500 -> `dd6a5e0ceebf9cb4`, `8c9894e6fb5b3d4c`, `64c4e45fcd58d296`; 3000 -> `57effdcb9daeb4e0`, `ce1c5c795fe6fc38`, `75b18bab8b7bd669`.

### Size 500

| mode | repeat | vary token | status | prompt_tok (truth) | approx tok | sent chars | completion_tok | finish_reason | headers ms | TTFT first-any ms | TTFT content ms | total ms | prompt tok/s | decode tok/s | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| cached | 1 | - | 200 | 428 | 533 | 2130 | 575 | stop | 329.5 | 329.9 | 7252.2 | 7912.6 | 1297.50 | 75.83 | - |
| cached | 2 | - | 200 | 428 | 533 | 2130 | 685 | stop | 331.3 | 331.5 | 8526.0 | 9180.7 | 1291.13 | 77.41 | - |
| cached | 3 | - | 200 | 428 | 533 | 2130 | 685 | stop | 335.8 | 336.2 | 8668.7 | 9342.2 | 1273.09 | 76.06 | - |
| vary | 1 | dd6a5e0ceebf9cb4 | 200 | 443 | 539 | 2154 | 615 | stop | 775.8 | 776.5 | 7615.4 | 8632.0 | 570.53 | 78.29 | - |
| vary | 2 | 8c9894e6fb5b3d4c | 200 | 447 | 539 | 2154 | 568 | stop | 483.6 | 483.8 | 7077.1 | 7733.7 | 923.97 | 78.35 | - |
| vary | 3 | 64c4e45fcd58d296 | 200 | 447 | 539 | 2154 | 540 | stop | 484.4 | 484.9 | 6684.4 | 7329.1 | 921.90 | 78.90 | - |

### Size 3000

| mode | repeat | vary token | status | prompt_tok (truth) | approx tok | sent chars | completion_tok | finish_reason | headers ms | TTFT first-any ms | TTFT content ms | total ms | prompt tok/s | decode tok/s | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| cached | 1 | - | 200 | 2383 | 3034 | 12133 | 480 | stop | 743.6 | 743.8 | 7000.2 | 7914.0 | 3203.78 | 66.94 | - |
| cached | 2 | - | 200 | 2383 | 3034 | 12133 | 422 | stop | 198.7 | 198.8 | 5197.7 | 6085.0 | 11984.75 | 71.69 | - |
| cached | 3 | - | 200 | 2383 | 3034 | 12133 | 422 | stop | 195.9 | 196.1 | 5580.1 | 6496.5 | 12152.91 | 66.98 | - |
| vary | 1 | 57effdcb9daeb4e0 | 200 | 2398 | 3040 | 12157 | 632 | stop | 1323.6 | 1323.9 | 8868.3 | 9871.4 | 1811.26 | 73.94 | - |
| vary | 2 | ce1c5c795fe6fc38 | 200 | 2399 | 3040 | 12157 | 432 | stop | 1685.2 | 1685.5 | 6595.8 | 7450.5 | 1423.30 | 74.94 | - |
| vary | 3 | 75b18bab8b7bd669 | 200 | 2400 | 3040 | 12157 | 667 | stop | 1677.3 | 1677.5 | 9873.1 | 10657.9 | 1430.74 | 74.27 | - |

Notes: prompt_tok is backend `usage.prompt_tokens` (truth). prompt tok/s = prompt_tokens / (first generated token - t_sent), where the first generated token is the earliest non-empty reasoning or content delta (falls back to first-any chunk). decode tok/s = completion_tokens / (t_last_chunk - first generated token). Raw numbers are in the JSON.

## Anomalies

- `server.log` (`C:\Users\<user>\AppData\Local\Ollama\server.log`) was last modified 2026-12-20 22:58:44; its last `starting llama-server` line is from 22:50:37 (prior process) with `-c 65536 -np 1`, not the live config A server. The live `llama-server.exe` PID 8880 command line showed `-c 8192 -np 1` and `-b 1024 -ub 1024`; `ollama ps` showed `CONTEXT 8192` and `100% GPU`. `ollama.exe serve` PID 28360.
- Before the runs `ollama ps` was empty at 23:26:56 +03:30; E2 en loaded the model (new `llama-server.exe` PID 8880).
- E5 calibration: 4046 chars, approx 1012 tokens, backend `prompt_tokens` 763, ratio 0.754, status 200, completion_tokens 1, finish_reason `length`, content_chars 0, reasoning_chars 4 (`"content":"","reasoning":"Okay"`), elapsed 804.7 ms; no error body.
- E5 target 1.25: approx requested 13582, actual approx 13598, sent chars 54392, calibrated sent 10252.2. E5 target 1.60: approx requested 17385, actual approx 17402, sent chars 69605, calibrated sent 13120.3.
- E5 oversized requests: all 6 repeats returned HTTP 200 with outcome `truncated`, backend `usage.prompt_tokens` 8191 (context 8192), finish_reason `length`, completion_tokens 1, content_chars 0, reasoning_chars 4, no error body. Elapsed ms: 1.25x 4313.9 / 220.5 / 220.2; 1.6x 5244.6 / 225.0 / 230.6 (repeat 1 higher than repeats 2-3 at both multipliers).
- E2: repeats 1-3 were identical for each message count in all three languages; all requests HTTP 200, completion_tokens 1. All three languages used 347 chars per message and approx counts 91 / 273 / 546. Backend prompt_tokens and ratio: en 78 / 224 / 443 (0.857 / 0.821 / 0.811); fa 216 / 638 / 1272 (2.374 / 2.337 / 2.330); code 144 / 422 / 840 (1.582 / 1.546 / 1.538). No `tokenizer.json` under `tools/probe/`; tokenizer columns are `-`.
- E4 prompt_tok: cached rows were constant per size (428 at 500; 2383 at 3000); vary rows varied per repeat (500: 443 / 447 / 447; 3000: 2398 / 2399 / 2400). `approx tok` / `sent chars`: cached 533 / 2130 at 500 and 3034 / 12133 at 3000; vary 539 / 2154 at 500 and 3040 / 12157 at 3000.
- E4 completion_tokens: cached 500 = 575 / 685 / 685 and cached 3000 = 480 / 422 / 422 (repeats 2-3 matched at each size); vary 500 = 615 / 568 / 540 and vary 3000 = 632 / 432 / 667 (all three repeats differed at each size).
- E4 reasoning/content: cached 500 reasoning_chars 2621 / 3194 / 3194, content_chars 241 / 253 / 253, reasoning chunks 524 / 631 / 631, content chunks 48 / 51 / 51; cached 3000 reasoning_chars 1924 / 1703 / 1703, content_chars 338 / 320 / 320, reasoning chunks 412 / 359 / 359, content chunks 65 / 60 / 60. Vary 500 reasoning_chars 2634 / 2465 / 2413, content_chars 423 / 285 / 252, reasoning chunks 534 / 513 / 488, content chunks 78 / 52 / 49; vary 3000 reasoning_chars 2667 / 1830 / 3022, content_chars 418 / 327 / 332, reasoning chunks 554 / 366 / 607, content chunks 75 / 63 / 57.
- E4: all cached and vary rows returned HTTP 200 with finish_reason `stop` and no errors; the vary run used 6 unique vary tokens.
