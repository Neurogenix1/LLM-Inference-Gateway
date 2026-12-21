# Stage 1.5 + Stage 2 + Stage 2.5 + Stage 3 + Stage 3.5 — LLM Inference Gateway notes

## Structure

```
Cargo.toml                      virtual workspace
gateway/
  src/config.rs                 env parsing and validation
  src/tokens.rs                 TokenCounter, ApproxCounter, HfTokenCounter
  src/scheduler.rs              pure scheduler core (no async/locking): wait queue,
                                skip-ahead + aging barrier, clamped release, capacity,
                                work-conserving, and barrier invariants
  src/limiter.rs                single scheduler actor over unbounded mpsc, Grant,
                                SlotPermit, CancelGuard, wait timeout, liveness and
                                actor-exit/panic error logging
  src/metrics.rs                atomic counters/gauges, SlotOutcome, queue timeout and
                                scheduler metrics, JSON snapshot
  src/proxy.rs                  body buffering/validation, OpenAI message handling
                                (tool_calls, content arrays), token counting incl.
                                tools, max_tokens rewriting, forwarding, header/idle
                                timeouts, GuardedStream, usage tracker, upstream status
                                classification, errors
  src/lib.rs                    AppState, router, serve(), honest /healthz
  src/main.rs                   gateway binary
  tests/acceptance.rs           integration tests against the real routers
mock-backend/
  src/config.rs                 env defaults and validation
  src/stats.rs                  current / max-observed concurrency tracking
  src/stream.rs                 SSE completion stream, usage chunk, stall fault injection
  src/lib.rs                    router, handlers, header delay, status_code fault, prompt word
                                count, serve()
  src/main.rs                   mock-backend binary
```

## Running

```powershell
cargo run -p mock-backend
cargo run -p gateway
cargo test --workspace
```

Gateway env vars (defaults): `MAX_CONCURRENT=4`, `MAX_QUEUE=16`,
`BACKEND_URL=http://127.0.0.1:9000`, `PORT=8080`, `HEADER_TIMEOUT_MS=30000`,
`IDLE_TIMEOUT_MS=15000`, `QUEUE_WAIT_TIMEOUT_MS=10000`, `SCHEDULER_AGING_MS=2000`,
`TOKEN_BUDGET=0`, `DEFAULT_MAX_OUTPUT_TOKENS=256`, `MAX_OUTPUT_TOKENS=1024`,
`MAX_BODY_BYTES=1048576`, `TOKENIZER_PATH` (optional, unset),
`PER_MESSAGE_OVERHEAD=4`.

Validation at startup:

- Timeout values (`HEADER_TIMEOUT_MS`, `IDLE_TIMEOUT_MS`,
  `QUEUE_WAIT_TIMEOUT_MS`) must be integers of at least 1 ms; `0` is rejected
  because it would abort every request immediately.
- `SCHEDULER_AGING_MS` must be an integer >= 0 (`0` is valid and means strict
  FIFO; negative or non-integer values are rejected).
- `TOKEN_BUDGET` must be an integer from 0 to `u32::MAX` (further capped by
  `MAX_CAPACITY = usize::MAX >> 3` on smaller platforms). `0` (the default)
  disables token limiting (slot-only mode). `MAX_CONCURRENT` and `MAX_QUEUE`
  are positive/zero counts capped at `MAX_CAPACITY`, rejecting absurd values
  such as `usize::MAX`.
- `DEFAULT_MAX_OUTPUT_TOKENS` and `MAX_OUTPUT_TOKENS` must be at least 1. The
  default may be configured above the cap; it is clamped per request.
- `MAX_BODY_BYTES` must be at least 1. `PER_MESSAGE_OVERHEAD` may be 0.
- `TOKENIZER_PATH` is trimmed; an empty value is treated as unset. When set,
  the tokenizer file is loaded at router startup and an invalid/unreadable file
  fails startup. When unset, a warning is logged and `ApproxCounter` is used.

Mock-backend env vars (defaults): `PORT=9000`, `TOKEN_DELAY_MS=50`,
`TOKEN_COUNT=5`. A request can override them with JSON fields `token_delay_ms`
and `token_count`; `max_tokens` is accepted as a fallback for `token_count`.
Fault-injection fields:

- `header_delay_ms` — wait this long after reading the request, before sending
  response headers. The mock's concurrency guard is held during the delay and
  is released if the caller cancels the request.
- `stall_after_tokens` — emit this many tokens, then stop producing data while
  keeping the connection open (no more chunks, no finish chunk, no usage chunk,
  no `[DONE]`). The concurrency guard stays held until the caller drops the
  connection.
- `status_code` — return this HTTP status code instead of 200. The normal SSE
  body (tokens, finish chunk, usage chunk, `[DONE]`) is still streamed
  unchanged. Invalid codes fall back to 200.

Each token is an OpenAI-style `chat.completion.chunk` containing `tok{i} `,
followed by a finish chunk, a final usage chunk (`choices: []`,
`usage: {prompt_tokens, completion_tokens}`), and `data: [DONE]`.
`prompt_tokens` is the number of whitespace-separated words across all message
contents; `completion_tokens` is the number of tokens actually emitted.
The gateway always rewrites `stream_options.include_usage = true`, but the mock
emits the usage chunk unconditionally.

Endpoints:

- `POST /v1/chat/completions` — buffered/validated request, streamed passthrough.
- `GET /healthz` — honest scheduler liveness: `200 {"status":"ok"}` while the
  limiter actor can receive commands; `503
  {"status":"unavailable","reason":"scheduler_stopped"}` once the actor has
  stopped or panicked.
- `GET /metrics` — JSON snapshot with the fields listed under Metrics below.
- Mock `GET /stats` — `{"current":0,"max_observed":0}` (high-water mark since start).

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
  exceed protects nothing. `stream_options.include_usage = true` is set
  (preserving other `stream_options` keys; a non-object value is replaced).
  All other request fields, including `tools`, are forwarded unchanged.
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
- `usage_missing_total`: completed 2xx responses whose stream ended normally
  but contained no valid usage object.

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
  counts 503 queue-wait timeouts only; oversize 413s count in
  `oversize_rejected_total`. None of these are slot releases and none affect
  the four outcome counters.
- Usage/estimation/waste metrics are recorded only on normal EOF of a 2xx
  upstream response (classified `Completed`), before the slot is released, so
  once `in_flight` settles the usage metrics are settled too. Error, timeout,
  cancellation, and non-2xx paths never attribute partial usage and never
  increment `usage_missing_total`.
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
  (required for validation, reservation enforcement, and `stream_options`);
  the response uses `Body::from_stream`. Backend status (including non-2xx),
  `Content-Type`, and `Cache-Control` are passed through. Connection setup has
  a fixed 5 s connect timeout in addition to the header/idle timeouts.
- **Mock concurrency:** a guard is created at request start (before any header
  delay) and moved into the SSE stream state, so `/stats` `current` follows the
  real request lifetime and drops when a caller disconnects or cancels.

## Acceptance tests

`gateway/tests/acceptance.rs` starts the real mock and gateway routers on
ephemeral loopback ports and covers (with short tens-of-ms timeouts for timeout
cases). Unless noted, tests use slot-only mode (`TOKEN_BUDGET=0`):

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

Gateway unit tests additionally cover config defaults/overrides/validation
(including `QUEUE_WAIT_TIMEOUT_MS` and `SCHEDULER_AGING_MS`, including `0` and
invalid values), the pure scheduler core (HOL skip-ahead vs aging=0 strict FIFO,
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
dispatch), scheduler metrics, token counters, and `/healthz` liveness
(`200 ok` then `503 scheduler_stopped` after the test-only actor stop hook).
Mock unit tests cover config defaults/overrides/validation.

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
  `stream_options.include_usage`, usage parsing, and estimation/waste metrics
  are active even when `TOKEN_BUDGET=0`. Only token-based admission and the
  token gauges are disabled.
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
  (now including `status_code`), usage chunk shape, and `/stats` field names
  were chosen here because the task did not prescribe them.
- **Queued/waiting disconnect detection:** relies on hyper dropping the handler
  future when the client connection closes while the handler awaits admission.
  Exercised by aborting reqwest tasks over HTTP/1.1.
- **Metrics snapshots:** counters are independent atomics; a snapshot is
  point-in-time, not a cross-counter transaction. Tests poll `/metrics` until
  the expected settled state before asserting sums.
