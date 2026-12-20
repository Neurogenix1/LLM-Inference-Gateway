# Ollama probe (Stage 4a research tooling)

A small standalone CLI that measures a real Ollama server through its
OpenAI-compatible `POST /v1/chat/completions` endpoint. It is **not** part of the
gateway and sends all requests with `temperature: 0` and synthetic prompts made
from repeated plain sentences. Prompt targets are approximate; the backend's
own `usage.prompt_tokens` is always reported as the truth.

The tool needs Python 3.11+ and [uv](https://docs.astral.sh/uv/). The only
required runtime dependency is `httpx`; `tokenizers` is optional for E2.

## Setup

Run every command from this directory so the default `results/` directory is
`tools/probe/results/`:

```powershell
Set-Location C:\Users\<user>\Desktop\inferenc\tools\probe
uv sync
uv run probe --help

# Replace with the exact model tag printed by `ollama list`
$model = "qwen3:4b"
```

`uv run probe ...` syncs the environment automatically. To install the optional
tokenizer dependency once (needed only for E2's exact counts):

```powershell
uv sync --extra tokenizers
```

Every command accepts these common options:

```powershell
uv run probe stream --model $model --base-url http://127.0.0.1:11434 --repeat 3 --out results/
```

- `--out results/` writes one JSON file per invocation; the same markdown
  summary is printed to stdout.
- `--repeat` defaults to 3 for every command. Use `--repeat 1` for an expensive
  E5 run or for a clean cold E1 measurement.
- `--timeout` (seconds, default 180) is available for slow models; other
  command-specific flags are shown below.
- A failed request is recorded with its status and error and does not abort the
  remaining repeats or experiments. Check the `error` column and the JSON file.

## Collect by hand before and after each run

The probe records the model, base URL, endpoint, repeat count, labels, and
timestamp in JSON, but it cannot see Ollama's process state. Run this
PowerShell block in the same terminal and copy the output into your notes next
to the JSON filename:

```powershell
ollama --version
ollama list
ollama ps

"OLLAMA_NUM_PARALLEL     = " + $(if ($env:OLLAMA_NUM_PARALLEL) { $env:OLLAMA_NUM_PARALLEL } else { "<unset>" })
"OLLAMA_CONTEXT_LENGTH   = " + $(if ($env:OLLAMA_CONTEXT_LENGTH) { $env:OLLAMA_CONTEXT_LENGTH } else { "<unset>" })
"OLLAMA_MAX_LOADED_MODELS = " + $(if ($env:OLLAMA_MAX_LOADED_MODELS) { $env:OLLAMA_MAX_LOADED_MODELS } else { "<unset>" })
```

Note down by hand:

- `ollama list`: the exact model tag used for `$model` (for example
  `qwen3:4b`), its ID, and size.
- `ollama ps`: whether the model was already loaded, and after the run the
  `PROCESSOR` split (GPU/CPU), `CONTEXT`, and `UNTIL` columns. `ollama ps` after
  a run shows the context the server actually used.
- `OLLAMA_NUM_PARALLEL` and the context length values **if set** (for example
  `OLLAMA_CONTEXT_LENGTH`), plus any server flags or GUI settings that set
  them. Server environment variables only apply if the Ollama server itself was
  started with them.
- Whether a cold run was truly cold: `ollama ps` must be empty before the run.

## Per-experiment commands

### E1 — `stream` (headers vs first-token gap, cold and warm)

For a cold run, unload the model first, confirm `ollama ps` is empty, then run
with the `--label cold` flag and a single repeat. The tool prints a reminder and
records the `cold` label, but it does not unload the model for you. If
`ollama stop` is not available in your Ollama version, quit/restart Ollama
instead.

```powershell
# Cold run: model must not be loaded yet
$model = "qwen3:4b"
ollama stop $model
ollama ps
uv run probe stream --model $model --label cold --repeat 1 --out results/

# Warm run: model is loaded (for example after the cold run or a warm-up)
ollama ps
uv run probe stream --model $model --label warm --repeat 3 --out results/
```

The JSON records raw `t_sent`, `t_headers`, `t_first_chunk`,
`t_first_content_chunk`, `t_last_chunk`, and `t_stream_end` values. The table
reports headers ms (`t_headers - t_sent`), headers→first content ms
(`t_first_content_chunk - t_headers`), TTFT (`t_first_content_chunk - t_sent`),
and decode tok/s from the backend's `completion_tokens`.

### E2 — `usage` (prompt token usage vs our count)

Builds 1-, 3-, and 6-message conversations, each message containing the same
synthetic text, and compares the backend's `usage.prompt_tokens` with our
counts. The approximate count is always computed using the gateway formula:
`ceil(chars / 4) + 4` per message. With `--tokenizer`, the exact tokenizer
count is also computed as `tokenizer_tokens(without special tokens) + 4` per
message, plus Δ and Δ per message for both counts.

```powershell
uv run probe usage --model $model --out results/

# Exact tokenizer counts (needs the optional extra)
$tokenizer = "C:\path\to\tokenizer.json"
uv run --extra tokenizers probe usage --model $model --tokenizer $tokenizer --out results/
```

If `tokenizers` is missing or the tokenizer file cannot be loaded, the JSON
records `tokenizer_error` and the run continues with the backend usage and
approximate counts.

### E3 — `concurrency` (aggregate tokens/s per level)

Sends N simultaneous streams of the same prompt per level (all released through
a barrier), repeated `--repeat` times. Each request records TTFT and
`decode tokens/s = completion_tokens / (t_last_chunk - t_first_content_chunk)`;
each level reports aggregate tokens/s as total completion tokens divided by the
concurrent window (first send to last chunk, averaged over repeats).

```powershell
uv run probe concurrency --model $model --levels 1,2,3,4 --repeat 3 --out results/
```

Note the `ollama ps` output and `OLLAMA_NUM_PARALLEL` value: if the server runs
fewer parallel slots than the requested level, extra streams wait in Ollama's
queue rather than running simultaneously.

### E4 — `length` (prompt length scaling)

Streams prompts targeting several approximate lengths and reports backend
`usage.prompt_tokens` as the truth, headers/TTFT/total timings, prompt tok/s
(based on TTFT; includes prefill and first-token decode), and decode tok/s.

```powershell
uv run probe length --model $model --sizes 100,500,1500,3000 --repeat 3 --out results/
```

### E5 — `ctx` (prompt larger than the model's context)

Sends an oversized prompt and classifies each repeat as `error`, `truncated`
(backend `usage.prompt_tokens` is less than 80% of the sent approximate token
count), `works`, or `unknown` (no usage returned). The default target is
200,000 approximate tokens; raise it if the model's context is that large, and
check the model context shown by `ollama ps` / `ollama show` before running.

```powershell
# Use --repeat 1 if the oversized prompt is slow or memory-heavy
ollama ps
uv run probe ctx --model $model --target-tokens 200000 --repeat 1 --out results/
ollama ps
```

### E6 — `compat` (three compatibility probes)

Runs three requests and reports status and a short body excerpt for each:
(a) `stream: false`; (b) `stream: true` with `stream_options`
(`include_usage: true`); (c) a conversation with an assistant message whose
`content` is null and that carries `tool_calls`, followed by a `tool` message
(with a matching tool definition in the request).

```powershell
uv run probe compat --model $model --repeat 3 --out results/
```

### E7 — `maxtokens` (long answer with max_tokens=20)

Asks for a long, multi-paragraph answer while requesting `max_tokens: 20`, then
reports the backend's `usage.completion_tokens` (plus `finish_reason` and
whether it stayed within 20).

```powershell
uv run probe maxtokens --model $model --repeat 3 --out results/
```

## Output and measurement definitions

Each invocation prints a markdown summary table to stdout and writes a JSON file
named `<command>-<model>-<UTC timestamp>.json` (with a numeric suffix if needed)
under `--out`. The JSON has this shape:

```json
{
  "schema_version": 1,
  "command": "stream",
  "experiment": "E1",
  "timestamp": "2026-12-20T12:00:00Z",
  "environment": {
    "model": "...",
    "base_url": "http://127.0.0.1:11434",
    "endpoint": "http://127.0.0.1:11434/v1/chat/completions",
    "repeat": 3,
    "timestamp": "2026-12-20T12:00:00Z"
  },
  "data": {
    "...": "raw timings, usage objects, derived numbers, and per-request errors"
  }
}
```

All timestamps are raw `time.perf_counter()` values (seconds) so the same clock
can be compared within a run. Definitions:

- `t_sent`: immediately before the HTTP request is sent; baseline for latency.
- `t_headers`: when response headers arrive (streaming requests).
- `t_first_chunk`: first parsed SSE JSON chunk (may only carry role metadata).
- `t_first_content_chunk`: first SSE delta with non-empty content; the first
  generated token delivered to the client.
- `t_last_chunk`: the last parsed SSE JSON chunk (content, finish, or usage).
- `t_stream_end`: after the stream iteration ends (EOF, `[DONE]`, or error).
- `chunk_count`: number of parsed JSON SSE chunks (`[DONE]` is not counted).
- `headers_to_first_content_ms = t_first_content_chunk - t_headers`.
- `ttft_ms = t_first_content_chunk - t_sent` (streaming); for non-streaming
  requests there is no first-token observation, only `elapsed_ms`.
- `decode_tokens_per_s = completion_tokens / (t_last_chunk - t_first_content_chunk)`
  using the backend's `usage.completion_tokens`.
- E3 aggregate tokens/s: sum of `completion_tokens` across the batch divided by
  the concurrent window (minimum `t_sent` to maximum `t_last_chunk`, falling
  back to wall time if timings are missing).

`ollama list`, `ollama ps`, and server environment values are not captured by
the tool; record them by hand as described above alongside each JSON file.
