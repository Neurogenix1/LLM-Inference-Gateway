# Stage 4a.3 Ollama probe - config A3 summary

## Environment

- Model: `qwen3:4b` (ID `359d7dd4bcda`; Qwen3-4B-Thinking-2507)
- Ollama: 0.30.8 on Windows; server process `ollama.exe serve` PID 28360 (same config A server; not restarted for these runs)
- Probe note: `qwen3:4b Thinking-2507, config A: ctx 8192, np 1`
- Run timestamp (UTC): E5b `2026-12-21T05:59:29Z` (local +03:30: started 09:29:29, post-run state checked 09:30:03)
- Flags: `ctxb --repeat 3 --timeout 600 --max-tokens 1024,2048 --baseline-tokens 6000 --baseline-max-tokens 1024`; temperature 0; non-streaming requests.
- Before the run: `ollama ps` was empty at 2026-12-21 09:29:22 +03:30; calibration was the first request (elapsed 6201.6 ms), and after the run `ollama ps` showed `qwen3:4b` loaded.
- `ollama ps` after the run (2026-12-21 09:30:03 +03:30):

```text
NAME        ID              SIZE      PROCESSOR    CONTEXT    UNTIL
qwen3:4b    359d7dd4bcda    3.9 GB    100% GPU     8192       4 minutes from now
```

- `-c 8192`, `-np 1` (live `llama-server.exe` PID 17728 command line: `... --port 52997 ... -c 8192 -np 1 ... -b 1024 -ub 1024`; `ollama ps` reports `CONTEXT 8192`, `100% GPU`).
- `server.log` is stale for this server; see Anomalies.
- Raw JSON: `results/ctxb-qwen3-4b-20261221T055929Z.json`.
- E2 tokenizer check: no `tokenizer.json` exists under `tools/probe/` (recursive search); E2 en/fa/code with `--tokenizer` was skipped and no E2 runs were made in Stage 4a.3.
- All requests in the run (calibration, 6 target, 1 baseline) recorded HTTP 200 with no request errors.

## E5b ctx-max-tokens

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Calibration: 4046 chars, approx 1012 tokens -> status 200, backend prompt_tokens 763, completion_tokens 1, finish_reason `length`, ratio 0.754, elapsed 6201.6 ms.

Context: 8192 (source: `ollama ps`; `qwen3:4b`, ID `359d7dd4bcda`, 3.9 GB, 100% GPU).

1.25x context target (same calibrated prompt for all six target repeats): target real 10240.0 tokens, approx requested 13582, actual approx 13598, sent chars 54392, calibrated sent tokens 10252.2.

Cut classification: `ctx-1` = backend `prompt_tokens == context - 1`; `ctx-max_tokens` = backend `prompt_tokens == context - max_tokens`; `not cut` = backend `prompt_tokens >= 0.90` x calibrated sent tokens; `error`/`unknown`/`other` otherwise. temperature=0.

| max_tokens | repeat | status | backend prompt_tok (truth) | completion_tokens | total_tokens | finish_reason | cut | ctx - prompt_tok | sent chars | approx tok | calibrated sent tok | elapsed ms | error | error body |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1024 | 1 | 200 | 8191 | 1 | 8192 | length | ctx-1 | 1 | 54392 | 13598 | 10252.2 | 4380.6 | - | - |
| 1024 | 2 | 200 | 8191 | 1 | 8192 | length | ctx-1 | 1 | 54392 | 13598 | 10252.2 | 246.1 | - | - |
| 1024 | 3 | 200 | 8191 | 1 | 8192 | length | ctx-1 | 1 | 54392 | 13598 | 10252.2 | 232.4 | - | - |
| 2048 | 1 | 200 | 8191 | 1 | 8192 | length | ctx-1 | 1 | 54392 | 13598 | 10252.2 | 221.3 | - | - |
| 2048 | 2 | 200 | 8191 | 1 | 8192 | length | ctx-1 | 1 | 54392 | 13598 | 10252.2 | 228.4 | - | - |
| 2048 | 3 | 200 | 8191 | 1 | 8192 | length | ctx-1 | 1 | 54392 | 13598 | 10252.2 | 320.8 | - | - |

All six target repeats: backend prompt_tokens 8191, cut `ctx-1`, completion_tokens 1, finish_reason `length`, backend/calibrated ratio 0.799. No target repeat returned backend prompt_tokens 7168 (`context - 1024`) or 6144 (`context - 2048`).

Baseline: target real 6000 tokens, max_tokens=1024, approx requested 7958, actual approx 7967, sent chars 31867, calibrated sent tokens 6006.7.

| target real tok | max_tokens | repeat | status | backend prompt_tok (truth) | completion_tokens | total_tokens | finish_reason | cut | ctx - prompt_tok | sent chars | approx tok | calibrated sent tok | elapsed ms | error | error body |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 6000.0 | 1024 | 1 | 200 | 5804 | 437 | 6241 | stop | not cut | 2388 | 31867 | 7967 | 6006.7 | 11355.2 | - | - |

Notes: calibration ratio = backend `usage.prompt_tokens` / approx tokens for the ~1000-approx-token prompt. Target approx tokens = round(target real tokens / calibration ratio); calibrated sent tokens = approx tokens x calibration ratio. Backend `usage.prompt_tokens`, `completion_tokens`, and `finish_reason` are from the backend response. Raw numbers are in the JSON.

## E2 usage - tokenizer check

- No `tokenizer.json` exists under `tools/probe/` (recursive search performed 2026-12-21 before the E5b run).
- E2 en/fa/code with `--tokenizer` was skipped; no E2 runs were made in Stage 4a.3.

## Anomalies

- `server.log` (`C:\Users\<user>\AppData\Local\Ollama\server.log`) was last modified 2026-12-20 22:58:44; its last `starting llama-server` line is from 22:50:37 (prior process) with `-c 65536 -np 1`, not the live config A server. The live `llama-server.exe` PID 17728 command line showed `-c 8192 -np 1` and `-b 1024 -ub 1024`; `ollama ps` showed `CONTEXT 8192` and `100% GPU`. `ollama.exe serve` PID 28360.
- Before the run `ollama ps` was empty at 09:29:22 +03:30; calibration was the first request (elapsed 6201.6 ms, vs 804.7 ms for the Stage 4a.2 E5 calibration). Calibration: 4046 chars, approx 1012 tokens, backend `prompt_tokens` 763, ratio 0.754, completion_tokens 1, finish_reason `length`.
- E5b target prompt: 54392 chars, approx requested 13582, actual approx 13598, calibrated sent 10252.2; backend prompt_tokens 8191 on all 6 repeats, backend/calibrated ratio 0.799.
- E5b target requests at both max_tokens 1024 and 2048: all 3 repeats each returned HTTP 200, backend prompt_tokens 8191, completion_tokens 1, total_tokens 8192, finish_reason `length`, cut `ctx-1`, `ctx - prompt_tok` 1, content_chars 0, reasoning_chars 4 (`"content":"","reasoning":"Okay"`), no error body. No target request returned prompt_tokens 7168 (ctx - 1024) or 6144 (ctx - 2048); all 6 returned 8191 (ctx - 1).
- E5b target elapsed ms: max_tokens 1024 -> 4380.6 / 246.1 / 232.4; max_tokens 2048 -> 221.3 / 228.4 / 320.8. Stage 4a.2 E5 1.25x target with max_tokens=1 elapsed 4313.9 / 220.5 / 220.2 ms and also returned backend prompt_tokens 8191, completion_tokens 1, finish_reason `length`.
- Baseline: status 200, backend prompt_tokens 5804, completion_tokens 437, total_tokens 6241, finish_reason `stop`, cut `not cut`, `ctx - prompt_tok` 2388, content_chars 2 (`"content":"OK"`), reasoning_chars 2081, elapsed 11355.2 ms, no error body. Prompt: 31867 chars, approx requested 7958, actual approx 7967, calibrated sent 6006.7; backend/calibrated ratio 0.966; backend/approx ratio 0.729.
- E5b prompt length facts: calibration 4046 chars / approx 1012 tokens; 1.25x target 54392 chars / approx requested 13582 / actual approx 13598; baseline 31867 chars / approx requested 7958 / actual approx 7967. Calibration ratio 0.754.
- E2 tokenizer re-run skipped: no `tokenizer.json` under `tools/probe/` (recursive search).
- All requests in the run recorded HTTP 200 with no request errors; `ollama ps` after the run showed the model loaded on `100% GPU` with `CONTEXT 8192`.
