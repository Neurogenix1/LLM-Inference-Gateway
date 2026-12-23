# Stage 4a.1 Ollama probe - config A summary

## Environment

- Model: `qwen3:4b` (ID `359d7dd4bcda`, size 2.5 GB per `ollama list`; Qwen3-4B-Thinking-2507)
- Ollama: 0.30.8 on Windows; server process `ollama.exe serve` PID 28360, started 2026-12-20 23:07:25 +03:30
- Probe note: `qwen3:4b Thinking-2507, config A: ctx 8192, np 1`
- Run timestamps (UTC): E1 cold `19:46:29Z`, E1 warm `19:47:24Z`, E2 `19:47:51Z`, E5 `19:48:08Z`, E6 `19:48:22Z`, E7 `19:49:27Z`, E4 `19:49:35Z` (local +03:30: 23:16:29 to 23:21:12)
- Flags: `--repeat 3 --timeout 600`, temperature 0; `--max-tokens 1024` (default) for E1/E4/E6; E7 `--max-tokens` default 20; E2/E5 fixed `max_tokens=1`.
- E2 tokenizer: no `tokenizer.json` exists under `tools/probe/`; `--tokenizer` was not passed.
- Stream delta fields observed: `content`, `reasoning`, `role`; reasoning delta field: `reasoning`; unknown delta fields: none. Non-stream message fields observed: `content`, `reasoning`, `role`; unknown message fields: none.
- All probe requests recorded HTTP 200 with no request errors.

`ollama ps` after the first request (2026-12-20 23:17:08 +03:30) and after all runs (2026-12-20 23:21:37 +03:30) was identical:

```text
NAME        ID              SIZE      PROCESSOR    CONTEXT    UNTIL
qwen3:4b    359d7dd4bcda    3.9 GB    100% GPU     8192       4 minutes from now
```

- `-c 8192`, `-np 1` (live `llama-server.exe` PID 27920 command line while the model was loaded: `... --port 60698 ... -c 8192 -np 1 ... -b 1024 -ub 1024`; `ollama ps` also reports `CONTEXT 8192`).
- `server.log` last `starting llama-server` line is stale; see Anomalies.

## E1 stream - cold

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Prompt approx tokens: 78; max_tokens=1024; temperature=0.

| repeat | label | status | prompt_tok (truth) | completion_tok | headers ms | TTFT first-any ms | TTFT content ms | total ms | reasoning chunks | content chunks | reasoning chars | decode tok/s | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | cold | 200 | 70 | 559 | 6909.9 | 6910.4 | 13245.4 | 14470.3 | 463 | 93 | 2195 | 73.94 | - |
| 2 | cold | 200 | 70 | 498 | 320.7 | 321.0 | 6437.1 | 7039.1 | 449 | 46 | 2145 | 74.13 | - |
| 3 | cold | 200 | 70 | 498 | 280.0 | 280.3 | 6324.3 | 6925.3 | 449 | 46 | 2145 | 74.94 | - |

Delta fields seen: content, reasoning, role
Reasoning delta fields seen: reasoning

Notes: prompt_tok is the backend's usage.prompt_tokens (truth). TTFT first-any ms = t_first_any_chunk - t_sent; TTFT content ms = t_first_content_chunk - t_sent. Decode tok/s = completion_tokens / (t_last_chunk - first generated token), where the first generated token is the earliest non-empty reasoning or content delta; completion_tokens includes reasoning tokens. Raw perf_counter values are in the JSON.

## E1 stream - warm

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Prompt approx tokens: 78; max_tokens=1024; temperature=0.

| repeat | label | status | prompt_tok (truth) | completion_tok | headers ms | TTFT first-any ms | TTFT content ms | total ms | reasoning chunks | content chunks | reasoning chars | decode tok/s | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | warm | 200 | 70 | 498 | 462.1 | 462.4 | 6247.4 | 6848.6 | 449 | 46 | 2145 | 77.98 | - |
| 2 | warm | 200 | 70 | 498 | 191.7 | 191.9 | 5963.9 | 6561.1 | 449 | 46 | 2145 | 78.19 | - |
| 3 | warm | 200 | 70 | 498 | 183.5 | 183.7 | 6112.8 | 6715.9 | 449 | 46 | 2145 | 76.24 | - |

Delta fields seen: content, reasoning, role
Reasoning delta fields seen: reasoning

Notes: prompt_tok is the backend's usage.prompt_tokens (truth). TTFT first-any ms = t_first_any_chunk - t_sent; TTFT content ms = t_first_content_chunk - t_sent. Decode tok/s = completion_tokens / (t_last_chunk - first generated token), where the first generated token is the earliest non-empty reasoning or content delta; completion_tokens includes reasoning tokens. Raw perf_counter values are in the JSON.

## E2 usage

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Each conversation message carries the same synthetic text (target ~80 tokens). Approx count = sum(ceil(chars/4) + 4) over messages (gateway formula).
No --tokenizer supplied; tokenizer columns are '-'.

| msgs | repeat | status | backend prompt_tok (truth) | approx count | approx delta | approx delta/msg | tokenizer count | tok delta | tok delta/msg | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 1 | 200 | 78 | 91 | -13 | -13.00 | - | - | - | - |
| 1 | 2 | 200 | 78 | 91 | -13 | -13.00 | - | - | - | - |
| 1 | 3 | 200 | 78 | 91 | -13 | -13.00 | - | - | - | - |
| 3 | 1 | 200 | 224 | 273 | -49 | -16.33 | - | - | - | - |
| 3 | 2 | 200 | 224 | 273 | -49 | -16.33 | - | - | - | - |
| 3 | 3 | 200 | 224 | 273 | -49 | -16.33 | - | - | - | - |
| 6 | 1 | 200 | 443 | 546 | -103 | -17.17 | - | - | - | - |
| 6 | 2 | 200 | 443 | 546 | -103 | -17.17 | - | - | - | - |
| 6 | 3 | 200 | 443 | 546 | -103 | -17.17 | - | - | - | - |

Notes: delta = backend prompt_tokens - our count; delta/msg = delta / message_count. Backend usage.prompt_tokens is always the truth. Raw numbers are in the JSON.

## E5 ctx

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Sent prompt: 40035 chars, approx 10009 tokens. Outcome 'truncated' if backend usage.prompt_tokens < 0.80 x sent approx tokens.

| repeat | status | outcome | sent chars | sent approx tok | backend prompt_tok (truth) | backend/sent ratio | error |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 200 | truncated | 40035 | 10009 | 7834 | 0.783 | - |
| 2 | 200 | truncated | 40035 | 10009 | 7834 | 0.783 | - |
| 3 | 200 | truncated | 40035 | 10009 | 7834 | 0.783 | - |

Notes: outcomes are error (non-2xx/transport failure), truncated (backend prompt_tokens far below the sent estimate), works (backend prompt_tokens close to sent estimate), or unknown (no usage). Backend usage.prompt_tokens is the truth. Raw numbers are in the JSON.

## E6 compat

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Three compatibility probes with temperature=0, max_tokens=1024.

| case | description | repeat | status | ok | usage | chunks | error | body excerpt |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| stream_false | stream:false | 1 | 200 | yes | yes | - | - | {"id":"chatcmpl-658","object":"chat.completion","created":1797796111,"model":"qwen3:4b","system_fingerprint... |
| stream_false | stream:false | 2 | 200 | yes | yes | - | - | {"id":"chatcmpl-433","object":"chat.completion","created":1797796118,"model":"qwen3:4b","system_fingerprint... |
| stream_false | stream:false | 3 | 200 | yes | yes | - | - | {"id":"chatcmpl-710","object":"chat.completion","created":1797796124,"model":"qwen3:4b","system_fingerprint... |
| stream_true_stream_options | stream:true with stream_options.include_usage | 1 | 200 | yes | yes | 479 | - | data: {"id":"chatcmpl-720","object":"chat.completion.chunk","created":1797796124,"model":"qwen3:4b","system... |
| stream_true_stream_options | stream:true with stream_options.include_usage | 2 | 200 | yes | yes | 479 | - | data: {"id":"chatcmpl-665","object":"chat.completion.chunk","created":1797796131,"model":"qwen3:4b","system... |
| stream_true_stream_options | stream:true with stream_options.include_usage | 3 | 200 | yes | yes | 479 | - | data: {"id":"chatcmpl-57","object":"chat.completion.chunk","created":1797796137,"model":"qwen3:4b","system_... |
| assistant_null_content_tool_calls | assistant content:null + tool_calls, then ... | 1 | 200 | yes | yes | - | - | {"id":"chatcmpl-485","object":"chat.completion","created":1797796146,"model":"qwen3:4b","system_fingerprint... |
| assistant_null_content_tool_calls | assistant content:null + tool_calls, then ... | 2 | 200 | yes | yes | - | - | {"id":"chatcmpl-639","object":"chat.completion","created":1797796149,"model":"qwen3:4b","system_fingerprint... |
| assistant_null_content_tool_calls | assistant content:null + tool_calls, then ... | 3 | 200 | yes | yes | - | - | {"id":"chatcmpl-173","object":"chat.completion","created":1797796152,"model":"qwen3:4b","system_fingerprint... |

Notes: status and a short body excerpt are reported per probe. Longer excerpts (up to 500 chars) and parsed usage are in the JSON.

## E7 maxtokens

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Requested a long answer with max_tokens=20; temperature=0. completion_tokens comes from backend usage.

| repeat | status | completion_tokens | prompt_tokens | total_tokens | finish_reason | within limit | content chars | reasoning chars | content empty while reasoning | elapsed ms | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 200 | 20 | 64 | 84 | length | yes | 0 | 94 | yes | 748.3 | - |
| 2 | 200 | 20 | 64 | 84 | length | yes | 0 | 94 | yes | 411.6 | - |
| 3 | 200 | 20 | 64 | 84 | length | yes | 0 | 94 | yes | 428.9 | - |

Notes: completion_tokens is the backend's usage.completion_tokens for a request that asked for a long answer with max_tokens=20. 'content empty while reasoning' = content_chars is 0 and reasoning_chars > 0. Reasoning excerpts and raw numbers are in the JSON.

## E4 length

Note: qwen3:4b Thinking-2507, config A: ctx 8192, np 1

Target prompt lengths are approximate; backend usage.prompt_tokens is the truth. max_tokens=1024; temperature=0.

| target tok | repeat | status | prompt_tok (truth) | approx tok | completion_tok | headers ms | TTFT first-any ms | TTFT content ms | total ms | prompt tok/s | decode tok/s | error |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 100 | 1 | 200 | 103 | 118 | 592 | 425.5 | 426.1 | 7190.6 | 7874.0 | 241.72 | 79.49 | - |
| 100 | 2 | 200 | 103 | 118 | 591 | 264.6 | 264.7 | 7087.9 | 7675.8 | 389.08 | 79.75 | - |
| 100 | 3 | 200 | 103 | 118 | 591 | 264.4 | 264.6 | 7176.4 | 7768.2 | 389.25 | 78.76 | - |
| 500 | 1 | 200 | 428 | 533 | 575 | 329.5 | 329.9 | 7252.2 | 7912.6 | 1297.50 | 75.83 | - |
| 500 | 2 | 200 | 428 | 533 | 685 | 331.3 | 331.5 | 8526.0 | 9180.7 | 1291.13 | 77.41 | - |
| 500 | 3 | 200 | 428 | 533 | 685 | 335.8 | 336.2 | 8668.7 | 9342.2 | 1273.09 | 76.06 | - |
| 1500 | 1 | 200 | 1208 | 1531 | 739 | 551.6 | 551.9 | 9647.6 | 10359.4 | 2188.98 | 75.35 | - |
| 1500 | 2 | 200 | 1208 | 1531 | 604 | 198.9 | 199.0 | 7477.5 | 8275.6 | 6069.79 | 74.78 | - |
| 1500 | 3 | 200 | 1208 | 1531 | 604 | 188.4 | 188.5 | 7386.2 | 8224.8 | 6406.94 | 75.16 | - |
| 3000 | 1 | 200 | 2383 | 3034 | 480 | 743.6 | 743.8 | 7000.2 | 7914.0 | 3203.78 | 66.94 | - |
| 3000 | 2 | 200 | 2383 | 3034 | 422 | 198.7 | 198.8 | 5197.7 | 6085.0 | 11984.75 | 71.69 | - |
| 3000 | 3 | 200 | 2383 | 3034 | 422 | 195.9 | 196.1 | 5580.1 | 6496.5 | 12152.91 | 66.98 | - |

Notes: prompt_tok is backend usage.prompt_tokens (truth). prompt tok/s = prompt_tokens / (first generated token - t_sent), where the first generated token is the earliest non-empty reasoning or content delta (falls back to first-any chunk). decode tok/s = completion_tokens / (t_last_chunk - first generated token). Raw numbers are in the JSON.

## Anomalies

- `server.log` (`C:\Users\<user>\AppData\Local\Ollama\server.log`) was last modified 2026-12-20 22:58:44; its last `starting llama-server` line is from 22:50:37 (prior process) with `-c 65536 -np 1`, not the config A server. The running config A `llama-server.exe` process (PID 27920) command line showed `-c 8192 -np 1` and `-b 1024 -ub 1024`; `ollama ps` showed `CONTEXT 8192`.
- E1 cold repeat 1 included model load: headers 6909.9 ms, TTFT first-any 6910.4 ms, TTFT content 13245.4 ms, completion_tokens 559, reasoning_chars 2195, content_chars 466. Cold repeats 2-3 and warm repeats 1-3 all had completion_tokens 498, reasoning_chars 2145, content_chars 224. With `--repeat 3`, only cold repeat 1 was cold.
- E5 sent approx 10009 tokens; all 3 repeats returned HTTP 200 with outcome `truncated`, backend `usage.prompt_tokens` 7834 (ratio 0.783), completion_tokens 1, content_chars 0. Response body excerpt: `"content":"","reasoning":"Okay"`, finish_reason `length`.
- E7 all 3 repeats: HTTP 200, completion_tokens 20, finish_reason `length`, content_chars 0, reasoning_chars 94, `content_empty_while_reasoning` = yes.
- E2: no `tokenizer.json` under `tools/probe/`, so tokenizer columns are `-`. Backend prompt_tokens 78/224/443 vs approx 91/273/546; delta -13/-49/-103 (-13.00/-16.33/-17.17 per message). Repeats 1-3 were identical for each message count.
- E4: backend prompt_tokens were below approx counts for every size (103 vs 118, 428 vs 533, 1208 vs 1531, 2383 vs 3034). For every size, repeat 1 had a different completion_tokens and higher TTFT first-any than repeats 2-3; repeats 2 and 3 matched each other in completion_tokens, reasoning_chars, and content_chars (100: 591/2642/224; 500: 685/3194/253; 1500: 604/2667/325; 3000: 422/1703/320). Repeat 1 values were 100: 592/2568/276; 500: 575/2621/241; 1500: 739/3363/292; 3000: 480/1924/338.
- E6 non-stream responses carried a `reasoning` field in `choices[0].message` (stream_false reasoning_chars 2375/2137/2137, content_chars 113/154/154; assistant_null_content_tool_calls reasoning_chars 849/871/871, content_chars 65/65/65); `stream_true_stream_options` returned 479 chunks per repeat and usage present. No request errors were recorded.
