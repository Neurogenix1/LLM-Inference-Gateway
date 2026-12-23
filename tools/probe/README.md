# Ollama probe (Stage 4a.3 research tooling)

A small standalone CLI that measures a real Ollama server through its
OpenAI-compatible `POST /v1/chat/completions` endpoint. It is **not** part of the
gateway and sends all requests with `temperature: 0` and synthetic prompts
(repeated plain sentences, varied prose, or code snippets depending on the
experiment). Prompt targets are approximate; the backend's own
`usage.prompt_tokens` is always reported as the truth. Streaming timing is
reasoning-aware: reasoning deltas (`reasoning` or `reasoning_content`) and
content deltas are timed and counted separately.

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
  summary is printed to stdout. `.gitignore` ignores `results/*.json`, so raw
  JSON stays local while `results/SUMMARY-*.md` files can be committed.
- `--repeat` defaults to 3 for every command. Use `--repeat 1` for an expensive
  E5 run or for a clean cold E1 measurement.
- `--timeout` (seconds, default 180) is available for slow models; other
  command-specific flags are shown below.
- `--note TEXT` is stored in the JSON `environment.note` and printed at the top
  of the markdown summary.
- `--max-tokens N` is available on commands that generate text (`stream`,
  `concurrency`, `length`, `compat`) with default 1024 so thinking models can
  finish. `maxtokens` also accepts `--max-tokens` but defaults to 20 to keep
  E7's small-cap test. `usage` and `ctx` keep a fixed `max_tokens` of 1.
  `ctxb` accepts a comma-separated `--max-tokens` list (default 1024,2048) for
  the oversized prompt, plus `--baseline-tokens` and `--baseline-max-tokens`.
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

The JSON records raw `t_sent`, `t_headers`, `t_first_any_chunk`,
`t_first_reasoning_chunk`, `t_first_content_chunk`, `t_last_chunk`, and
`t_stream_end` values, plus reasoning/content chunk counts and the delta field
names seen. The table reports headers ms (`t_headers - t_sent`), TTFT
first-any-chunk (`t_first_any_chunk - t_sent`), TTFT content-chunk
(`t_first_content_chunk - t_sent`), reasoning vs content chunks, reasoning
chars, and decode tok/s from the backend's `completion_tokens`. Any delta field
name outside the known OpenAI/reasoning set is kept in `unknown_delta_fields`
(and listed under the table when present).

### E2 — `usage` (prompt token usage vs our count)

Builds 1-, 3-, and 6-message conversations, each message containing the same
text, and compares the backend's `usage.prompt_tokens` with our counts. The
approximate count is always computed using the gateway formula:
`ceil(chars / 4) + 4` per message. With `--tokenizer`, the exact tokenizer
count is also computed as `tokenizer_tokens(without special tokens) + 4` per
message, plus delta, delta per message, and `ratio = backend / approx` for both
counts.

`--lang` selects the message text: `en` (default) uses the repeated synthetic
English sentences; `fa` uses varied Persian prose with distinct sentences;
`code` uses a Python snippet repeated with varied identifiers. `fa` and `code`
are sized to the exact character length of the `en` text, so all three share
the same approximate count per message.

```powershell
uv run probe usage --model $model --out results/
uv run probe usage --model $model --lang fa --out results/
uv run probe usage --model $model --lang code --out results/

# Exact tokenizer counts (needs the optional extra)
$tokenizer = "C:\path\to\tokenizer.json"
uv run --extra tokenizers probe usage --model $model --tokenizer $tokenizer --out results/
```

If `tokenizers` is missing or the tokenizer file cannot be loaded, the JSON
records `tokenizer_error` and the run continues with the backend usage and
approximate counts.

### E3 — `concurrency` (aggregate tokens/s per level)

Sends N simultaneous streams per level (all released through a barrier),
repeated `--repeat` times. Each request records both TTFT flavors and
`decode tokens/s = completion_tokens / (t_last_chunk - first generated
token)`, where the first generated token is the earliest non-empty reasoning or
content delta; each level reports aggregate tokens/s as total completion tokens
divided by the concurrent window (first send to last chunk, averaged over
repeats). `--max-tokens` defaults to 1024.

`--vary-prompt` prepends a unique random token (`[vary-<hex>] `) to the start
of every request prompt (including each stream in a concurrent batch), so
concurrent or repeated prompts are true prefix-cache misses. Each request
records `vary_token`, and its `prompt_approx_tokens`/`sent_chars` include the
prefix.

```powershell
uv run probe concurrency --model $model --levels 1,2,3,4 --repeat 3 --out results/
uv run probe concurrency --model $model --levels 1,2 --repeat 3 --vary-prompt --out results/
```

Note the `ollama ps` output and `OLLAMA_NUM_PARALLEL` value: if the server runs
fewer parallel slots than the requested level, extra streams wait in Ollama's
queue rather than running simultaneously.

### E4 — `length` (prompt length scaling)

Streams prompts targeting several approximate lengths and reports backend
`usage.prompt_tokens` as the truth, headers/total timings, both TTFT flavors,
prompt tok/s (prompt_tokens divided by time from send to the first generated
reasoning/content token, falling back to first-any chunk), and decode tok/s.
`--max-tokens` defaults to 1024.

`--vary-prompt` prepends a unique random token (`[vary-<hex>] `) to the start
of every request prompt, so repeated prompts are true prefix-cache misses; each
request records `vary_token`, and `prompt_approx_tokens`/`sent_chars` include
the prefix.

```powershell
uv run probe length --model $model --sizes 100,500,1500,3000 --repeat 3 --out results/
uv run probe length --model $model --sizes 500,3000 --repeat 3 --vary-prompt --out results/
```

### E5 — `ctx` (calibrated prompt larger than the model's context)

Step 1 sends a calibration prompt of `--calibration-tokens` (default 1000)
approximate tokens made of varied prose (distinct sentences) with `max_tokens=1`
and computes `ratio = usage.prompt_tokens / approx_tokens`. Step 2 reads the
context size from `ollama ps` (`CONTEXT` column; `--context-size N` is an
optional override) and builds varied prompts whose calibrated real length is
1.25x and 1.6x the context: `approx_tokens = target_real / ratio`, where
`calibrated sent tokens = approx_tokens x ratio`.

Each repeat is classified using backend truth only: `error` (non-2xx or
transport failure), `truncated` (backend `usage.prompt_tokens <= context` while
calibrated sent length is > 1.1x context), `works` (backend `usage.prompt_tokens`
is >= 0.90x the calibrated sent length), or `other` if neither rule matches.
The report includes status, outcome, sent chars, calibrated sent tokens,
backend prompt tokens, backend/calibrated ratio, `finish_reason`,
`completion_tokens`, and any error body. `max_tokens=1`, `temperature=0`.

```powershell
ollama ps
uv run probe ctx --model $model --repeat 3 --out results/
ollama ps
```

### E5b — `ctxb` (larger max_tokens on the 1.25x-context prompt)

Uses the same calibration and `ollama ps` context read as E5, builds the same
calibrated 1.25x-context prompt once, and sends it for each `--max-tokens`
value (default `1024,2048`) with `--repeat` repeats. Each row reports backend
`usage.prompt_tokens`, `completion_tokens`, `finish_reason`, the difference
`context - prompt_tokens`, and a `cut` label: `ctx-1` when backend
`prompt_tokens == context - 1`, `ctx-max_tokens` when it equals
`context - max_tokens`, `not cut` when it is at least 0.90x the calibrated sent
length, or `other`/`error`/`unknown`.

It also sends one baseline request with a calibrated prompt targeting
`--baseline-tokens` (default 6000) real tokens and `--baseline-max-tokens`
(default 1024). All requests are non-streaming with `temperature=0`.

```powershell
uv run probe ctxb --model $model --repeat 3 --out results/
```

### E6 — `compat` (three compatibility probes)

Runs three requests and reports status and a short body excerpt for each:
(a) `stream: false`; (b) `stream: true` with `stream_options`
(`include_usage: true`); (c) a conversation with an assistant message whose
`content` is null and that carries `tool_calls`, followed by a `tool` message
(with a matching tool definition in the request). `--max-tokens` defaults to
1024.

```powershell
uv run probe compat --model $model --repeat 3 --out results/
```

### E7 — `maxtokens` (long answer with a small max_tokens cap)

Asks for a long, multi-paragraph answer while requesting `max_tokens` (default
20; override with `--max-tokens N`), then reports the backend's
`usage.completion_tokens` (plus `finish_reason` and whether it stayed within the
cap). For thinking models it also reports `content_chars`, `reasoning_chars`,
and `content_empty_while_reasoning` (content was empty while reasoning was
non-empty).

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
    "timestamp": "2026-12-20T12:00:00Z",
    "note": "...",
    "max_tokens": 1024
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
- `t_first_any_chunk`: first parsed SSE JSON chunk (may only carry role
  metadata). `t_first_chunk` is kept as an alias.
- `t_first_reasoning_chunk`: first SSE delta with non-empty `reasoning` or
  `reasoning_content`.
- `t_first_content_chunk`: first SSE delta with non-empty content.
- `t_first_generated_chunk`: earliest of `t_first_reasoning_chunk` and
  `t_first_content_chunk`; the first generated token.
- `t_last_chunk`: the last parsed SSE JSON chunk (content, finish, or usage).
- `t_stream_end`: after the stream iteration ends (EOF, `[DONE]`, or error).
- `chunk_count`: number of parsed JSON SSE chunks (`[DONE]` is not counted).
- `reasoning_chunks` / `content_chunks`: chunks carrying non-empty reasoning /
  content deltas.
- `delta_fields_seen`, `unknown_delta_fields`, `reasoning_fields_seen`: delta
  key names observed, keys outside the known set, and which reasoning key
  (`reasoning` or `reasoning_content`) carried text.
- `ttft_first_any_ms = t_first_any_chunk - t_sent`.
- `ttft_content_ms = t_first_content_chunk - t_sent` (legacy `ttft_ms` is kept
  as an alias for this value). For non-streaming requests there is no
  first-token observation, only `elapsed_ms`.
- `decode_tokens_per_s = completion_tokens / (t_last_chunk - t_first_generated_chunk)`
  using the backend's `usage.completion_tokens`, which includes reasoning
  tokens.
- `prompt_tokens_per_s = prompt_tokens / (t_first_generated_chunk - t_sent)`,
  falling back to the first-any chunk if no generated token was observed.
- E3 aggregate tokens/s: sum of `completion_tokens` across the batch divided by
  the concurrent window (minimum `t_sent` to maximum `t_last_chunk`, falling
  back to wall time if timings are missing).
- Non-streaming `post_chat` also extracts `reasoning` / `reasoning_content`
  from `choices[0].message` (`reasoning_chars`, `reasoning_excerpt`,
  `reasoning_field`) and records message field names seen.

`ollama list`, `ollama ps`, and server environment values are not captured by
the tool (E5 reads `ollama ps` for the context size and records the raw output
in its JSON); record them by hand as described above alongside each JSON file.
