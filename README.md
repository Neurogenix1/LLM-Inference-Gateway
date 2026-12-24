# LLM Inference Gateway

A Rust workspace that implements an OpenAI-compatible `/v1/chat/completions`
gateway for a single LLM inference backend. It pairs the gateway with a mock
backend (including a calibrated simulator), an open-loop load generator,
benchmark runners, a standalone Ollama probe, and an optional built-in live
dashboard (plain embedded HTML/JS, enabled with `DASHBOARD=1`).

## Highlights

- **Simulator benchmark (Stage 5a):** across 60 measurement runs, 1980 requests
  produced 1803 successes, 92 explicit rejections, and 85 failures. All failures
  occurred in `direct` and `slots-only`; the token-budget modes had zero
  KV/backend failures, at the cost of higher latency and `queue_wait_timeout`
  rejections.
- **Aging sweep (Stage 5a.2):** with an 80/20 small/large mix, pure skip-ahead
  (`SCHEDULER_AGING_MS=600000`) produced zero aged barriers and reduced
  small-class queue-timeout rejections and small-class p50 latency; 0-15 s
  thresholds behaved like FIFO. Starvation under a small-heavy workload was not
  tested.
- **Real-backend benchmark (Stage 5b):** 440 requests produced 428 successes, 12
  explicit rejections, and 0 failures; the gateway rejected all 3 oversize
  requests with 413 `context_exceeded` while direct mode silently truncated all
  3 (n=3 per mode). The token budget did not bind, and 238/428 successes had
  empty visible content.

Implemented with a coding agent; design decisions and review by the author.

## Problem

LLM serving backends have hard limits on concurrent streams, context length,
and KV-cache memory. Serving clients through a naive proxy or a slot-only queue
creates several failure modes:

- Requests whose prompt plus output reservation exceeds the backend context can
  be accepted and silently truncated instead of being rejected.
- Admitting more concurrent work than the backend can hold can exhaust the KV
  pool, producing backend errors or mid-stream aborts.
- A large request at the head of a strict FIFO queue can block smaller requests
  that would fit in the available capacity.
- Clients and operators need explicit, measurable outcomes for queue timeouts,
  invalid requests, context rejections, upstream errors, usage, and latency.

The gateway makes admission and rejection explicit using token reservations, a
configurable backend context cap, a bounded wait queue, and a scheduler with
skip-ahead and an aging barrier. The included benchmark tools measure the
trade-offs between these policies on a simulator and on a real Ollama server.

## Architecture

```mermaid
flowchart LR
    client["OpenAI-compatible client"]
    loadgen["loadgen<br/>open-loop Poisson benchmark client"]
    probe["tools/probe<br/>standalone Ollama research CLI"]
    operator["Operator browser<br/>(when DASHBOARD=1)"]

    subgraph gateway["gateway"]
        proxy["proxy<br/>buffer + validate request<br/>count tokens + context cap<br/>rewrite max_tokens<br/>stream or buffer response"]
        sched["limiter actor<br/>pure scheduler core<br/>slots + token budget<br/>skip-ahead + aging barrier"]
        obs["/metrics + /healthz"]
        dash["/dashboard<br/>embedded static live dashboard"]
    end

    mock["mock-backend<br/>fixed-delay mock or calibrated simulator"]
    real["real backend<br/>Ollama-compatible API"]

    client -->|"POST /v1/chat/completions"| proxy
    loadgen -->|"gateway mode"| proxy
    operator -->|"GET /dashboard + poll /metrics"| dash
    operator -->|"demo batch POST /v1/chat/completions"| proxy
    dash -->|"poll /metrics"| obs
    proxy -->|"acquire reservation / release"| sched
    proxy -->|"forward request + stream response"| mock
    proxy -->|"forward request + stream response"| real
    sched -->|"admission and outcome counters"| obs
    proxy -->|"request counters"| obs
    loadgen -.->|"direct mode"| mock
    loadgen -.->|"direct mode"| real
    probe -.->|"direct /v1/chat/completions"| real
    mock -.->|"/stats"| loadgen
```

Key components:

- **`gateway/`** — accepts and buffers requests up to `MAX_BODY_BYTES`, validates
  OpenAI message content, counts prompt tokens, applies `BACKEND_CONTEXT_TOKENS`
  and `TOKEN_BUDGET`, pins the forwarded `max_tokens`, acquires capacity from the
  scheduler, and forwards streaming or buffered responses while parsing usage
  and recording metrics. When `DASHBOARD=1` it also serves the embedded static
  `/dashboard` page; otherwise that route is absent (404).
- **`mock-backend/`** — a fault-injectable mock with a fixed-delay mode and a
  calibrated simulator enabled by `SIM_PARALLEL > 0`. The simulator models slots,
  prefill/decode timing, and a shared KV pool with no preemption.
- **`loadgen/`** — an open-loop Poisson workload generator with small, large,
  and oversize request classes. It records success, explicit rejection, failure,
  TTFT, total latency, usage, and empty visible content.
- **`bench/`** — PowerShell runners and summary generators for the simulator,
  aging sweep, and Ollama benchmark, plus `demo.ps1` to launch the simulator and
  dashboard-enabled gateway without Ollama.
- **`tools/probe/`** — a standalone Python CLI for measuring a real Ollama
  server's streaming, usage, concurrency, context, and compatibility behavior.
  It is not part of the gateway runtime. See
  [`tools/probe/README.md`](tools/probe/README.md).

## Key design decisions

- **Reserve before admitting.** A request's reservation is
  `prompt_tokens + output_cap`, where `output_cap` comes from the request's
  `max_tokens`/`max_completion_tokens` and is clamped to `MAX_OUTPUT_TOKENS`.
  The forwarded request always carries the same `max_tokens` cap that was
  reserved. Prompt counting includes message overhead, text content parts,
  tool-call names/arguments, and serialized `tools` definitions.
- **Make limits explicit.** `BACKEND_CONTEXT_TOKENS` rejects requests whose
  reservation exceeds the backend context with HTTP 413 `context_exceeded`.
  `TOKEN_BUDGET` rejects requests that can never fit the budget with HTTP 413
  `request_too_large`. Both checks happen before taking scheduler capacity.
  Invalid requests return 400 without consuming capacity.
- **Prefer exact tokenization for active limits.** When a token limit is active,
  startup requires `TOKENIZER_PATH` (a Hugging Face `tokenizer.json`) unless the
  operator explicitly opts into the approximate counter with
  `ALLOW_APPROX_TOKENIZER=1`. The approximate counter uses `ceil(chars / 4)`;
  real-backend findings measured it under-counting Persian by about 2.3x and
  code by about 1.5x. Counting runs in `spawn_blocking` so tokenization does not
  stall streaming on a Tokio worker thread.
- **Scheduler with bounded FIFO, skip-ahead, and aging barrier.** The pure
  scheduler core owns slots, the optional token budget, and a bounded wait
  queue. A waiter that cannot fit may be skipped so a later fitting waiter can
  use free capacity. Once a waiter has waited `SCHEDULER_AGING_MS`, it becomes
  a barrier so it cannot be starved indefinitely. `SCHEDULER_AGING_MS=0` gives
  strict FIFO behavior. A single limiter actor serializes state mutation;
  cancellation before admission and queue-wait timeouts do not record a slot
  outcome. Timeouts return HTTP 503 `queue_wait_timeout`.
- **Streaming and non-streaming paths.** Streaming requests inject
  `stream_options.include_usage=true` and use header/idle timeouts. Non-streaming
  requests receive one total deadline and a response-size cap. Both paths report
  usage and consistent scheduler outcomes.
- **Honest observability.** `/metrics` exposes gauges and counters for in-flight
  work, queueing, reservations, outcomes, rejections, timeouts, upstream errors,
  scheduler skip-ahead/barriers, and missing usage, plus the configured limits
  (`max_concurrent`, `max_queue`, `token_budget`, `backend_context_tokens`) so
  clients can draw usage bars. `/healthz` reports `503` when the scheduler actor
  is no longer alive.
- **Opt-in live dashboard without a build step.** `DASHBOARD=1` enables
  `GET /dashboard`, a single static HTML file embedded with `include_str!` and
  built with inline CSS/JS and an inline SVG chart (no JS framework, build step,
  or new crates). It polls `/metrics` once per second, shows slot/queue/token
  bars, outcome and rejection counters, scheduler counters, a 60-second
  `in_flight`/`queued` chart, and demo buttons that submit small, large, and
  oversize batches. It is off by default (404) because the demo buttons can send
  requests through the gateway.
- **Separate research tooling.** `tools/probe` stays outside the gateway so real
  backend measurements are independent of the system being evaluated.

## Repository layout

```text
Cargo.toml                 Cargo workspace: gateway, mock-backend, loadgen
gateway/                   OpenAI-compatible proxy, limiter, scheduler, metrics,
                           optional embedded dashboard (src/dashboard.html)
mock-backend/              fixed-delay mock and calibrated simulator
loadgen/                   open-loop benchmark client and summaries
bench/                     benchmark runners, demo.ps1 live launcher, summaries
docs/                      real-backend findings and recommended profile
tools/probe/               standalone Ollama probe CLI
NOTES.md                   detailed design, invariants, and recorded measurements
```

## How to run

### Prerequisites

- Rust toolchain with Cargo (workspace edition 2021)
- PowerShell 5.1 or later for the benchmark scripts
- Python 3.11+ and [uv](https://docs.astral.sh/uv/) for the optional probe tool
- Ollama with the configured model for the real-backend benchmark/probe

### Quick start

From the repository root, start the mock backend and gateway in separate
terminals:

```powershell
# Terminal 1: mock backend on http://127.0.0.1:9000
cargo run -p mock-backend

# Terminal 2: gateway on http://127.0.0.1:8080 -> http://127.0.0.1:9000
cargo run -p gateway
```

Send a request through the gateway:

```powershell
$body = @{
  model = "mock-model"
  messages = @(@{ role = "user"; content = "hello" })
} | ConvertTo-Json -Depth 5
Invoke-RestMethod -Uri http://127.0.0.1:8080/v1/chat/completions `
  -Method Post -ContentType "application/json" -Body $body
```

By default the gateway has `MAX_QUEUE=16`, `MAX_CONCURRENT=4`, and token
limiting disabled. To run the calibrated simulator instead of the fixed-delay
mock:

```powershell
$env:SIM_PARALLEL = "4"
$env:KV_POOL_TOKENS = "8192"
cargo run -p mock-backend
```

To enable token-aware admission on the gateway, configure a tokenizer (or
explicitly opt into the approximate counter for an experiment):

```powershell
$env:TOKEN_BUDGET = "8192"
$env:BACKEND_CONTEXT_TOKENS = "4096"
$env:TOKENIZER_PATH = "C:\path\to\tokenizer.json"
# Experiment only: $env:ALLOW_APPROX_TOKENIZER = "1"
cargo run -p gateway
```

### Live dashboard

`bench/demo.ps1` builds release binaries, starts the calibrated simulator mock
on a free loopback port, and starts the gateway with `DASHBOARD=1`, the
approximate tokenizer opt-in, and demo-friendly limits. No Ollama server or
tokenizer file is required. It prints the dashboard URL and keeps both services
running until Ctrl+C (or stops them after `-RunSeconds`):

```powershell
powershell -ExecutionPolicy Bypass -File bench/demo.ps1
```

Open the printed `http://127.0.0.1:<port>/dashboard` URL. The page polls
`GET /metrics` once per second and shows slot, queue, and token usage bars,
outcome/rejection counters, `skipped_ahead_total`/`aged_barrier_total`, and an
inline SVG chart of `in_flight` and `queued` over the last 60 seconds. Its demo
buttons send `10 small`, `3 large`, or `1 oversize` requests to
`POST /v1/chat/completions` and list each response status and error code. With
the script defaults (`MAX_CONCURRENT=2`, `MAX_QUEUE=3`, `TOKEN_BUDGET=4096`,
`BACKEND_CONTEXT_TOKENS=2048`), the oversize request returns `413
context_exceeded`, the small batch fills slots/queue and can return `429
queue_full`, and the large batch contends for slots and token budget. Pass
`-SkipBuild`, `-RunSeconds N`, `-MockPort`, or `-GatewayPort` as needed; logs
are written under the git-ignored `bench/results/raw/demo/`.

To run the dashboard manually, start the simulator mock in one terminal and
enable the gateway opt-in in another (`DASHBOARD` is off by default, and
`GET /dashboard` returns 404 unless its trimmed value is exactly `1`):

```powershell
# Terminal 1: calibrated simulator mock on port 9000
$env:SIM_PARALLEL = "4"
$env:KV_POOL_TOKENS = "8192"
cargo run -p mock-backend
```

```powershell
# Terminal 2: gateway on port 8080 with the dashboard enabled
$env:BACKEND_URL = "http://127.0.0.1:9000"
$env:DASHBOARD = "1"
$env:ALLOW_APPROX_TOKENIZER = "1"
$env:MAX_CONCURRENT = "2"
$env:MAX_QUEUE = "3"
$env:TOKEN_BUDGET = "4096"
$env:BACKEND_CONTEXT_TOKENS = "2048"
cargo run -p gateway
```

Then open `http://127.0.0.1:8080/dashboard`. The dashboard is a single embedded
HTML file (no JS framework or build step), and its 60-second chart history lives
only in the open browser tab. See [`NOTES.md`](NOTES.md) for all environment
variables, validation rules, and the real-backend recommended profile in
[`docs/real-backend-findings.md`](docs/real-backend-findings.md).

### Load generator

```powershell
cargo run -p loadgen -- `
  --url http://127.0.0.1:8080/v1/chat/completions `
  --rate 1 --duration 10 --seed 1 --out run1
```

Use `cargo run -p loadgen -- --help` for class mix, class prompt/max-token
overrides, timeout, and output options.

### Benchmarks

Simulator benchmark (writes raw artifacts under `bench/results/raw/`):

```powershell
powershell -ExecutionPolicy Bypass -File bench/run-sim.ps1
powershell -ExecutionPolicy Bypass -File bench/summarize-sim.ps1
```

Recorded aging sweep:

```powershell
powershell -ExecutionPolicy Bypass -File bench/run-sim.ps1 `
  -Modes direct,hybrid-aging-0,hybrid-aging-2000,hybrid-aging-15000,hybrid-aging-600000 `
  -Rates 0.4822,0.6268 -Duration 300 -ClientTimeout 180 `
  -QueueWaitTimeoutMs 60000 -Mix small=0.8,large=0.2
powershell -ExecutionPolicy Bypass -File bench/summarize-aging.ps1
```

Ollama benchmark. This expects an already-running Ollama server whose `ollama ps`
shows `qwen3:4b` at `100% GPU` with `CONTEXT 4096`; the runner never restarts or
reconfigures Ollama:

```powershell
ollama ps
powershell -ExecutionPolicy Bypass -File bench/run-ollama.ps1
powershell -ExecutionPolicy Bypass -File bench/summarize-ollama.ps1
```

### Ollama probe

```powershell
Set-Location tools\probe
uv sync
uv run probe --help
```

See [`tools/probe/README.md`](tools/probe/README.md) for individual experiments
and options.

### Validation

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Results

The results below are limited to the committed summaries:

- [`bench/results/SUMMARY-sim.md`](bench/results/SUMMARY-sim.md)
- [`bench/results/SUMMARY-aging.md`](bench/results/SUMMARY-aging.md)
- [`bench/results/SUMMARY-ollama.md`](bench/results/SUMMARY-ollama.md)

### Simulator benchmark (Stage 5a)

The simulator's decode-rate table comes from the Ollama probe E3 concurrency
runs on one machine (`qwen3:4b`): 1-2 stream rates come from Config B (context
4096, 2 parallel slots; 76.62 and 58.88 tok/s) and 3-4 stream rates come from
Config C (context 2048, 4 parallel slots; 39.48 and 38.44 tok/s). The benchmark
then ran with `SIM_PARALLEL=4`, `KV_POOL_TOKENS=8192`, that decode-rate table,
and `SIM_PREFILL_TPS=1500`, a rough figure from the uncached E4 probe runs
(about 1.4-1.8k tok/s). The mock reserves prompt KV at request start
and one additional token per generated token, and **does not preempt**: an
unaffordable prompt returns HTTP 500 `kv_pool_exhausted`, and mid-stream growth
failure aborts the stream.

The recorded run used 4 modes, 5 offered rates, 3 seeds, and 60 s per
measurement run (plus one calibration run). Calibration measured a direct-mode
capacity of 0.4822 successful requests/s; offered rates were 0.2411 to 0.8197
req/s (factors 0.5 to 1.7). The arrival mix was 80% small requests (200 prompt
tokens, `max_tokens=150`) and 20% large requests (2500 prompt tokens,
`max_tokens=800`).

Across the 60 measurement runs: 1980 requests, 1803 successes, 92 explicit
rejections, and 85 failures. The failures were 72 `kv_pool_exhausted` and 13
`stream_abort`; they occurred only in `direct` and `slots-only`. All 92 explicit
rejections were `queue_wait_timeout` in the two token-budget modes. The
token-budget modes (`hybrid-fifo`, `hybrid-aging`) had zero KV failures and zero
backend failures, at the cost of higher latency and queue-timeout rejections.

Selected outcomes by offered rate (percent of requests, mean across seeds):

| Mode | 0.50x success | 1.00x success | 1.70x success | 1.70x explicit reject |
| --- | --- | --- | --- | --- |
| `direct` | 91.57 | 94.10 | 89.43 | 0.00 |
| `slots-only` | 94.74 | 94.10 | 89.43 | 0.00 |
| `hybrid-fifo` | 100.00 | 96.15 | 81.94 | 18.06 |
| `hybrid-aging` | 100.00 | 96.15 | 79.24 | 20.76 |

At overload (1.70x the calibrated capacity), the token budget did not beat
direct mode on total success in every case: `direct` had 89.43% success while
`hybrid-fifo` had 81.94% and `hybrid-aging` had 79.24%. The trade-off also shows
in successful-request latency at 1.00x:

| Mode | Small total p50 (ms) | Large total p50 (ms) |
| --- | --- | --- |
| `direct` | 6037.0 | 25021.7 |
| `slots-only` | 6209.9 | 25492.3 |
| `hybrid-fifo` | 14265.5 | 33544.4 |
| `hybrid-aging` | 14328.7 | 33657.6 |

### Aging sweep (Stage 5a.2)

The aging sweep ran 5 modes (`direct`, `hybrid-aging-0`,
`hybrid-aging-2000`, `hybrid-aging-15000`, and `hybrid-aging-600000`) at 0.4822
and 0.6268 req/s, 3 seeds, 300 s per run, with the same calibrated mock and
80/20 small/large mix. Across 30 runs there were 5320 requests, 4651 successes,
565 explicit rejections (all `queue_wait_timeout`), and 104 failures in
`direct` mode (`kv_pool_exhausted=92`, `stream_abort=12`).

In this sweep, aging thresholds of 0 to 15 s behaved like FIFO: their small-class
success/reject counts and latency stayed close to the strict-FIFO baseline.
Only the 600000 ms setting — effectively pure skip-ahead, with zero aged
barriers observed and 284/220 skipped-ahead grants — produced a clear change,
reducing small-class queue-timeout rejections and small-class p50 latency.

Counts in the table are pooled across seeds; scheduler counters are sums across seeds.

| Mode | Skipped ahead at 0.4822 / 0.6268 req/s | Aged barriers at 0.4822 / 0.6268 | Small success / reject at 0.4822 | Small success / reject at 0.6268 |
| --- | --- | --- | --- | --- |
| `hybrid-aging-0` | 0 / 0 | 355 / 503 | 358 / 19 | 421 / 67 |
| `hybrid-aging-2000` | 0 / 0 | 338 / 484 | 361 / 16 | 419 / 69 |
| `hybrid-aging-15000` | 22 / 17 | 319 / 462 | 359 / 18 | 417 / 71 |
| `hybrid-aging-600000` | 284 / 220 | 0 / 0 | 377 / 0 | 459 / 29 |

Small-class total p50 latency was 53966.8 / 60846.9 ms for aging 0,
53997.0 / 60582.6 ms for 2000, 55116.4 / 60689.8 ms for 15000, and
12733.5 / 39220.6 ms for 600000 ms at 0.4822 / 0.6268 req/s respectively. The
sweep used an 80/20 small/large mix and did **not** test starvation under a
small-heavy workload.

### Real-backend benchmark: Ollama (Stage 5b)

The real-backend benchmark ran against one test machine's already-running Ollama
server (`qwen3:4b`, `100% GPU`, context 4096, not restarted or reconfigured).
It performed 18 measurement runs (2 modes × 3 rates × 3 seeds, 180 s per run)
at 0.0941, 0.1176, and 0.1528 req/s, with a mix of 76% small, 19% large, and 5%
oversize requests. The gateway used `MAX_CONCURRENT=2`, `BACKEND_PARALLEL=2`,
`BACKEND_CONTEXT_TOKENS=4096`, and `TOKEN_BUDGET=8192`.

Outcomes across all runs: 440 requests, 428 successes, 12 explicit rejections,
and 0 failures. Direct mode had 220 requests and 220 successes. Gateway mode had
220 requests, 208 successes, and 12 explicit rejections (3 `context_exceeded`
and 9 `queue_wait_timeout`).

Oversize requests (3 per mode, one at each offered rate using the same seeds):

| Mode | Oversize n | HTTP 200 success | Silent truncation | Explicit 413 |
| --- | --- | --- | --- | --- |
| `direct` | 3 | 3 | 3 (prompt_tokens 4095) | 0 |
| `gateway` | 3 | 0 | 0 | 3 (`context_exceeded`) |

Silent truncation is classified in the summary as an HTTP 200 success with
`usage.prompt_tokens < 4500` (90% of the 5000-word oversize prompt target). The
oversize sample is very small (n=3 per mode) and correlated across rates, so it
should not be generalized without larger samples. In this setup the token budget
did not bind; oversize requests were rejected by the per-request context cap.
With Ollama's static per-slot KV cache, the token budget adds no capacity beyond
the slot count and context cap.

Many successful responses had empty visible content: 238 of 428 successes
(55.61%) contained no non-empty `choices[].delta.content` chunk, while reasoning
deltas do not count as visible content. For this thinking model, the output cap
can be consumed by reasoning before visible content is produced (the model hit
`max_tokens`), so this benchmark is a load test, not a quality test. No latency
improvement is claimed from these runs, and the samples are small.

## Limitations

- **Single-machine, synthetic evidence.** Simulator and Ollama results come from
  one Windows machine with synthetic prompts, three seeds, and short runs. The
  committed summaries report facts and do not rank modes or establish causation.
- **Simulator is not a preempting server.** The mock fails requests
  (`kv_pool_exhausted` / stream abort) instead of preempting running work as
  vLLM-style servers may. Its decode table combines one machine's Config B probe
  (1-2 streams) and Config C probe (3-4 streams), and `SIM_PREFILL_TPS=1500` is a
  rough figure from the uncached E4 probe runs (about 1.4-1.8k tok/s). Prompt
  tokens in the simulator are whitespace-separated words.
- **Approximate counting is unsafe for active limits by default.** The
  approximate tokenizer under-counted Persian by about 2.3x and code by about
  1.5x on the measured backend. Startup therefore requires an exact tokenizer
  (or an explicit opt-in) whenever a token-based limit is active.
- **Aging sweep scope.** The sweep used a fixed 80/20 small/large mix and did
  not test small-heavy workloads or starvation. Pure skip-ahead improved small
  outcomes in the recorded sweep, but the aging barrier exists to prevent
  starvation and that behavior was not stress-tested with a small-heavy mix.
- **Real-backend scope.** The Ollama benchmark used one model, one machine, and
  a small oversize sample (n=3 per mode); many successful responses had empty
  visible content (thinking model reaching `max_tokens`), so it is a load test,
  not a quality test. The token budget did not bind there, and no latency
  improvement is claimed.
- **Gateway scope.** Message content arrays with non-text parts (for example
  `image_url`) are rejected rather than processed. Scheduling is for one backend
  and does not model per-tenant fairness, prefix-cache hits, or reservation-aware
  backfill.
- **Dashboard scope.** The live dashboard is now included as a small opt-in
  built-in UI, not a production console: it has no authentication,
  authorization, persistence, framework, or build step. `GET /dashboard` is
  served only when `DASHBOARD=1` (404 by default) because its demo buttons can
  send requests through the gateway. Its 60-second chart history is tab-local
  and resets on reload, and demo request rows are client-side only. The fixed
  demo sizes target the defaults in `bench/demo.ps1`; exact counts vary with
  timing and the browser's per-origin connection limit.

## Future work

- **Reservation-aware backfill** — schedule fitting work around larger
  in-flight/waiting reservations without weakening the anti-starvation barrier.
- **Per-tenant fairness** — isolate tenants so one workload cannot monopolize
  slots, token budget, or queue capacity.
- **Prefix-cache-aware scheduling** — account for reused prompt prefixes and
  backend KV-cache behavior when ordering and admitting requests.

## License

MIT. See [`LICENSE`](LICENSE).
