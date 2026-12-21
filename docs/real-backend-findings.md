# Real-backend findings — measured on one machine

These observations come from one test machine only: Windows, Ollama 0.30.8,
`qwen3:4b` (Qwen3-4B-Thinking-2507), 100% GPU, with an 8192-token backend
context and one parallel slot unless noted. They are local measurements, not
general benchmarks, and are the basis for the recommended profile below.
Raw probe output is under `tools/probe/results/` (left untouched by the
gateway work).

| Observation | Measured value (this machine) | Implication for the gateway |
| --- | --- | --- |
| Approximate prompt count, English (347 chars/message, 1/3/6 messages) | Backend `prompt_tokens`: 78 / 224 / 443; `ApproxCounter`: 91 / 273 / 546 (backend ≈ 0.81–0.86× approx) | Approx over-counts this English sample; this does not protect against under-counting other languages or code. |
| Approximate prompt count, Persian | Backend `prompt_tokens`: 216 / 638 / 1272; `ApproxCounter`: 91 / 273 / 546 (backend ≈ 2.33–2.37× approx) | Approx under-counts Persian by about 2.3×; limits based on it can admit prompts well over the real context. |
| Approximate prompt count, code | Backend `prompt_tokens`: 144 / 422 / 840; `ApproxCounter`: 91 / 273 / 546 (backend ≈ 1.54–1.58× approx) | Approx under-counts code by about 1.5×. |
| Context overflow (1.25× and 1.60× calibrated context) | Backend returned HTTP 200 with `prompt_tokens: 8191`, `completion_tokens: 1`, `finish_reason: length`, `content: ""`, `reasoning: "Okay"`; no HTTP error | Overflow is silent and looks like a successful completion. Reject over-context requests before admission with `BACKEND_CONTEXT_TOKENS`. |
| Small output cap (`max_tokens: 20`) | `completion_tokens: 20`, `finish_reason: length`, 94 reasoning chars, 0 visible content chars | Reasoning spends the cap before visible output. Default output cap raised to 1024 (max 2048); at `max_tokens: 1024` runs produced visible content. |
| Parallel slots (second run: `llama-server -c 8192 -np 2`, `ollama ps` reported 4096 per slot) | Level 1: 73.79 aggregate tok/s, 76.62 per-request decode tok/s, 335.5 ms mean TTFT first-any. Level 2: 105.44 aggregate tok/s, 58.88 per-request decode tok/s, 574.1 ms mean TTFT first-any | Two slots gave +43% aggregate throughput but slower per-request decode and higher latency. Keep gateway concurrency at 1 unless backend parallelism is deliberate. |

The `-np 2` run also showed that backend KV/context is statically reserved per
slot: `-c 8192 -np 2` exposed 4096 context per slot. Under that layout a shared
token budget does not create capacity beyond the slot count and per-request
context cap; it only models a shared pool the backend does not have.

## Recommended profile

```text
MAX_CONCURRENT=1
BACKEND_PARALLEL=1
BACKEND_CONTEXT_TOKENS=8192
TOKEN_BUDGET=8192
DEFAULT_MAX_OUTPUT_TOKENS=1024
# MAX_OUTPUT_TOKENS defaults to 2048
# Prefer an exact tokenizer for any active limit:
TOKENIZER_PATH=/path/to/tokenizer.json
# Or, for an experiment with ApproxCounter only:
# ALLOW_APPROX_TOKENIZER=1
```

`BACKEND_CONTEXT_TOKENS` and `TOKEN_BUDGET` are equal, which startup permits;
the context cap is checked first and rejects over-context requests even if
token limiting is disabled. With `MAX_CONCURRENT=1` and `BACKEND_PARALLEL=1`,
the gateway does not create a backend queue, and with static per-slot KV the
token budget does not bind beyond the slot count plus the context cap.
`DEFAULT_MAX_OUTPUT_TOKENS=1024` avoids reasoning-only empty responses, while
`MAX_OUTPUT_TOKENS=2048` lets clients explicitly request longer outputs.
