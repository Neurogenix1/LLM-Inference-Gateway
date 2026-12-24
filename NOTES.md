# Stage 1.5 + Stage 2 + Stage 2.5 + Stage 3 + Stage 3.5 + Stage 4b + Stage 5a + Stage 5a.2 + Stage 5b + Stage 7 — LLM Inference Gateway notes

## Structure

```
Cargo.toml                      virtual workspace (gateway, mock-backend, loadgen)
gateway/
  src/config.rs                 env parsing and validation, tokenizer policy
  src/tokens.rs                 TokenCounter, ApproxCounter, HfTokenCounter
  src/scheduler.rs              pure scheduler core (no async/locking): wait queue,
                                skip-ahead + aging barrier, clamped release, capacity,
                                work-conserving, and barrier invariants
  src/limiter.rs                single scheduler actor over unbounded mpsc, Grant,
                                SlotPermit, CancelGuard, wait timeout, liveness and
                                actor-exit/panic error logging
  src/metrics.rs                atomic counters/gauges, SlotOutcome, queue timeout and
                                scheduler metrics, context rejections, configured
                                limits, JSON snapshot
  src/proxy.rs                  body buffering/validation, OpenAI message handling
                                (tool_calls, content arrays), token counting incl.
                                tools, backend context cap, max_tokens rewriting,
                                forwarding, streaming header/idle timeouts, buffered
                                non-streaming total deadline/response cap, usage
                                parsing, upstream status classification, errors
  src/lib.rs                    AppState, router, serve(), honest /healthz,
                                conditional GET /dashboard
  src/dashboard.html            Stage 7 static live dashboard (dependency-free
                                HTML/CSS/JS embedded with include_str!)
  src/main.rs                   gateway binary
  tests/acceptance.rs           integration tests against the real routers
mock-backend/
  src/config.rs                 env defaults and validation (sim_* and KV_POOL_TOKENS)
  src/stats.rs                  current / max-observed concurrency tracking plus
                                shared KV pool accounting (kv_used, kv_peak,
                                kv_failures) and RAII leases
  src/sim.rs                    calibrated simulator: FIFO slot semaphore, prompt
                                prefill delay, active-stream decode rate table,
                                shared KV growth, no-preemption rejection
  src/stream.rs                 SSE completion stream, usage chunk, stall fault
                                injection, calibrated streaming/non-streaming bodies
  src/lib.rs                    router, handlers, streaming and non-streaming JSON
                                completions, header delay, status_code fault, prompt
                                word count, kv_pool_exhausted response, serve()
  src/main.rs                   mock-backend binary
loadgen/
  src/cli.rs                    flag parsing (incl. class prompt/max-token overrides),
                                output path resolution, usage text
  src/workload.rs               seeded SplitMix64 PRNG, Poisson arrival schedule,
                                three-class mix (small/large/oversize), per-class
                                prompt/max-token limits, unique tags
  src/runner.rs                 per-request HTTP/SSE execution, timeouts, outcomes,
                                usage/TTFT/saw_content extraction, error codes
  src/summary.rs                nearest-rank percentiles, per-class outcome/error/
                                goodput summary, raw JSON + markdown writers
  src/main.rs                   loadgen binary (open-loop arrivals, task join)
bench/
  run-sim.ps1                   Stage 5a/5a.2 benchmark runner: calibration, rate
                                ladder, aging sweep modes, fresh mock/gateway per
                                run, artifacts
  summarize-sim.ps1             builds bench/results/SUMMARY-sim.md from raw runs
  summarize-aging.ps1           builds bench/results/SUMMARY-aging.md from Stage
                                5a.2 aging sweep runs
  run-ollama.ps1                Stage 5b real-backend runner (Ollama): verifies
                                ollama ps, direct/gateway modes, fresh gateway per
                                run, artifacts; never restarts/reconfigures Ollama
  summarize-ollama.ps1          builds bench/results/SUMMARY-ollama.md from raw
                                Stage 5b runs (empty content, oversize outcomes)
  demo.ps1                      Stage 7 simulator + DASHBOARD=1 gateway launcher
                                (free ports, logs, clean shutdown; no Ollama)
  results/SUMMARY-sim.md        committed Stage 5a simulator benchmark summary
  results/SUMMARY-aging.md      committed Stage 5a.2 aging sweep summary
  results/SUMMARY-ollama.md     committed Stage 5b Ollama benchmark summary
  results/raw/                  raw benchmark artifacts (git-ignored)
docs/
  real-backend-findings.md      measurements from one real-backend machine and the
                                recommended profile derived from them
tools/probe/
  results/SUMMARY-config-A2.md  committed Stage 4a.2 probe summary (includes
                                uncached E4 vary-prompt runs used as rough
                                prefill basis)
  results/SUMMARY-config-B.md   committed Config B (qwen3:4b, ctx 4096, np 2)
                                probe summary: decode rates for 1-2 streams
  results/SUMMARY-config-C.md   committed Config C (qwen3:4b, ctx 2048, np 4)
                                probe summary: decode rates for 3-4 streams
```

## Running

```powershell
cargo run -p mock-backend
cargo run -p gateway
cargo run -p loadgen -- --url http://127.0.0.1:9000/v1/chat/completions `
  --rate 1 --duration 10 --seed 1 --out run1
cargo test --workspace
powershell -ExecutionPolicy Bypass -File bench/demo.ps1
powershell -ExecutionPolicy Bypass -File bench/run-sim.ps1
powershell -ExecutionPolicy Bypass -File bench/summarize-sim.ps1
powershell -ExecutionPolicy Bypass -File bench/run-sim.ps1 -Modes hybrid-aging-0,hybrid-aging-2000,hybrid-aging-15000,hybrid-aging-600000 -Rates 0.4822,0.6268
powershell -ExecutionPolicy Bypass -File bench/summarize-aging.ps1
powershell -ExecutionPolicy Bypass -File bench/run-ollama.ps1
powershell -ExecutionPolicy Bypass -File bench/summarize-ollama.ps1
```

`run-ollama.ps1` targets an already-running Ollama server with the requested
model loaded at 100% GPU and context 4096; it never restarts or reconfigures
Ollama.

Gateway env vars (defaults): `MAX_CONCURRENT=4`, `MAX_QUEUE=16`,
`BACKEND_URL=http://127.0.0.1:9000`, `PORT=8080`, `HEADER_TIMEOUT_MS=30000`,
`IDLE_TIMEOUT_MS=15000`, `QUEUE_WAIT_TIMEOUT_MS=10000`, `SCHEDULER_AGING_MS=2000`,
`TOKEN_BUDGET=0`, `BACKEND_CONTEXT_TOKENS=0`, `BACKEND_PARALLEL` (optional,
unset), `ALLOW_APPROX_TOKENIZER` (unset; only `1` opts in), `DASHBOARD` (unset;
only `1` enables the optional live dashboard),
`DEFAULT_MAX_OUTPUT_TOKENS=1024`, `MAX_OUTPUT_TOKENS=2048`,
`MAX_BODY_BYTES=1048576`, `NONSTREAM_TIMEOUT_MS=180000`,
`MAX_RESPONSE_BYTES=8388608`, `TOKENIZER_PATH` (optional, unset),
`PER_MESSAGE_OVERHEAD=4`.

Validation at startup:

- Timeout values (`HEADER_TIMEOUT_MS`, `IDLE_TIMEOUT_MS`,
  `QUEUE_WAIT_TIMEOUT_MS`, `NONSTREAM_TIMEOUT_MS`) must be integers of at
  least 1 ms; `0` is rejected because it would abort every request immediately.
- `SCHEDULER_AGING_MS` must be an integer >= 0 (`0` is valid and means strict
  FIFO; negative or non-integer values are rejected).
- `TOKEN_BUDGET` must be an integer from 0 to `u32::MAX` (further capped by
  `MAX_CAPACITY = usize::MAX >> 3` on smaller platforms). `0` (the default)
  disables token limiting (slot-only mode). `MAX_CONCURRENT` and `MAX_QUEUE`
  are positive/zero counts capped at `MAX_CAPACITY`, rejecting absurd values
  such as `usize::MAX`.
- `BACKEND_CONTEXT_TOKENS` must be an integer >= 0; `0` disables the cap.
  When it is > 0 and `TOKEN_BUDGET` is also > 0, it must not exceed
  `TOKEN_BUDGET` (otherwise startup fails: a context cap above the token
  budget can never bind). It is valid with `TOKEN_BUDGET=0`.
- `BACKEND_PARALLEL`, when set, must be an integer >= 1 and at least
  `MAX_CONCURRENT`; a larger `MAX_CONCURRENT` fails startup because the
  gateway would admit more concurrent requests than the backend can run,
  turning header timeouts into backend-queue wait measurements.
- `DEFAULT_MAX_OUTPUT_TOKENS` and `MAX_OUTPUT_TOKENS` must be at least 1. The
  default (`1024`) may be configured above the cap (`2048`); it is clamped per
  request. WHY these defaults: reasoning models spend output tokens on internal
  reasoning before producing visible content, so small caps such as 256 can
  produce empty content.
- `MAX_BODY_BYTES` and `MAX_RESPONSE_BYTES` must be at least 1.
  `PER_MESSAGE_OVERHEAD` may be 0.
- `TOKENIZER_PATH` is trimmed; an empty value is treated as unset. When set,
  the tokenizer file is loaded at router startup and an invalid/unreadable file
  fails startup. When unset and either token limit is active (`TOKEN_BUDGET > 0`
  or `BACKEND_CONTEXT_TOKENS > 0`), startup is refused unless
  `ALLOW_APPROX_TOKENIZER=1` (exactly `1` after trimming) explicitly opts into
  `ApproxCounter`, which then logs at error level that it under-counts
  non-English text (Persian ~2.3x, code ~1.5x). When both limits are 0, an
  unset `TOKENIZER_PATH` keeps the previous warning and uses `ApproxCounter`.
  The policy is enforced both in `Config::from_lookup` and in `build_state`
  (defense in depth for directly constructed `Config` values).
- `DASHBOARD` enables `GET /dashboard` only when its trimmed value is exactly
  `1`; every other value leaves it disabled (default). The dashboard is opt-in
  because its demo buttons can send requests through the gateway; when disabled
  the route is not registered and returns 404.

Mock-backend env vars (defaults): `PORT=9000`, `TOKEN_DELAY_MS=50`,
`TOKEN_COUNT=5`, `SIM_PARALLEL=0`, `SIM_DECODE_TPS=76.6,58.9,39.48,38.44`,
`SIM_PREFILL_TPS=1500`, `KV_POOL_TOKENS=0`. A request can override
`token_delay_ms`/`token_count` (or `max_tokens`) in the original fixed-delay
mode; calibrated simulation mode is described under Stage 5a below and is off
by default. Fault-injection fields:

- `stream` — absent, null, false, or any value other than JSON `true` selects
  a single non-streaming JSON completion instead of SSE. The mock's typed
  request parser accepts absent/null/boolean values (non-boolean values are
  rejected by its JSON extractor). The non-streaming body is
  `chat.completion` JSON with `choices[0].message.content` made of the same
  `tok{i} ` pieces and `usage: {prompt_tokens, completion_tokens}`;
  `completion_tokens` is `token_count`.
- `header_delay_ms` — wait this long after reading the request, before sending
  response headers (both streaming and non-streaming). The mock's concurrency
  guard is held during the delay and is released if the caller cancels the
  request.
- `stall_after_tokens` — emit this many tokens, then stop producing data while
  keeping the connection open (no more chunks, no finish chunk, no usage chunk,
  no `[DONE]`, and for non-streaming never yields the JSON body). For
  non-streaming, token delays run inside the response body stream, so headers
  can arrive well before the body completes; the concurrency guard stays held
  until the caller drops the connection/response body.
- `status_code` — return this HTTP status code instead of 200 for either the
  streaming SSE body (tokens, finish chunk, usage chunk, `[DONE]`) or the
  non-streaming JSON body. The normal body is still returned unchanged.
  Invalid codes fall back to 200.

For streaming, each token is an OpenAI-style `chat.completion.chunk`
containing `tok{i} `, followed by a finish chunk, a final usage chunk
(`choices: []`, `usage: {prompt_tokens, completion_tokens}`), and
`data: [DONE]`. `prompt_tokens` is the number of whitespace-separated words
across all message contents; `completion_tokens` is the number of tokens
actually emitted. The gateway always rewrites
`stream_options.include_usage = true` only on streaming requests (the mock emits
the streaming usage chunk unconditionally).

Endpoints:

- `POST /v1/chat/completions` — buffered/validated request, streamed passthrough.
- `GET /healthz` — honest scheduler liveness: `200 {"status":"ok"}` while the
  limiter actor can receive commands; `503
  {"status":"unavailable","reason":"scheduler_stopped"}` once the actor has
  stopped or panicked.
- `GET /metrics` — JSON snapshot with the fields listed under Metrics below.
- `GET /dashboard` — optional static live dashboard, served only when
  `DASHBOARD=1` (404 otherwise); no API requests are required to load it beyond
  the embedded HTML, and its script polls `/metrics` once per second.
- Mock `GET /stats` — `{"current":0,"max_observed":0,"kv_used":0,"kv_peak":0,"kv_failures":0}`
  (`current`/`max_observed` are live and high-water active requests; the KV
  fields are described under Stage 5a).

## Recommended profile (measured single-backend setup)

For the machine measured in `docs/real-backend-findings.md` (one backend with an
8192-token context and static per-slot KV cache), use:

```text
MAX_CONCURRENT=1
BACKEND_PARALLEL=1
BACKEND_CONTEXT_TOKENS=8192
TOKEN_BUDGET=8192
DEFAULT_MAX_OUTPUT_TOKENS=1024
# MAX_OUTPUT_TOKENS default 2048
TOKENIZER_PATH=/path/to/tokenizer.json   # required for active limits unless opting in
# ALLOW_APPROX_TOKENIZER=1               # explicit experiment opt-in only
```

`BACKEND_CONTEXT_TOKENS` and `TOKEN_BUDGET` are equal (allowed; the context cap
is checked first). With static per-slot KV, backend capacity is fixed per slot
(`-c 8192 -np 2` exposed 4096 context per slot on the measured machine), so the
token budget does not bind beyond the slot count and context cap. Keeping
`MAX_CONCURRENT=1` on a one-slot backend avoids turning gateway header timeouts
into backend queue wait. `DEFAULT_MAX_OUTPUT_TOKENS=1024` leaves room for
reasoning before visible content, and `MAX_OUTPUT_TOKENS=2048` allows explicit
longer requests. An exact tokenizer keeps admission counts trustworthy;
`ApproxCounter` under-counts Persian by about 2.3x and code by about 1.5x.

## Token counting

- `TokenCounter::count(&self, text: &str) -> usize` is the shared trait
  (`Send + Sync`). `HfTokenCounter` wraps a Hugging Face `tokenizers` crate
  tokenizer loaded from `TOKENIZER_PATH` (crate 0.21 with
  `default-features = false, features = ["fancy-regex"]`: pure Rust, no Onig C
  dependency or progress bar). It encodes with `add_special_tokens = false`
  because message overhead is added explicitly; if encoding returns an error it
  logs a warning and falls back to the approximate count.
- `ApproxCounter` is `ceil(chars / 4)` (Unicode characters, not UTF-8 bytes)
  and is used when `TOKENIZER_PATH` is unset.
- Prompt tokens = `PER_MESSAGE_OVERHEAD * message_count` plus the token count
  of every prompt string, each counted separately:
  - string message `content`;
  - each content-array part with `type: "text"` (its `text` string);
  - each tool call's `function.name` and `function.arguments` string.
  A message with `tool_calls` may have `content: null` or omit `content`
  entirely: it is accepted as empty text (the per-message overhead still
  applies) and its tool-call strings are counted. Other messages still require
  string or array content. Content arrays with any non-`text` part (for
  example `image_url`) are rejected with 400 `invalid_request` and a clear
  message rather than silently under-counted. All of these strings, plus the
  optional `tools` JSON below, are counted in the same `spawn_blocking` task.
- If the request has a `tools` array, the token count of its compact JSON
  serialization (`serde_json::to_string`) is added to `prompt_tokens` with no
  per-message overhead. Non-array `tools` values are ignored for counting and
  forwarded unchanged. Serialization and counting run inside the same
  `spawn_blocking` task as message counting.
- Counting runs inside `tokio::task::spawn_blocking`. WHY: tokenization is
  CPU-bound (normalization + regex pre-tokenization over the whole prompt), so
  running it inline on a Tokio worker thread would stall other requests'
  streams while counting.

## Request handling and capacity order

- The request body is buffered incrementally up to `MAX_BODY_BYTES` (default
  1 MiB) before any permit is taken. Exceeding the limit returns 413 JSON with
  `error.type = "invalid_request_error"`, `error.code = "body_too_large"`.
  Invalid JSON, a non-object body, missing/non-array `messages`, a message
  whose content is neither a string nor an array (except tool-call messages
  with `tool_calls` and `content: null`/missing), an unsupported content part
  type (such as `image_url`), a malformed tool-call entry, or an invalid
  `max_tokens` / `max_completion_tokens` returns 400 JSON with
  `error.code = "invalid_request"`. Both output-limit fields must be positive
  integers when present and non-null; `null` is treated as absent. These 400s
  take no permits and do not touch `oversize_rejected_total`.
- `output_cap = max_tokens` if present (and non-null), else
  `max_completion_tokens` if present (and non-null), else
  `DEFAULT_MAX_OUTPUT_TOKENS`, always clamped to `MAX_OUTPUT_TOKENS`.
  `max_tokens` wins if both fields are present; both present fields are still
  validated. Values above the cap are clamped.
- `reservation = prompt_tokens + output_cap`, where `prompt_tokens` includes
  tool-definition tokens when `tools` is an array.
- If `BACKEND_CONTEXT_TOKENS > 0` and `reservation > BACKEND_CONTEXT_TOKENS`,
  the gateway returns 413 JSON `error.code = "context_exceeded"` and increments
  `context_rejected_total` BEFORE submitting to the scheduler or taking any
  capacity. This runs even when `TOKEN_BUDGET=0`. WHY: the context cap is a
  physical per-request limit; admitting such a request can only fail at the
  backend, and counting it separately from `oversize_rejected_total` keeps
  token-budget rejections distinguishable. When both limits are configured the
  context cap is the tighter per-request limit, so it is checked first and a
  context rejection does not increment `oversize_rejected_total`.
- If `TOKEN_BUDGET > 0` and `reservation > TOKEN_BUDGET`, the gateway returns
  413 JSON `error.code = "request_too_large"` and increments
  `oversize_rejected_total` BEFORE submitting to the scheduler or taking any
  capacity. WHY: such a reservation can never fit the whole token budget, so
  admitting or queueing it would only waste a queue spot or wait until timeout.
- **Limiter invariant (defense in depth):** `acquire_with_reservation` also
  checks `token_budget > 0 && reservation > token_budget` first and returns
  `LimiterError::TooLarge` immediately (before queue-full or any wait), and the
  pure scheduler core checks it first in `submit`. WHY: a caller bug that
  bypassed the proxy pre-check would otherwise leave the request waiting for
  tokens that can never exist. The proxy keeps its pre-check and also maps
  `LimiterError::TooLarge` to the same 413 `request_too_large`, incrementing
  `oversize_rejected_total` exactly once for that request.
- Forwarded JSON always has `max_tokens = output_cap` inserted, even when the
  client sent no limit, and `max_completion_tokens` is removed. WHY: the
  reservation is computed from `output_cap`; a reservation the backend can
  exceed protects nothing. `stream` is treated as true only when it is JSON
  `true`. For streaming requests (`stream: true`),
  `stream_options.include_usage = true` is set (preserving other
  `stream_options` keys; a non-object value is replaced). Non-streaming
  requests (absent/null/non-`true` `stream`) do NOT get `stream_options`.
  All other request fields, including `stream` as sent and `tools`, are
  forwarded unchanged.
- **Admission through the scheduler:** requests call
  `acquire_with_reservation(reservation)` (or `acquire()` with reservation 0).
  The limiter submits to the single scheduler actor and waits for a grant; no
  slot or token capacity is held while waiting in the queue. `SlotPermit`
  (which marks the request admitted/in-flight and records its outcome) is
  created only once the actor grants capacity.
- **Admitted-only accounting:** `in_flight` means admitted/running. A request
  that leaves before admission (client disconnect or queue wait timeout) is
  cancelled out of the wait queue (or, if a grant raced the cancellation, its
  `Grant` is dropped) and records NO slot outcome; `in_flight` and the four
  outcome counters are unchanged. `queued` counts requests waiting for
  admission in the scheduler's bounded wait queue. Every admitted `SlotPermit`
  release records exactly one of the four outcomes, preserving the partition
  invariant for admitted requests.
- **Queue wait timeout:** `QUEUE_WAIT_TIMEOUT_MS` (default 10000, min 1) bounds
  the whole wait for a grant inside the limiter. On expiry the waiter future is
  dropped, `CancelGuard` sends `Cancel{id}` to the actor (removing the queued
  waiter and decrementing `queued`), and `LimiterError::WaitTimeout` is
  returned. If the actor granted just as the timeout fired, dropping the reply
  receiver drops the `Grant`, whose `Drop` sends `Release` to return the
  capacity. No `SlotPermit` exists, so no slot outcome is recorded;
  `queue_timeout_total` increments (not `rejected_total`). The proxy returns
  503 JSON with `error.type = "timeout_error"`, `error.code =
  "queue_wait_timeout"`, and `Retry-After: 1`.
- **`MAX_QUEUE=0`:** the scheduler admits immediately when the request fits
  (and no aged barrier blocks it); otherwise `submit` returns `QueueFull`
  because `waiting.len() < 0` is false. There is no wait, so
  `QUEUE_WAIT_TIMEOUT_MS` is not used; the request gets 429 `queue_full`
  (reusing the queue-full code for "no waiting allowed"). `TooLarge` is still
  checked first and wins over `QueueFull`. This works the same for slot-only
  and token-limited modes.
- **`TOKEN_BUDGET` unset or 0 (slot-only mode):** the scheduler normalizes
  every reservation to 0, so `fits` depends only on slots; requests are never
  rejected or made to wait for tokens, `tokens_reserved` and
  `tokens_available` stay 0, and capacity/outcome behavior matches Stage 1.5.
  Request buffering/validation, token counting (including tools), `max_tokens`
  rewriting, usage injection/parsing, and estimation/waste metrics still run in
  slot-only mode so benchmarks can compare them.
- **Head-of-line blocking is fixed by skip-ahead + aging:** a large waiter that
  does not fit no longer blocks smaller waiters that fit, as long as it has not
  aged; once it ages past `SCHEDULER_AGING_MS` it becomes a barrier so it
  cannot starve. With `SCHEDULER_AGING_MS=0` every unfit waiter is immediately
  a barrier, reproducing the Stage 2.5 strict-FIFO ordering.

## Scheduler (Stage 3)

- **Pure core (`scheduler.rs`):** `SchedulerState` has no async, no locking,
  and no clock reads; every mutation happens in the limiter actor task and
  `now: Instant` is passed in. State: `total_slots`, `free_slots`,
  `token_budget`, `free_tokens`, `max_queue`, `aging`, and
  `waiting: VecDeque<Waiter{id, reservation, enqueued_at, barrier_counted}>`,
  plus cumulative `skipped_ahead_total` and `aged_barrier_total` counters.
  A token budget of 0 means tokens are unlimited and every reservation is
  normalized to 0. `fits(reservation)` is
  `free_slots >= 1 && free_tokens >= reservation` (after normalization).
- **`submit(id, reservation, now)`:** `TooLarge` if `token_budget > 0 &&
  reservation > token_budget` (checked first, wins over everything); otherwise
  admit immediately if `fits(reservation)` and no aged unfit waiter blocks it;
  otherwise enqueue if `waiting.len() < max_queue`, else `QueueFull`. Immediate
  admission while others wait counts as one skipped-ahead grant. `max_queue = 0`
  falls out naturally from `waiting.len() < max_queue`.
- **`release(reservation) -> bool` double-release guard:** keeps debug
  assertions on the capacity invariant at entry, and in ALL builds clamps
  `free_slots` and `free_tokens` to their configured totals (`total_slots`,
  `token_budget`) and returns `false` when either clamp happened. WHY: a stray
  extra release must never corrupt scheduler capacity in production; the
  limiter actor logs `tracing::error!` whenever `release` returns `false`.
- **`dispatch(now)` — aging as backfill with a barrier:** walk the wait queue in
  FIFO order. If a waiter fits, grant it, deduct one slot and its reservation
  from free capacity, and continue. If a waiter does not fit and is aged
  (`aging == 0` or `now - enqueued_at >= aging`), it is a barrier: stop, nobody
  passes. WHY: without the barrier, a continuous stream of small requests that
  fit in the remaining capacity could keep skipping a large head forever; the
  barrier guarantees the aged head is served first once capacity frees (or it
  can be cancelled to remove the barrier). If a waiter does not fit and is not
  yet aged, skip ahead and keep scanning later waiters (backfill). Each waiter
  is counted in `aged_barrier_total` at most once, when it first causes a
  barrier. Grants that jump over at least one older waiter increment
  `skipped_ahead_total`.
- **Complexity:** `dispatch` is O(queue) per event (each waiter inspected at
  most once, with `VecDeque::remove` at the granted index), and the queue is
  bounded by `max_queue`; `submit` is O(queue) in the worst case for the aged
  barrier check. Aging is evaluated lazily on scheduler events
  (submit/cancel/release), not by a timer; capacity and queue membership only
  change on those events, so no timer wakeups are needed.
- **Actor shell (`limiter.rs`):** one actor task owns `SchedulerState` and
  processes commands one at a time over an unbounded mpsc channel:
  `Submit{id, reservation, reply: oneshot::Sender<Result<Grant,
  LimiterError>>, release_sender}`, `Cancel{id}`, and `Release{reservation}`.
  The channel is unbounded so sending a command never blocks or awaits inside
  the actor's own loop (for example `Grant::drop` sends `Release`, and replies
  are oneshots); the number of waiters is still bounded by `max_queue`, and
  commands correspond to in-flight/waiting requests. After every command the
  actor mirrors the core's cumulative counters into metrics and runs `dispatch`
  until no more grants can be made. The actor owns the `queued` gauge: +1 on
  enqueue, -1 on grant or cancel. `Limiter::is_alive()` is
  `!commands.is_closed()`: true while the actor can still receive commands,
  false once its receiver is dropped on exit or panic. A monitor task awaits
  the actor's `JoinHandle` and logs at `tracing::error!` if the actor exits,
  panics (including the panic message), or is stopped/cancelled.
- **Grant delivery and races:** before sending a grant through the oneshot the
  actor checks `reply.is_closed()`. WHY: the waiter may have timed out or
  disconnected after submitting; if the receiver is already gone, the actor
  returns the capacity to the scheduler immediately and keeps dispatching so a
  later waiter can use it right away instead of waiting for a `Release`
  round-trip. `Grant` is an RAII value holding the reservation and a command
  sender; its `Drop` sends `Release`. WHY: it covers the race where the
  receiver is dropped after the actor sent the grant (or between `is_closed`
  and `send`), before a `SlotPermit` is ever built; without RAII release that
  capacity would leak forever. `CancelGuard` in `acquire_with_reservation`
  sends `Cancel` when the wait future is dropped (timeout or client
  disconnect) unless it was disarmed on reply.
- **Admission wait:** recorded only when a grant is actually handed over
  (`reply.send` succeeds): 0 for immediate admission, `now - enqueued_at` for
  queued admission. A closed-reply grant is returned without recording an
  admission wait.
- **`SlotPermit`:** wraps a `Grant`; records the slot outcome and gauges
  BEFORE dropping the `Grant`. WHY: dropping the Grant sends `Release`, which
  may immediately grant capacity to a new request; the new holder must never be
  counted in `in_flight`/`tokens_reserved` before the previous holder is
  subtracted. The exactly-one-outcome rule is unchanged (unclassified drops
  after admission record `Cancelled`).

## Stage 3.5 hardening

- **Work-conserving + barrier invariants:** the scheduler unit tests check,
  after every `dispatch(now)` in every pseudo-random invariant sequence, that
  every remaining waiter either does not fit or has an EARLIER aged waiter that
  does not fit (a barrier). WHY: capacity must never sit idle while a fitting
  waiter exists, except behind the anti-starvation barrier. The same helper
  also asserts that no grant jumps past an aged unfit waiter.
- **Honest `/healthz`:** `Limiter::is_alive()` reflects whether the actor can
  receive commands. `/healthz` returns 200 `{"status":"ok"}` when alive and 503
  `{"status":"unavailable","reason":"scheduler_stopped"}` when dead, so a
  running HTTP server with a dead scheduler is not reported healthy. Actor
  task exits and panics are logged at error level. A `#[cfg(test)]` abort hook
  on `Limiter` lets the unit test stop the actor and verify both health
  responses without exposing shutdown control in production.
- **OpenAI message handling:** assistant tool-call messages may omit `content`
  or set it to `null` (empty text, overhead still counted). String content and
  content arrays are accepted; array parts must have `type: "text"` with a
  string `text`, and any other part type (e.g. `image_url`) returns 400
  `invalid_request` with a clear message. Tool-call function names and
  arguments strings are counted per call in the same `spawn_blocking` token
  counting task, and `PER_MESSAGE_OVERHEAD` remains per message (not per text
  piece).

## Stage 4b — context cap, tokenizer policy, defaults, non-streaming

- **Backend context cap:** `BACKEND_CONTEXT_TOKENS` (default `0`, disabled)
  caps `reservation = prompt_tokens + output_cap` before admission. When > 0
  and exceeded, the gateway returns 413 JSON `context_exceeded` and increments
  `context_rejected_total` (separate from `oversize_rejected_total`), with no
  permit taken and the backend untouched. It works with `TOKEN_BUDGET=0` and is
  checked before the token-budget pre-check. Startup rejects
  `BACKEND_CONTEXT_TOKENS > TOKEN_BUDGET` when both are > 0.
- **`BACKEND_PARALLEL`:** optional advisory backend parallelism. If set, it
  must be >= 1 and >= `MAX_CONCURRENT`; otherwise startup fails. WHY: admitting
  more concurrent requests than the backend runs in parallel makes upstream
  requests wait inside the backend, so gateway header timeouts would measure
  backend queueing rather than backend response latency. The gateway does not
  otherwise use this value for scheduling.
- **Tokenizer policy:** `Config::from_lookup` refuses startup when
  `TOKEN_BUDGET > 0` or `BACKEND_CONTEXT_TOKENS > 0` and `TOKENIZER_PATH` is
  unset, unless `ALLOW_APPROX_TOKENIZER=1`. With the opt-in, `ApproxCounter` is
  still used and `build_state` logs at error level that it under-counts
  non-English text (Persian ~2.3x, code ~1.5x). With both limits 0, an unset
  `TOKENIZER_PATH` keeps the previous warning-level behavior. `build_state`
  enforces the same policy again for directly constructed `Config` values.
  WHY: an approximate count used for admission can under-count the real prompt
  by more than half and admit requests that exceed the backend context.
- **Output defaults:** `DEFAULT_MAX_OUTPUT_TOKENS=1024` (was 256) and
  `MAX_OUTPUT_TOKENS=2048` (was 1024). WHY: reasoning models spend output
  tokens on internal reasoning before producing visible content; small caps can
  produce empty content. Requests still have their configured requested limit
  clamped to `MAX_OUTPUT_TOKENS`, and the forwarded `max_tokens` is always
  pinned to that cap.
- **Non-streaming proxy:** `stream` is true only for JSON `true`; absent,
  `null`, `false`, and other non-`true` values use the buffered non-streaming
  path (no `stream_options` is added). The same request buffering, validation,
  token counting, context cap, and token-budget checks run first. After
  admission, one total deadline `NONSTREAM_TIMEOUT_MS` (default 180000, min 1)
  covers waiting for response headers AND reading the full response body. The
  body is buffered up to `MAX_RESPONSE_BYTES` (default 8 MiB); if it exceeds
  that limit the gateway returns 502 JSON `response_too_large` and releases the
  slot as `UpstreamError`. A deadline expiry returns 504 JSON
  `backend_timeout` and releases as `Timeout`; a send/read error returns 502
  `backend_unavailable` and releases as `UpstreamError`. On success: 2xx is
  `Completed`, non-2xx is `UpstreamError`, and backend status, `Content-Type`
  (plus `Cache-Control`), and body bytes are returned unchanged. 2xx JSON
  bodies have `usage` parsed and record the same usage/estimation/waste metrics
  as streaming (`usage_missing_total` when absent or invalid); non-2xx bodies
  never touch usage metrics. Non-streaming response forwarding owns the
  upstream body stream together with the slot via `BufferedUpstream`, whose
  explicit/drop paths drop the upstream stream (cancelling the backend request)
  before releasing the slot; a client disconnect during buffering counts as
  `Cancelled`. `stream: true` keeps the streaming header/idle-timeout path
  unchanged.
- **Mock non-streaming:** absent/null/false `stream` returns one JSON
  `chat.completion` with usage; token delays happen in the body stream so tests
  can stall bodies after headers; `header_delay_ms`, `status_code`, and
  `stall_after_tokens` apply to both modes (a stall never completes the
  response).
- **Measured profile:** see `docs/real-backend-findings.md`. For that measured
  single-backend machine the recommended profile is `MAX_CONCURRENT=1`,
  `BACKEND_PARALLEL=1`, `BACKEND_CONTEXT_TOKENS=8192`, `TOKEN_BUDGET=8192`,
  `DEFAULT_MAX_OUTPUT_TOKENS=1024` (with an exact `TOKENIZER_PATH`, or an
  explicit `ALLOW_APPROX_TOKENIZER=1` experiment opt-in). With static per-slot
  KV cache, a token budget does not bind beyond slots/context cap: the backend
  reserves KV per slot, so capacity is limited by the slot count and the
  per-request context cap rather than by sharing a token pool across slots.

## Stage 5a — calibrated simulator, loadgen, benchmark

- **Calibration source:** `tools/probe/results/SUMMARY-config-B.md` and
  `SUMMARY-config-C.md` (`qwen3:4b`, E3 concurrency runs on one machine). Config
  B (`OLLAMA_CONTEXT_LENGTH=4096`, `OLLAMA_NUM_PARALLEL=2`) measured mean
  per-stream decode rates of 76.62 tok/s at 1 active stream and 58.88 at 2;
  Config C (`OLLAMA_CONTEXT_LENGTH=2048`, `OLLAMA_NUM_PARALLEL=4`) measured
  39.48 at 3 and 38.44 at 4. Mock defaults are
  `SIM_DECODE_TPS=76.6,58.9,39.48,38.44`. `SIM_PREFILL_TPS=1500` is a rough
  figure from the uncached E4 probe runs (`SUMMARY-config-A2.md`,
  `--vary-prompt`, about 1.4-1.8k tok/s), a configurable default rather than a
  separately calibrated prefill model.
- **Enablement:** the simulator is active only when `SIM_PARALLEL > 0`. The
  default `0` keeps the original fixed-delay mock path unchanged.
- **Slots and queue:** `SIM_PARALLEL` bounds concurrently running simulated
  streams. Excess requests wait in the simulator's internal FIFO queue (Tokio
  fair semaphore `acquire_owned`); a cancelled waiter is removed when its
  acquire future is dropped. There is no preemption: an admitted request holds
  its slot and KV until completion, error, or client cancellation.
- **Timing:** a slot is acquired before prompt KV is reserved. Before the first
  generated token the stream sleeps `prompt_tokens / SIM_PREFILL_TPS`; each
  subsequent token sleeps `1 / SIM_DECODE_TPS[active_streams - 1]`. Active
  counts beyond the configured list hold the last list value (documented
  assumption; with the default four-entry list and `SIM_PARALLEL=4` this only
  matters if the list is configured shorter than the parallelism).
  `SIM_DECODE_TPS` must be a non-empty comma list of positive finite numbers;
  `SIM_PREFILL_TPS` must be positive and finite.
- **Shared KV pool:** `KV_POOL_TOKENS` defaults to `0` (unbounded; usage and
  peak are still tracked). A running request holds its prompt tokens at start
  plus one token per generated token; the lease is freed on normal completion,
  mid-stream error, or client cancel/disconnect. Prompt KV is checked after
  slot acquisition; if the prompt does not fit, the mock returns HTTP 500 JSON
  `{"error":{"code":"kv_pool_exhausted",...}}` and immediately returns the
  slot. If KV growth fails while streaming, the body stream yields an error and
  drops the guard, aborting the response without finish/usage/`[DONE]` and
  freeing the slot, active count, and all held KV. **No preemption:** real
  vLLM-style servers preempt running requests when KV is exhausted; this
  simulator deliberately fails instead (prompt-start 500 or mid-stream abort)
  and never preempts. Non-streaming sim requests use the same accounting and
  timing, with growth failures surfaced as a body stream error.
- **Prompt tokens:** still the number of whitespace-separated words across
  message contents. Fault-injection fields `header_delay_ms`, `status_code`,
  and `stall_after_tokens` continue to apply in sim mode (header delay after
  acquire; a stall keeps the guard until disconnect).
- **Mock `/stats`:** adds `kv_used` (currently held KV tokens), `kv_peak`
  (high-water mark), and `kv_failures` (prompt-start plus mid-stream growth
  failures). Deterministic unit tests in `mock-backend/src/stats.rs` cover
  start reservation, growth, peak, rejection without changing usage, release,
  reuse, cancellation freeing prompt plus generated tokens, and unbounded
  tracking.
- **loadgen:** workspace member `loadgen` using only existing workspace crates.
  CLI: required `--url`, `--rate`, `--duration`, `--seed`, `--out`; optional
  `--mix` (default `small=0.8,large=0.2`; accepts `small=<f>,large=<f>` in any
  order or a shorthand small fraction), `--timeout` (default 120 s), `--model`
  (default `mock-model`), `--help`. `--out` accepts `.json`/`.md` or a prefix
  and writes both a raw JSON file and a markdown summary.
- **Open-loop workload:** the full Poisson schedule is generated up front from
  the seed with a custom SplitMix64 PRNG (exponential interarrival
  `-ln(1-u)/rate`, arrivals while `t < duration`; one extra draw per arrival
  selects the class). The main task sleeps to each planned arrival and spawns
  a request task; it never waits for responses before scheduling/sending the
  next request. The same seed/rate/duration/mix produces the same offered
  schedule (class, tag, planned time) in every mode. Every prompt begins with
  a unique sequential three-letter base26 tag (`aaa`, `aab`, ...; 17,576 tags
  per run) and is built from three-letter filler words each followed by one
  space: small = 200 words, `max_tokens=150`; large = 2500 words,
  `max_tokens=800`. Four characters per word makes `chars/4` equal the mock's
  whitespace-separated word count. Requests send `stream: true` and
  `stream_options.include_usage: true`.
- **Per-request outcome/record:** records contain seq, class, unique token,
  planned/send time, status, error code, outcome, TTFT, total time, usage
  prompt/completion tokens, and error message. `success` requires HTTP 2xx, a
  normal `[DONE]`, and a usage chunk (the stream is read to EOF after `[DONE]`
  so the gateway sees a clean completion); `explicit_reject` is HTTP
  413/429/503; `failure` is any other non-2xx, stream abort/error, incomplete
  stream, malformed SSE, missing usage, client timeout, or connection/request
  error. `error_code` is the response JSON `error.code` when present,
  otherwise `http_<status>` or a client-side code (`client_timeout`,
  `stream_abort`, `incomplete_stream`, `usage_missing`, `sse_parse_error`,
  `connect_error`, `request_error`, `task_failed`, ...). TTFT is send to the
  first non-empty content/reasoning delta; total time is send to response
  stream EOF; a per-request client timeout wraps the whole request (120 s in
  the benchmark). Error bodies are read up to 64 KiB; an SSE line over 1 MiB
  is a failure.
- **Summary metrics:** per class (small/large) and overall: success, explicit
  reject, and failure counts/rates; error codes with counts/rates; total and
  TTFT p50/p95/p99 over successful requests using nearest-rank percentiles;
  successful completion tokens; and goodput = successful completion tokens /
  `wall_s`. `wall_s` is loadgen run start to last request completion
  (`max(send_ms + total_ms)`); per-class goodput uses that same overall wall
  window. The markdown summary includes all of these.
- **Benchmark runner (`bench/run-sim.ps1`):** modes: `direct` (loadgen → mock,
  no gateway), `slots-only` (gateway `TOKEN_BUDGET=0`,
  `SCHEDULER_AGING_MS=0`), `hybrid-fifo` (gateway
  `TOKEN_BUDGET=KV_POOL_TOKENS`, `SCHEDULER_AGING_MS=0`), `hybrid-aging` (same
  with `SCHEDULER_AGING_MS=2000`). Common benchmark config:
  `SIM_PARALLEL=4`, `MAX_CONCURRENT=4`, `KV_POOL_TOKENS=8192`, `MAX_QUEUE=64`,
  `QUEUE_WAIT_TIMEOUT_MS=30000`, client timeout 120 s,
  `ALLOW_APPROX_TOKENIZER=1`, `BACKEND_CONTEXT_TOKENS=0`,
  `DEFAULT_MAX_OUTPUT_TOKENS=2048`, `MAX_OUTPUT_TOKENS=2048`,
  `SIM_PREFILL_TPS=1500`, and the default `SIM_DECODE_TPS`. Calibration is a
  20 s direct run at 1.0 req/s, seed 1; capacity = successful requests /
  wall_s (0.4822 req/s in the recorded run: 21 successes over 43.554 s).
  Offered rates are `round(capacity * factor, 4)` for factors 0.5, 0.8, 1.0,
  1.3, 1.7 (0.2411, 0.3857, 0.4822, 0.6268, 0.8197 in the recorded run); then
  each mode × rate × seed (1, 2, 3) runs 60 s. Every run starts a fresh mock
  (and gateway when used) on free loopback ports, runs one loadgen process,
  captures mock `/stats` and gateway `/metrics` plus loadgen JSON/markdown/logs
  and run metadata, then stops both processes. `plan.json` and `manifest.json`
  describe the run; raw artifacts go to `bench/results/raw/` (git-ignored).
  Parameters such as `-Rates`, `-SkipCalibration`, `-SkipBuild`, `-Clean`,
  `-OutDir`, `-Modes`, `-Seeds`, and `-Duration` allow shorter runs.
- **Summary generator (`bench/summarize-sim.ps1`):** reads `plan.json` and
  every measurement run's metadata, loadgen JSON, mock stats, and gateway
  metrics; writes `bench/results/SUMMARY-sim.md` with `mean [min - max]` cells
  over seeds, per-class latency, outcomes/throughput, gateway scheduler
  metrics, error-code totals, and consistency checks (leaked gauges,
  usage-missing, client failure codes). It aggregates facts only and does not
  rank modes or claim causes.
- **Recorded run:** 60 measurement runs (4 modes × 5 rates × 3 seeds, 60 s
  each) plus the calibration run; configuration, tables, error codes,
  consistency checks, and anomalies are in `bench/results/SUMMARY-sim.md`.
  Across the 60 runs: 1980 requests, 1803 successes, 92 explicit rejects, and
  85 failures. Failures were `kv_pool_exhausted` (72) and `stream_abort` (13),
  only in `direct` and `slots-only`; explicit rejects were all
  `queue_wait_timeout` (92), only in `hybrid-fifo` and `hybrid-aging`. Mock
  `kv_failures` totaled 85 across 24 runs and `kv_peak` reached 8192 in 7 runs.
  Gateway totals over 45 gateway runs: `completed_total=1351`,
  `upstream_error_total=42`, `queue_timeout_total=92`, `rejected_total=0`,
  `cancelled_total=0`, `timeout_total=0`, `skipped_ahead_total=0`,
  `aged_barrier_total=760` (nonzero in 40 of 45 runs), and
  `usage_missing_total=0`. All post-run gauges settled in all 60 runs. The
  summary's Git field is `f958d44-dirty` because the benchmark ran before this
  stage was committed; the runner now merges cargo build output into the
  success stream so a successful release build does not trigger PowerShell
  5.1 `NativeCommandError` when the caller redirects streams.

## Stage 5a.2 — aging sweep

- **Modes (`bench/run-sim.ps1`):** adds explicit aging sweep modes
  `hybrid-aging-0`, `hybrid-aging-2000`, `hybrid-aging-15000`, and
  `hybrid-aging-600000`, all gateway modes with `TOKEN_BUDGET=KV_POOL_TOKENS`
  and `SCHEDULER_AGING_MS` set to the suffix value (`0`, `2000`, `15000`,
  `600000`). `hybrid-aging` remains the Stage 5a 2000 ms mode; `direct`,
  `slots-only`, and `hybrid-fifo` are unchanged. Supplying explicit `-Rates`
  skips calibration, as in Stage 5a.
- **Summary generator (`bench/summarize-aging.ps1`):** reads `plan.json`, every
  run's metadata, loadgen JSON, mock `/stats`, and gateway `/metrics`; writes
  `bench/results/SUMMARY-aging.md` with pooled per-class outcomes and
  nearest-rank latency (`p50` with per-seed range, `p95` when pooled successes
  >= 20, `p99` when >= 100), gateway scheduler counters, error-code totals, and
  consistency checks (post-run gauges, `usage_missing_total`, client failure
  codes). It aggregates facts only and does not rank settings or claim causes.
- **Recorded run:** 30 measurement runs (5 modes × 2 offered rates × 3 seeds),
  300 s per run, 180 s client timeout; calibration was skipped and explicit
  rates were `0.4822` and `0.6268` req/s. Mix was `small=0.8,large=0.2` (small
  200 prompt words / `max_tokens=150`; large 2500 / 800). Mock:
  `SIM_PARALLEL=4`, `KV_POOL_TOKENS=8192`, `SIM_PREFILL_TPS=1500`, default
  decode table. Gateway: `MAX_CONCURRENT=4`, `MAX_QUEUE=64`,
  `QUEUE_WAIT_TIMEOUT_MS=60000`, `TOKEN_BUDGET=8192`,
  `BACKEND_CONTEXT_TOKENS=0`, `ALLOW_APPROX_TOKENIZER=1`,
  `DEFAULT_MAX_OUTPUT_TOKENS=2048`, `MAX_OUTPUT_TOKENS=2048`; the five modes
  were `direct` (no gateway), `hybrid-aging-0`, `hybrid-aging-2000`,
  `hybrid-aging-15000`, and `hybrid-aging-600000`.
- **Recorded totals:** 5320 requests, 4651 successes, 565 explicit rejects
  (all `queue_wait_timeout`), and 104 failures (`kv_pool_exhausted=92`,
  `stream_abort=12`). Client-side `stream_abort` occurred in 4 of 30 runs.
  Post-run mock/gateway gauges were settled in all 30 runs and
  `usage_missing_total` was 0 in all 30. In the scheduler counters,
  `skipped_ahead_total` was 0 for `hybrid-aging-0` and `hybrid-aging-2000`,
  22 and 17 (sums over three seeds at 0.4822/0.6268 req/s) for
  `hybrid-aging-15000`, and 284 and 220 for `hybrid-aging-600000`;
  `aged_barrier_total` was 0 for `hybrid-aging-600000` and nonzero for the
  other gateway modes. Per-rate outcomes, latency, and counter ranges are in
  `bench/results/SUMMARY-aging.md`. The summary reports facts only.

## Stage 5b — real-backend benchmark (Ollama)

- **Runner (`bench/run-ollama.ps1`):** runs against an already-running Ollama
  server without restarting or reconfiguring it. It verifies `ollama ps` shows
  `qwen3:4b` at `100% GPU` and context `4096`, builds release loadgen (and
  gateway unless `-SkipBuild`), optionally calibrates direct-mode capacity,
  then runs each requested mode × rate × seed. Modes: `direct` (loadgen →
  Ollama) and `gateway` (loadgen → fresh gateway process → Ollama). One
  loadgen process runs per measurement; gateway runs capture `/metrics` before
  stopping the gateway. Raw artifacts go to `bench/results/raw/ollama`
  (git-ignored). Defaults: calibration direct at 0.5 req/s for 30 s, seed 1;
  rate factors 0.8, 1.0, 1.3; measurement duration 180 s; seeds 1, 2, 3; client
  timeout 180 s; mix `small=0.76,large=0.19,oversize=0.05`; class limits small
  200 prompt words / `max_tokens=768`, large 2500 / 1024, oversize 5000 / 1024.
  Parameters cover modes, rates/factors, duration, seeds, timeout, mix, model,
  Ollama URL, class limits, gateway settings, output directory, and build/clean
  skips.
- **Loadgen additions:** a third class, `oversize`, with defaults 5000 prompt
  words and `max_tokens=1024`; `--mix` accepts optional
  `oversize=<fraction>` (default 0) and requires the fractions to sum to 1;
  new class flags `--small-prompt-tokens`, `--small-max-tokens`,
  `--large-prompt-tokens`, `--large-max-tokens`,
  `--oversize-prompt-tokens`, and `--oversize-max-tokens` accept positive
  integers. Loadgen records `saw_content`, which becomes true on the first
  non-empty visible `delta.content` chunk; chunks with only reasoning or other
  non-`content` deltas do not set it. Summary output includes an `oversize`
  per-class row.
- **Summary generator (`bench/summarize-ollama.ps1`):** writes
  `bench/results/SUMMARY-ollama.md` with per-class outcomes, successful
  responses with empty content, pooled nearest-rank latency, observed
  `usage.prompt_tokens`, goodput, oversize silent-truncation vs explicit-413
  counts, gateway metrics, and consistency checks. Silent truncation is
  defined as an HTTP 200 success with `usage.prompt_tokens < 4500` (90% of the
  configured 5000-word oversize target); this is a factual classification under
  that threshold, not a claim about backend internals.
- **Recorded configuration:** calibration (direct, 0.5 req/s, 30 s, seed 1)
  produced 18 successes (13 small, 4 large, 1 oversize) over
  `wall_s=153.1079027`, giving capacity `0.1175641471` req/s (reported as
  `0.1176`). Offered rates were `0.0941`, `0.1176`, and `0.1528` req/s
  (factors 0.8, 1.0, 1.3). Gateway env: `MAX_CONCURRENT=2`,
  `BACKEND_PARALLEL=2`, `BACKEND_CONTEXT_TOKENS=4096`, `TOKEN_BUDGET=8192`,
  `ALLOW_APPROX_TOKENIZER=1`, `MAX_QUEUE=64`, `QUEUE_WAIT_TIMEOUT_MS=60000`,
  `SCHEDULER_AGING_MS=2000`; other timeout/output defaults were
  `HEADER_TIMEOUT_MS=30000`, `IDLE_TIMEOUT_MS=15000`,
  `DEFAULT_MAX_OUTPUT_TOKENS=1024`, `MAX_OUTPUT_TOKENS=2048`. Requests sent
  `stream: true` and `stream_options.include_usage: true`, so
  `NONSTREAM_TIMEOUT_MS` did not apply. `ollama ps` showed
  `qwen3:4b ... 100% GPU ... 4096`; the Ollama server was not restarted or
  reconfigured.
- **Recorded outcomes:** 18 measurement runs (2 modes × 3 rates × 3 seeds)
  produced 440 requests, 428 successes, 12 explicit rejects, and 0 failures.
  Direct mode: 220 requests, 220 successes. Gateway mode: 220 requests, 208
  successes, 12 explicit rejects. Explicit-reject codes were
  `context_exceeded=3` (all oversize requests) and `queue_wait_timeout=9` (2 at
  0.1176 req/s and 7 at 0.1528 req/s). All 9 gateway runs ended with
  `in_flight=queued=tokens_reserved=0` and `usage_missing_total=0`; there were
  0 upstream errors, 0 gateway timeouts, and 0 client-side failure codes across
  all 18 runs. The gateway log contained only the startup error-level message
  about missing `TOKENIZER_PATH` under `ALLOW_APPROX_TOKENIZER=1`.
- **Oversize requests:** only 3 oversize requests occurred per mode (n=1 at
  each offered rate, with the same seeds across rates), so the sample is small
  and correlated. In direct mode all 3 returned HTTP 200 with
  `usage.prompt_tokens=4095`; under the 4500 threshold all 3 are classified as
  silent truncation. In gateway mode all 3 returned HTTP 413 `context_exceeded`
  and none succeeded.
- **Empty content:** 238 of 428 successful responses (55.61%) had no non-empty
  visible `delta.content` chunk. By class, the observed empty-content share was
  roughly 64–75% for small and 0–8% for large across rates/modes; any stream
  with only reasoning or other non-`content` deltas counts as empty. The
  loadgen metric does not inspect reasoning content or determine a cause.
- **Latency and prompt tokens:** for successful small requests, pooled
  total-time p50 was direct `20546.5 / 27763.1 / 47652.1` ms and gateway
  `22466.5 / 34424.5 / 38993.0` ms at offered rates
  `0.0941 / 0.1176 / 0.1528` req/s. Observed `usage.prompt_tokens` ranged
  211–212 for small, 2511–2512 for large, and 4095 for direct oversize. Full
  per-class latency, goodput, and gateway counter tables are in
  `bench/results/SUMMARY-ollama.md`.

## Stage 7 — optional live dashboard

- **Scope:** Stage 7 moves the UI out of non-goals by adding a small built-in
  live dashboard. It is one static file, `gateway/src/dashboard.html`, embedded
  into the gateway binary with `include_str!`. It uses plain HTML/CSS/JS with
  inline SVG, no JS framework, no build step, and no new crates.
- **Opt-in route:** `DASHBOARD=1` (trimmed exact `1`; default off) registers
  `GET /dashboard`. When disabled the route is absent and returns 404. The
  enabled route returns the static page as `text/html; charset=utf-8` with
  `Cache-Control: no-store`; no per-request state is injected into the HTML.
  WHY gated: the page can send requests through the gateway, so serving it is
  an explicit operator opt-in.
- **Polling and display:** the page fetches `GET /metrics` immediately and then
  once per second (`setInterval`), skipping a poll only if the previous one is
  still in flight or times out. It draws usage bars for slots
  (`in_flight / MAX_CONCURRENT`), queue (`queued / MAX_QUEUE`), and tokens
  (`tokens_reserved / TOKEN_BUDGET`; shown as disabled when the budget is 0),
  plus the configured `BACKEND_CONTEXT_TOKENS` cap. It shows counters for all
  four slot outcomes (`completed_total`, `cancelled_total`,
  `upstream_error_total`, `timeout_total`), all rejection counters
  (`rejected_total` queue full 429, `queue_timeout_total` 503,
  `oversize_rejected_total` 413, `context_rejected_total` 413), scheduler
  counters (`skipped_ahead_total`, `aged_barrier_total`), and average/max
  admission wait. A small inline SVG line chart plots `in_flight` and `queued`
  over the last 60 seconds from samples held in the page tab; history resets on
  reload and is not stored server-side.
- **Configured limits in `/metrics`:** `Metrics::with_limits` stores
  `max_concurrent`, `max_queue`, `token_budget`, and `backend_context_tokens`
  immutably at router build time. Every `/metrics` snapshot includes them as
  top-level fields alongside the gauges (`max_concurrent`, `max_queue`,
  `token_budget`, `backend_context_tokens`), so the dashboard needs only one
  polling endpoint. `tokens_available` remains `token_budget - tokens_reserved`
  for active budgets and 0 when token limiting is disabled.
- **Demo buttons:** `10 small`, `3 large`, and `1 oversize` each send a
  concurrent batch to `POST /v1/chat/completions` with `stream: true`. Prompts
  are generated client-side from three-letter filler words so each word is four
  characters including its separator and the gateway's approximate counter
  yields the intended prompt-token count: small = 64 prompt words / 48
  `max_tokens` (116-token reservation with 4-token message overhead), large =
  1600 words / 80 `max_tokens` (1684 reservation), oversize = 5000 words / 80
  `max_tokens` (5084 reservation). Each response row lists the request name,
  HTTP status, error code, and elapsed time. A successful 2xx response shows
  `none`; non-2xx JSON error bodies expose `error.code` (for example
  `queue_full`, `context_exceeded`), other non-2xx responses fall back to
  `http_<status>`, network failures show `network_error`, and a body read
  failure after 200 headers shows `stream_error`. Successful response bodies are
  drained to EOF so the slot and token reservation are released only after the
  stream actually finishes.
- **Demo launcher (`bench/demo.ps1`):** builds release `mock-backend` and
  `gateway` unless `-SkipBuild`, picks free loopback ports, starts the mock in
  calibrated simulator mode, starts the gateway with `DASHBOARD=1`, waits for
  `/stats`, `/healthz`, and `/dashboard`, prints the dashboard URL, and stops
  both processes in `finally`. It runs until Ctrl+C, or for `-RunSeconds N` for
  automated smoke checks. Logs go to `bench/results/raw/demo/` (git-ignored).
  Defaults: mock `SIM_PARALLEL=4`, `KV_POOL_TOKENS=8192`; gateway
  `MAX_CONCURRENT=2`, `MAX_QUEUE=3`, `TOKEN_BUDGET=4096`,
  `BACKEND_CONTEXT_TOKENS=2048`, `ALLOW_APPROX_TOKENIZER=1`,
  `QUEUE_WAIT_TIMEOUT_MS=30000`, `SCHEDULER_AGING_MS=2000`. No Ollama server is
  needed. Under these limits the oversize request is rejected immediately with
  413 `context_exceeded`, a 10-small batch fills the 2 slots and 3 queue spots
  (with browsers that cap HTTP/1.1 connections per origin at six, at least one
  request gets 429 `queue_full` before the remaining browser-queued requests
  arrive), and three large requests contend for both the 2 slots and the
  4096-token budget (two reservations total 3368; the third does not fit until
  one finishes). Exact counts vary with request timing, browser connection
  limits, and overlapping button clicks.

## Metrics (`GET /metrics`)

Existing Stage 1.5 fields: `in_flight`, `queued`, `rejected_total`,
`completed_total`, `cancelled_total`, `upstream_error_total`, `timeout_total`.

Stage 2 additions:

- `tokens_reserved` (gauge): tokens currently reserved by admitted requests
  (effective reservations held in their `SlotPermit`'s `Grant`). Updated before
  the Grant is dropped; always 0 in slot-only mode.
- `tokens_available` (gauge): `TOKEN_BUDGET.saturating_sub(tokens_reserved)`;
  0 when token limiting is disabled.
- `oversize_rejected_total`: 413 rejections for either `body_too_large` or
  `request_too_large` (pre-check or limiter `TooLarge`, counted once per
  request).
- `prompt_estimate_error_count`: number of completed responses with usage.
- `prompt_estimate_error_sum` (signed i64): sum of
  `(estimated prompt tokens - actual usage.prompt_tokens)`.
- `prompt_estimate_error_abs_sum`: sum of absolute prompt estimation errors.
- `reservation_waste_total` (signed i64): sum of
  `(reservation - (usage.prompt_tokens + usage.completion_tokens))` for
  completed responses with usage. Can be negative if the backend reports more
  tokens than were reserved.
- `usage_missing_total`: completed 2xx responses whose streaming body ended
  normally or whose buffered non-streaming body completed but contained no
  valid usage object.

Stage 2.5 addition:

- `queue_timeout_total`: requests that timed out waiting for a slot and/or
  tokens (`LimiterError::WaitTimeout`, 503 `queue_wait_timeout`). Not counted
  in `rejected_total` and not a slot outcome.

Stage 3 additions:

- `skipped_ahead_total`: grants that jumped over at least one older waiting
  request, including immediate admission while other requests wait.
- `aged_barrier_total`: aging barrier events; each waiting request is counted
  at most once, the first time it causes a barrier.
- `admission_wait_ms_sum`, `admission_wait_count`, `admission_wait_ms_max`:
  aggregate admission wait over admitted requests. Wait is grant time minus
  enqueue time in whole milliseconds; immediate admission records 0; a request
  is counted once when its grant is successfully delivered. Requests cancelled
  or timed out before admission are not counted.

Stage 4b addition:

- `context_rejected_total`: 413 rejections for `context_exceeded`, i.e. a
  reservation exceeding `BACKEND_CONTEXT_TOKENS`, checked before admission.
  Separate from `oversize_rejected_total` (body/request too large) and
  `rejected_total` (429 queue full); it is not a slot outcome.

Stage 7 additions:

- `max_concurrent`, `max_queue`, `token_budget`, `backend_context_tokens`:
  configured limits copied into every snapshot for the dashboard's usage bars
  and context-cap display. `token_budget` equals the configured
  `TOKEN_BUDGET` (0 disables token limiting); the other fields equal their
  same-named settings. These are immutable configuration values, not counters.

Metrics semantics notes:

- `in_flight` means admitted/running only. `queued` is owned by the scheduler
  actor and counts requests waiting in its bounded wait queue (+1 on enqueue,
  -1 on grant or cancel), including requests that will time out or disconnect
  before admission.
- The scheduler core's cumulative skip-ahead and barrier counters are mirrored
  into metrics by the actor after each command (delta sync). `tokens_reserved`
  and `in_flight` are updated by `SlotPermit` when a grant is received, which
  can be briefly after the scheduler already deducted the capacity (see the
  "not solved yet" list below).
- The four outcome counters (`completed_total`, `cancelled_total`,
  `upstream_error_total`, `timeout_total`) partition releases of admitted
  `SlotPermit`s only. Every admitted release records exactly one outcome;
  implicit drops after admission (e.g. handler cancelled while waiting for
  upstream headers) count as `Cancelled`. Requests that leave before admission
  (disconnect or queue wait timeout) record no outcome.
- `SlotOutcome::UpstreamError` now includes non-2xx HTTP statuses from the
  upstream, in addition to connection failures and response stream errors.
  Non-2xx bodies are still streamed through unchanged; on normal EOF the slot
  is released as `UpstreamError` and usage metrics (including
  `usage_missing_total`) are NOT touched. If a non-2xx body stream errors
  mid-stream it is also `UpstreamError`; client disconnect is `Cancelled` and
  idle timeout is `Timeout`.
- `rejected_total` counts 429 queue-full rejections only; `queue_timeout_total`
  counts 503 queue-wait timeouts only; body/request-too-large 413s count in
  `oversize_rejected_total` and context-cap 413s count in
  `context_rejected_total`. None of these are slot releases and none affect
  the four outcome counters.
- Usage/estimation/waste metrics are recorded only on a successful 2xx
  completion: normal EOF of a streamed response (classified `Completed`) or a
  fully buffered non-streaming body with 2xx status (classified `Completed`),
  before the slot is released, so once `in_flight` settles the usage metrics
  are settled too. For non-streaming responses usage is parsed from the JSON
  body; an absent/invalid usage object increments `usage_missing_total`. Error,
  timeout, cancellation, `response_too_large`, and non-2xx paths never
  attribute partial usage and never increment `usage_missing_total`.
- Non-streaming responses share the same slot/outcome semantics: 2xx is
  `Completed`, non-2xx is `UpstreamError`, total-deadline expiry is `Timeout`,
  read/send failure or `response_too_large` is `UpstreamError`, and client
  disconnect while buffering is `Cancelled`. The deadline starts after
  admission; queue waiting remains bounded by `QUEUE_WAIT_TIMEOUT_MS`.
- Usage is parsed best-effort from SSE `data:` lines in a bounded line-based
  tracker (64 KiB single-line cap; overflow simply stops usage tracking for
  that response). Parsing is synchronous, never errors, and never awaits, so
  it cannot fail or delay the forwarded stream. The latest valid usage object
  wins. Malformed JSON/data lines are ignored and passed through unchanged.
- Arithmetic for signed sums saturates into `i64`/`u64` rather than panicking
  on hostile backend usage values.

## Key decisions (Stage 1.5 carried forward)

- **Header timeout:** only the upstream `send()` (connection setup plus waiting
  for response headers) is wrapped in `tokio::time::timeout(header_timeout, ..)`.
  On expiry the `send` future has already been dropped, cancelling the upstream
  attempt; the slot (and tokens) is then released as `Timeout` and the client
  gets 504 JSON `backend_timeout`. A `send()` error releases as `UpstreamError`
  and returns 502 JSON `backend_unavailable`.
- **Idle timeout:** `GuardedStream` owns a pinned `tokio::time::Sleep`. The
  deadline starts when the response stream is created and is reset on every
  upstream chunk; if the upstream stays silent for `IDLE_TIMEOUT_MS`, the
  upstream stream is cancelled, the slot (and tokens) is released as `Timeout`,
  and the body stream yields `StreamError::IdleTimeout`. Because 200 headers
  have already been sent, this appears as an aborted body stream, not a JSON
  error status. There is still no total request timeout.
- **Drop order on error paths:** `GuardedStream` declares `inner` (the upstream
  response stream) before `slot`. On upstream stream error or idle timeout,
  `cancel_upstream()` replaces and drops `inner` *before* releasing the slot.
  The explicit `Drop` impl does the same when the body is abandoned before EOF
  (client disconnect): cancel upstream, then release and count the slot as
  `Cancelled`. The token reservation lives inside `SlotPermit`'s `Grant`, so it
  is released with the slot only after upstream cancellation.
- **Permit lifetime and outcomes:** `SlotPermit` wraps a `Grant` and is created
  only after the scheduler grants capacity. `SlotPermit::release(outcome)`
  records exactly one terminal outcome (and decrements `in_flight` and
  `tokens_reserved`) BEFORE dropping the `Grant`, which sends `Release` to the
  actor, so a new holder can never be counted before the old one is subtracted.
  Unclassified drops after admission (e.g. handler cancelled while waiting for
  headers) record `Cancelled`. Every admitted slot release maps to exactly one
  of the four outcome counters.
- **Gauge bookkeeping:** the actor owns the `queued` gauge: it increments on
  enqueue and decrements on grant or cancel. `CancelGuard` sends `Cancel` when
  the wait future is dropped (timeout or client disconnect) unless disarmed;
  if a grant raced the cancellation, dropping the reply receiver drops the
  `Grant`, whose `Drop` sends `Release`. A request cancelled or timed out
  before admission never held a `SlotPermit` and increments no outcome
  counter; only `queue_timeout_total` changes for a timeout.
- **Streaming:** the upstream request body is the buffered/rewritten JSON
  (required for validation, reservation enforcement, and streaming
  `stream_options`); the response uses `Body::from_stream`. Backend status
  (including non-2xx), `Content-Type`, and `Cache-Control` are passed through.
  Connection setup has a fixed 5 s connect timeout in addition to the
  header/idle timeouts.
- **Non-streaming (Stage 4b):** `stream` is true only for JSON `true`;
  absent/null/false/non-`true` values take the buffered path and do NOT get
  `stream_options`. After admission, one `timeout_at` deadline of
  `NONSTREAM_TIMEOUT_MS` is created and reused for `send()` (headers) and for
  reading the full response body, so the total time for headers + body is
  bounded by one budget. Queue waiting remains bounded separately by
  `QUEUE_WAIT_TIMEOUT_MS`. The upstream body is read chunk-by-chunk up to
  `MAX_RESPONSE_BYTES`; exceeding it returns 502 JSON `response_too_large` and
  records `UpstreamError`. Deadline expiry returns 504 JSON `backend_timeout`
  and records `Timeout`; send/read failure returns 502 `backend_unavailable`
  and records `UpstreamError`; client disconnect during buffering records
  `Cancelled`. On completion, 2xx is `Completed` and non-2xx is
  `UpstreamError`; backend status, `Content-Type` (and `Cache-Control`), and
  raw body bytes are returned unchanged, and JSON `usage` is parsed only for
  2xx. `BufferedUpstream` owns the upstream body stream together with the
  slot; both its explicit finish path and its `Drop` drop the upstream stream
  (cancelling the backend request) before releasing the slot.
- **Mock concurrency:** a guard is created at request start (before any header
  delay) and moved into the SSE stream state or (non-streaming) held by the
  response body stream, so `/stats` `current` follows the real request lifetime
  and drops when a caller disconnects or cancels. Non-streaming token delays
  run inside the body stream after headers; a stalled response never completes.

## Acceptance tests

`gateway/tests/acceptance.rs` starts the real mock and gateway routers on
ephemeral loopback ports and covers (with short tens-of-ms timeouts for timeout
cases). Unless noted, tests use slot-only mode (`TOKEN_BUDGET=0`,
`BACKEND_CONTEXT_TOKENS=0`) and the default `GatewaySettings` (output defaults
1024/2048, `NONSTREAM_TIMEOUT_MS=180000`, `MAX_RESPONSE_BYTES=8 MiB`). Tests
that enable `TOKEN_BUDGET > 0` or `BACKEND_CONTEXT_TOKENS > 0` explicitly set
`allow_approx_tokenizer: true` to opt into `ApproxCounter`; their expected
counts are unchanged from earlier stages. Slot-only (`TOKEN_BUDGET=0`) tests
keep the default `allow_approx_tokenizer: false`:

1. `/healthz` and initial `/metrics` shape (all counters/gauges start at zero,
   including `queue_timeout_total` and the Stage 3 scheduler metrics).
2. 20 concurrent requests with `MAX_CONCURRENT=4`: all succeed, mock
   `max_observed == 4`, metrics settle correctly.
3. Full queue: extra request gets 429 + `Retry-After` promptly; `rejected_total`
   increments and outcome counters stay at zero.
4. Client disconnect mid-stream: gateway `in_flight` and mock `current` return
   to 0, upstream is cancelled, `cancelled_total` increments, slot reusable.
5. Five tokens at 120 ms spacing: incremental delivery (not buffered until EOF).
6. A waiter leaves the wait queue (freeing its queue spot) as soon as it is
   granted a slot.
7. Header timeout: 504 `backend_timeout`, slot released as timeout, upstream
   cancelled promptly, slot reusable.
8. Idle timeout: stalled stream errors, slot released as timeout, upstream
   cancelled, slot reusable.
9. Disconnect while queued: queued gauge drops promptly, no slot release
   counted, freed queue spot reused.
10. Mixed outcomes partition slot releases exactly.
11. Failing upstream: 502 `backend_unavailable`, `upstream_error_total`
    increments, slot reusable.
12. Token budget bounds concurrency: `TOKEN_BUDGET=1000`, `MAX_CONCURRENT=10`,
    each request reserves exactly 400 tokens (1184 chars + 4 overhead +
    `max_tokens=100`); 6 concurrent requests all succeed with mock
    `max_observed == 2` and gauges restored.
13. Reservation over budget: 413 `request_too_large` within a 500 ms timeout,
    no permits taken, only `oversize_rejected_total` changed, backend untouched.
14. Mixed run (successes, oversize, 400, mid-stream disconnect): final
    `tokens_available == TOKEN_BUDGET` and `tokens_reserved == 0`, outcomes and
    rejections accounted for.
15. Client disconnect mid-stream AND while waiting for tokens: with budget 600
    and a 400-token holder, cancelling a 400-token waiter (pre-admission) leaves
    `in_flight` at 1 and all outcome counters at 0, removes it from the wait
    queue so a 200-token request is admitted on the second slot, and records no
    outcome for the waiter; dropping the admitted holder later records
    `Cancelled`; full budget is reusable and a fresh request completes.
16. Waste/estimation metrics match expected values computed from mock usage,
    including signed negative error, absolute error, clamped `max_tokens`
    reservation, and positive waste total.
17. Completed response without usage (custom usage-less backend with a
    malformed data line): stream still completes intact, `usage_missing_total`
    increments, waste/estimation counters stay zero.
18. Body too large: 413 `body_too_large` before admission, backend untouched;
    an under-limit body still succeeds.
19. Invalid JSON and invalid request shapes (`messages`, `max_tokens`,
    `max_completion_tokens` including 0, negative, and non-integer): 400
    `invalid_request`, no permits taken, counters untouched.
20. Slot-only mode (`TOKEN_BUDGET=0`): large reservations are admitted and
    concurrency is bounded only by `MAX_CONCURRENT`; token gauges stay zero,
    usage metrics still recorded.
21. `max_tokens` far above `MAX_OUTPUT_TOKENS`: mock emits no more than the
    clamped cap (exactly the cap), `reservation_waste_total >= 0` (exact value
    checked); no `max_tokens` emits no more than the configured
    `DEFAULT_MAX_OUTPUT_TOKENS` (exact value checked).
22. `max_completion_tokens` only: treated as the requested output cap, both
    within the cap and clamped above `MAX_OUTPUT_TOKENS`, with exact reservation
    waste.
23. Forwarded body rewrite (capturing backend): `max_tokens` is always set to
    the clamped cap (including when omitted), `max_completion_tokens` is removed,
    `max_tokens` wins when both are present, and `stream_options.include_usage`
    is set.
24. Queue wait timeout: 503 JSON `queue_wait_timeout` + `Retry-After`,
    `queue_timeout_total == 1`, no outcome counter changed, the waiter is
    cancelled out of the scheduler queue, and capacity is immediately reusable
    while the holder is still streaming.
25. Upstream 500: gateway passes the 500 status and SSE body through unchanged,
    `upstream_error_total == 1`, `completed_total == 0`,
    `usage_missing_total` and other usage metrics unchanged, capacity reusable.
26. Tools present: compact JSON serialization of the `tools` array is counted
    into prompt tokens; in-flight `tokens_reserved` and final estimation/waste
    metrics match the exact ApproxCounter-derived value.
27. HOL fix (budget 1000, `MAX_CONCURRENT=2`): a long 800-token request holds
    capacity for ~1.6s; a 400 queues, then two 100s arrive. With aging 10s the
    first 100 is admitted immediately while the 400 waits and the second skips
    the still-unaged 400 after the first finishes; both 100s finish before the
    long request ends, the 400 finishes after it, `skipped_ahead_total == 2`,
    `aged_barrier_total == 0`, `admission_wait_count == 4`, and
    `admission_wait_ms_max >= 500`. With `SCHEDULER_AGING_MS=0` the 400 head is
    an immediate barrier: both 100s wait behind it and finish after the 400,
    `skipped_ahead_total == 0`, `aged_barrier_total >= 1`.
28. Starvation (budget 1000, aging 200ms, `MAX_CONCURRENT=8`, `MAX_QUEUE=64`):
    a 500-token holder (~500ms) delays a queued 600-token request while a
    continuous stream of 100-token requests (150ms each, spawned every 25ms)
    arrives. Early smalls are admitted while the big request is young; after
    aging, the big request becomes a barrier, is admitted within a 2s bound,
    `skipped_ahead_total >= 1`, `aged_barrier_total >= 1`,
    `admission_wait_count == completed_total`, and all gauges/outcomes settle.
29. Cancelled queued aged head (budget 1000, aging 100ms, `MAX_CONCURRENT=4`):
    an 800-token holder (~1.5s) blocks a 400-token head; after it ages, a
    100-token follower queues behind the barrier. Disconnecting the head's
    client cancels it out of the queue; the follower is admitted promptly and
    finishes while the holder is still streaming, `queued` returns to 0, the
    cancelled head records no slot outcome (`cancelled_total == 0`),
    `completed_total == 2`, `skipped_ahead_total == 0`,
    `aged_barrier_total >= 1`, `admission_wait_count == 2`, and the admission
    wait sum/max are positive.
30. OpenAI tool-call messages: a message with `content: null` and one with
    omitted `content`, both with `tool_calls`, are accepted. Exact
    ApproxCounter prompt count is checked via in-flight `tokens_reserved`
    (3 messages * 4 overhead + user text + each tool call's function name and
    arguments, counted separately) and final estimation/waste metrics match
    the exact expected values.
31. OpenAI content arrays: an array of two `text` parts is accepted, forwarded
    unchanged, and counted with each part counted separately (exact in-flight
    `tokens_reserved` checked; concatenating the parts would give a different
    count).
32. Unsupported content part: an `image_url` part returns 400
    `invalid_request` with a clear message naming the unsupported type; no
    permits are taken and the backend is untouched.
33. Context cap before admission with `TOKEN_BUDGET=0`: streaming and
    non-streaming reservations above `BACKEND_CONTEXT_TOKENS=100` return 413
    JSON `context_exceeded`, increment `context_rejected_total` (not
    `oversize_rejected_total`), take no permits, and leave backend `/stats`
    untouched; a reservation exactly at the cap still succeeds.
34. Context cap precedence: with `TOKEN_BUDGET=1000` and
    `BACKEND_CONTEXT_TOKENS=500`, a 600-token reservation hits the context cap
    first and counts separately; a 400-token reservation succeeds.
35. Non-streaming variants and metrics: `stream:false`, absent `stream`, and
    `stream:null` return JSON completions with usage; `stream:true` still
    returns SSE. Usage, estimation-error, and waste metrics match streaming
    semantics exactly.
36. Non-streaming forwarding (capturing backend): absent/null/false/non-boolean
    `stream` values are forwarded unchanged without adding `stream_options`,
    `max_tokens` is set, `max_completion_tokens` is removed; backend 201 status,
    custom `Content-Type`, and JSON body are passed through unchanged and count
    as completed.
37. Non-streaming missing usage: a 2xx JSON response without `usage` passes
    through unchanged and increments `usage_missing_total`, leaving
    estimation/waste metrics at zero.
38. Non-streaming non-2xx: a faulted 503 JSON response passes status,
    content type, and body through unchanged, counts as `upstream_error_total`,
    leaves usage metrics untouched, and frees the slot for reuse.
39. Non-streaming response too large: a body exceeding `MAX_RESPONSE_BYTES`
    returns 502 JSON `response_too_large`, counts as `upstream_error_total`,
    releases the slot, and leaves the slot reusable.
40. Non-streaming total deadline: one `NONSTREAM_TIMEOUT_MS` deadline covers
    both delayed headers and a stalled body (checked against a header delay and
    a body stall after 200 ms headers), returns 504 JSON `backend_timeout`,
    counts `timeout_total`, and releases capacity; the slot is reusable.
41. Non-streaming client disconnect: aborting the client while the JSON body is
    still buffering cancels the mock request promptly, counts
    `cancelled_total`, releases the slot, and leaves it immediately reusable.
42. Dashboard opt-in route: with the default `dashboard: false` settings,
    `GET /dashboard` returns 404; with `dashboard: true` it returns 200
    `text/html`, the embedded page includes the chart and the `10 small`,
    `3 large`, and `1 oversize` buttons, and its script polls `/metrics`.
43. Configured limits in `/metrics`: the default initial snapshot reports
    `max_concurrent=2`, `max_queue=3`, `token_budget=0`,
    `backend_context_tokens=0`; a gateway configured with 2/5/4096/2048 reports
    those exact limit fields while `tokens_reserved=0` and
    `tokens_available=4096`.

Gateway unit tests additionally cover config defaults/overrides/validation
(including `DASHBOARD` defaulting off and enabling only for trimmed `1`),
(including `QUEUE_WAIT_TIMEOUT_MS` and `SCHEDULER_AGING_MS`, including `0` and
invalid values; `BACKEND_CONTEXT_TOKENS` and `BACKEND_PARALLEL` validation,
including a context cap above `TOKEN_BUDGET`, equality, and context cap with
`TOKEN_BUDGET=0`; the tokenizer policy refusing limits without a tokenizer,
accepting explicit `ALLOW_APPROX_TOKENIZER=1` only, accepting an explicit
`TOKENIZER_PATH`, and not refusing when both limits are `0`; and the new
1024/2048 output defaults plus timeout/response-cap parsing), enforcement of
the tokenizer policy again in `build_state` for directly constructed `Config`
values, the pure scheduler core (HOL skip-ahead vs aging=0 strict FIFO,
aging barrier and single barrier count, no grants past an aged unfit barrier,
bounded starvation simulation, cancel of an aged head unblocking followers,
`max_queue=0` and `TooLarge` precedence, zero-budget reservation normalization,
release clamping with `false` return on double release, and deterministic
pseudo-random submit/release/cancel/dispatch invariant sequences including the
work-conserving and barrier no-jump assertions after every dispatch), limiter
actor behavior (admitted-only accounting, immediate `TooLarge` even with a full
queue, queue wait timeouts for slot and token waits with no outcome and
`queue_timeout_total` incremented, token gauges, cancel-race stress of 200 tasks
over three rounds restoring the full budget and all slots with `in_flight == 0`
and `queued == 0`, dropping a raw `Grant` without a `SlotPermit` returning
capacity, and a closed reply before grant returning capacity and continuing
dispatch), scheduler metrics (including separate `oversize_rejected_total` and
`context_rejected_total` counters), token counters, and `/healthz` liveness
(`200 ok` then `503 scheduler_stopped` after the test-only actor stop hook).
Mock unit tests cover config defaults/overrides/validation (including
`SIM_PARALLEL`, `SIM_DECODE_TPS`, `SIM_PREFILL_TPS`, and `KV_POOL_TOKENS`) and
the shared KV pool accounting: start reservation, growth, peak, rejection
without changing usage, release and reuse, cancellation freeing prompt plus
generated tokens, and unbounded-pool tracking. `loadgen` unit tests cover CLI
parsing and output-path resolution, three-letter prompt/tag invariants,
deterministic seeded schedules and mix parsing, nearest-rank percentiles, and
summary counts/rates/error codes/goodput; runner tests cover SSE
token/usage/`[DONE]` parsing, malformed data lines, and JSON error-code
extraction.

## Uncertainties / limitations

- **Not solved yet:**
  - **No per-tenant fairness (Stage 3b):** the scheduler is one global wait
    queue with skip-ahead and aging. It prevents starvation of large requests
    and head-of-line blocking, but there are no per-tenant quotas, weights, or
    isolation; one tenant's burst can still occupy most slots/tokens/queue
    capacity up to the aging barrier.
  - **`tokens_available` can briefly lag between grant and `SlotPermit`
    creation:** the scheduler deducts capacity when it grants, then sends the
    `Grant` through a oneshot; `in_flight`/`tokens_reserved` (and therefore
    `tokens_available = TOKEN_BUDGET - tokens_reserved`) are updated when
    `acquire_with_reservation` receives the grant and builds `SlotPermit`. For
    a brief window metrics can report more available tokens than the scheduler
    will actually admit. Metrics are point-in-time snapshots; tests poll
    settled state.
  - **Unbounded command channel:** the actor's mpsc channel is unbounded so
    command sends never block inside the actor's loop (including
    `Grant::drop`'s `Release`). Waiters are bounded by `max_queue`, but under
    extreme load commands for immediate admissions/releases/cancellations can
    queue in memory without backpressure; command volume is tied to live
    request activity.
  - **Lazy aging evaluation:** aging and barriers are evaluated when the actor
    processes a command and runs `dispatch`, not by a timer. Capacity only
    changes on commands, so this does not delay a grant that could otherwise
    happen, but `aged_barrier_total` increments on the first command after a
    waiter crosses the aging threshold.
- **Reservation enforcement relies on backend honoring `max_tokens`:** the
  gateway always forwards `max_tokens = output_cap` (clamped, defaulted) and
  removes `max_completion_tokens`, so a conforming backend cannot exceed the
  reserved output cap. A hostile/buggy backend that ignores `max_tokens` could
  still emit more tokens than reserved, which would show up as negative
  `reservation_waste_total`.
- **Output-limit precedence:** when both `max_tokens` and
  `max_completion_tokens` are present, `max_tokens` wins; both are validated
  and only `max_tokens` is forwarded. `null` values are treated as absent.
- **Tool counting shape:** a `tools` array is counted using the compact JSON
  serialization of the parsed JSON value, with no additional per-tool overhead.
  Non-array `tools` values are not counted (and are forwarded unchanged).
  Tool-call messages count each call's `function.name` and
  `function.arguments` string separately; other tool-call fields (such as
  `id`/`type`) are not counted, and malformed tool-call entries are rejected
  with 400 `invalid_request`.
- **Message content shape:** string `content`, content arrays containing only
  `text` parts, and assistant `tool_calls` messages with `content: null` or
  omitted content are supported. Non-`text` content parts (including
  `image_url`) are rejected with 400 `invalid_request`; multimodal inputs are
  not proxied or counted yet.
- **Health check scope:** `/healthz` reports scheduler actor liveness only; it
  does not probe backend connectivity or tokenizer health. If the actor stops
  or panics, `/healthz` returns 503 `scheduler_stopped` and the monitor logs
  the failure at error level.
- **`MAX_QUEUE=0` token rejection code:** when a request does not fit in
  never-wait mode, the response reuses 429 `queue_full` even though the queue
  itself is not full. A dedicated code was outside this stage's scope.
- **Queue timeout and `MAX_QUEUE=0`:** never-wait mode does not enqueue and
  does not wait, so `QUEUE_WAIT_TIMEOUT_MS` does not apply there; its only
  admission failures are `queue_full` (429) and `TooLarge` (413).
- **Non-2xx upstream bodies:** they are streamed through unchanged and the
  upstream status is passed through; the gateway does not synthesize an error
  body or rewrite the status. Usage metrics and `usage_missing_total` are
  intentionally untouched; the release is counted as `upstream_error_total` on
  normal EOF.
- **Usage parsing assumptions:** usage is read from line-oriented SSE
  `data:` lines, only the latest valid usage object is kept, and single lines
  over 64 KiB disable tracking for that response. If a backend emits usage in
  a non-standard format or after `[DONE]` without a trailing newline, it is
  treated as missing usage (`usage_missing_total`).
- **Slot-only mode still runs Stage 2/2.5 accounting:** request buffering,
  validation, token counting (including tools), `max_tokens` rewriting,
  streaming `stream_options.include_usage`, usage parsing, and
  estimation/waste metrics are active even when `TOKEN_BUDGET=0`. Only
  token-based admission and the token gauges are disabled.
- **Body buffering replaces Stage 1.5 request streaming:** request bodies are
  now buffered up to `MAX_BODY_BYTES` (default 1 MiB) before forwarding, which
  is required for validation and token counting. There is no early
  `Content-Length` rejection; the limit is enforced while reading chunks.
- **Tokenizer resource/thread-safety:** `HfTokenCounter` assumes the loaded
  `tokenizers::Tokenizer` is `Send + Sync` and shares it across blocking tasks.
  Encoding failures fall back to the approximate count with a warning rather
  than failing the request.
- **Client-visible idle errors:** an idle timeout happens after 200 headers were
  sent, so it is surfaced by aborting the streamed body rather than a JSON error
  response. Clients must treat a truncated body/stream error as a failed
  completion.
- **Idle timer under backpressure:** the idle deadline is polled from
  `GuardedStream::poll_next`; if a very slow downstream client causes hyper to
  stop polling the response body, the idle timer is paused along with the
  upstream stream. Slow-client write timeouts are outside scope.
- **Upstream cancellation mechanism:** header-timeout cancellation relies on
  dropping reqwest's `send()` future; idle/disconnect cancellation relies on
  dropping the reqwest response stream. Both are verified against the mock in
  the acceptance tests.
- **No TLS:** reqwest is built with `default-features = false` and only
  `stream` + `json`, so `BACKEND_URL` is validated as `http://` only.
- **Mock interface names:** env names, request override/fault-injection fields
  (`token_delay_ms`, `token_count`, `stream`, `header_delay_ms`,
  `stall_after_tokens`, `status_code`), streaming/non-streaming response shapes,
  usage chunk shape, and `/stats` field names were chosen here because the task
  did not prescribe them. The mock's request parser accepts `stream` as
  absent/null/boolean; a non-boolean non-`true` `stream` value (handled as
  non-streaming by the gateway) is covered with a generic capturing backend
  instead. Its non-streaming `stall_after_tokens` path never yields the JSON
  body, including when the limit is at or above `token_count`.
- **Non-streaming memory and timing:** the gateway buffers the entire
  non-streaming response body up to `MAX_RESPONSE_BYTES` (default 8 MiB) in
  memory, so peak memory scales with concurrent non-streaming requests times
  that cap (plus request buffering). The `NONSTREAM_TIMEOUT_MS` deadline starts
  after admission and excludes queue wait, which is bounded by
  `QUEUE_WAIT_TIMEOUT_MS`. Non-streaming responses have no incremental idle
  timeout; they rely on that single total deadline.
- **`BACKEND_PARALLEL` is advisory:** it is validated against
  `MAX_CONCURRENT` at startup but is not sent to the backend and is not used by
  the scheduler. It only prevents configuring more gateway concurrency than the
  operator declares the backend can run.
- **Tokenizer policy residual risk:** `ALLOW_APPROX_TOKENIZER=1` makes startup
  possible without an exact tokenizer but does not fix `ApproxCounter`'s
  under-counting; it is an explicit opt-in and logs at error level. Even an
  exact `TOKENIZER_PATH` counts the gateway's own prompt representation
  (`PER_MESSAGE_OVERHEAD` per message, tool JSON counting) rather than the
  backend's chat template, so small estimation errors versus backend usage
  remain possible.
- **Queued/waiting disconnect detection:** relies on hyper dropping the handler
  future when the client connection closes while the handler awaits admission.
  Exercised by aborting reqwest tasks over HTTP/1.1.
- **Stage 7 dashboard scope/limitations:** the built-in UI is a single static
  page served only with `DASHBOARD=1`; it has no authentication, authorization,
  persistence, or JS framework/build step, and should be treated as a local
  operator demo rather than a production console. The 60-second chart history
  lives only in the open browser tab (resets on reload; no server-side history),
  and `/metrics` itself remains a point-in-time snapshot. The demo buttons use
  fixed request sizes and `ALLOW_APPROX_TOKENIZER=1` defaults tailored to
  `bench/demo.ps1`; exact rejection counts depend on timing and the browser's
  per-origin connection limit. Demo request rows are client-side only and are
  lost on reload.
- **Metrics snapshots:** counters are independent atomics; a snapshot is
  point-in-time, not a cross-counter transaction. Tests poll `/metrics` until
  the expected settled state before asserting sums.
- **Simulator fidelity (Stage 5a):** the simulator's decode-rate table combines
  one machine's Config B (1-2 streams) and Config C (3-4 streams) Ollama E3
  runs. It models parallel slots, shared KV, prefill/decode timing, and
  rejection/abort, but not continuous batching, backend-internal scheduling,
  prefix caching, context shift, KV preemption, GPU/kernel variability, or host
  contention. `SIM_PREFILL_TPS=1500` is a rough figure from the uncached E4
  probe runs (about 1.4-1.8k tok/s), not a separately calibrated prefill model.
  Decode rates are indexed only by active stream count and hold the last
  configured entry beyond the list (no interpolation or extrapolation). Timing
  uses per-token sleeps, so timer wakeup jitter and stream write backpressure
  affect observed times.
- **Simulator KV no-preemption:** prompt KV is checked only after a slot is
  granted, and growth failure aborts the response mid-stream rather than
  preempting another request. A prompt that does not fit at start returns 500
  `kv_pool_exhausted` even if a running request would eventually free enough
  KV. This differs from real vLLM-style preemption and can produce failures a
  preempting server would avoid.
- **Mock token accounting is word-based:** prompt tokens in sim mode (and
  `usage.prompt_tokens`) are whitespace-separated words, not model tokens. The
  loadgen's three-letter-word prompts make chars/4 match that count, but real
  tokenizers and chat templates are not represented.
- **loadgen scope/limits:** single-process load generator with open-loop
  planned arrivals; if the host cannot spawn/send at the planned times,
  `send_ms` records the actual send time rather than the planned time. There
  are no retries, no TLS (`http://` only), only chat-completions streaming,
  and a 17,576-request unique-tag limit per run (scheduling more fails).
  Success requires `[DONE]` plus a usage chunk; latency percentiles exclude
  rejected/failed requests; `wall_s` includes drain after the arrival window,
  so goodput includes idle tail time when the system is not saturated. Error
  bodies are read up to 64 KiB; SSE lines over 1 MiB fail the request.
- **Simulator benchmark methodology (Stage 5a/5a.2):** calibration (when not
  skipped) is one 20 s direct-mode run with seed 1; its capacity estimate
  (successful requests / `wall_s`) sets the offered rate ladder for all modes.
  The Stage 5a.2 sweep skipped calibration and used explicit offered rates.
  Runs use fresh processes on loopback ports on one Windows host with
  PowerShell 5.1, one run at a time, and fixed seeds so offered schedules match
  across modes; the gateway and mock still share host CPU/timer resources. The
  summaries report facts and min-max over three seeds only, not confidence
  intervals or causal attribution.
- **Aging sweep scope (Stage 5a.2):** the sweep covers five modes at two
  offered rates with three seeds and 300 s runs on the calibrated simulator.
  The summary pools latency across seeds using nearest-rank percentiles and
  requires at least 20 / 100 successful observations for p95/p99 (otherwise
  `-`); gateway scheduler counters are run-level, not per-class. Results are
  descriptive min-max ranges without confidence intervals or causal
  attribution, and the simulator-fidelity limitations above apply. In these
  300 s runs with 60 s queue-wait timeout, `hybrid-aging-600000` recorded zero
  `aged_barrier_total`.
- **Ollama benchmark scope (Stage 5b):** measurements cover one `qwen3:4b`
  instance at 100% GPU / context 4096 on one host, one fixed gateway
  configuration, 18 runs of 180 s, and three seeds. Runs were serial against
  the same Ollama server; direct and gateway modes each used one loadgen
  process per run (gateway mode with a fresh gateway per run). The summary
  reports descriptive counts and per-seed ranges, not confidence intervals or
  causal claims. `ALLOW_APPROX_TOKENIZER=1` was used without an exact
  tokenizer, so the gateway logged the startup error-level approximate-counter
  message; observed `usage.prompt_tokens` came from Ollama.
- **Oversize sample and threshold (Stage 5b):** the 5% oversize mix produced
  only 3 oversize requests per mode, so silent-truncation and 413 outcomes are
  descriptive and not precise rate estimates. Silent truncation is defined
  solely as an HTTP 200 with `usage.prompt_tokens < 4500` (90% of the
  configured 5000-word target; direct runs reported 4095); the threshold does
  not identify backend internals or prove what was dropped.
- **Empty-content metric (Stage 5b):** `saw_content` is client-visible
  streaming content: a successful response with no non-empty `delta.content`
  chunk is counted as empty even if reasoning deltas arrived or
  `completion_tokens` was nonzero. This measures a client-visible outcome only
  and does not inspect hidden reasoning, finish reasons, or establish why
  content was empty.
- **Stage 5b coverage gaps:** only streaming (`stream: true`) chat completions
  were exercised, so non-streaming paths, tools, content arrays, and
  multimodal input were not tested against the real backend. The model and
  context configuration were fixed to the measured Ollama setup; other
  models, backend parallelism, contexts, and hosts were not swept.
