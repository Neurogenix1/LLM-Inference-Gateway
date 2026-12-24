use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use serde::Serialize;

/// Why a held upstream slot was released. Every `SlotPermit` records exactly
/// one of these when it is released, including implicit drops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotOutcome {
    /// A 2xx upstream response stream reached normal EOF.
    Completed,
    /// Client disconnected before a terminal stream event (or the handler was
    /// cancelled before it could classify the release).
    Cancelled,
    /// Upstream connection failed, the upstream response stream errored, or
    /// the upstream returned a non-2xx HTTP status (whose body is still
    /// streamed through unchanged; classified on normal EOF).
    UpstreamError,
    /// Response headers or stream chunks exceeded their timeout.
    Timeout,
}

/// Process-wide gateway counters. Gauges are updated by RAII guards in the
/// limiter and proxy, so every admitted request is counted exactly once.
/// `in_flight` counts admitted/running requests only; `queued` counts requests
/// waiting for admission (slot and/or tokens).
#[derive(Debug, Default)]
pub struct Metrics {
    in_flight: AtomicUsize,
    queued: AtomicUsize,
    rejected_total: AtomicU64,
    queue_timeout_total: AtomicU64,
    skipped_ahead_total: AtomicU64,
    aged_barrier_total: AtomicU64,
    admission_wait_ms_sum: AtomicU64,
    admission_wait_count: AtomicU64,
    admission_wait_ms_max: AtomicU64,
    completed_total: AtomicU64,
    cancelled_total: AtomicU64,
    upstream_error_total: AtomicU64,
    timeout_total: AtomicU64,
    /// Tokens currently reserved by admitted requests (slot guards holding
    /// token permits). Always 0 when token limiting is disabled.
    tokens_reserved: AtomicU64,
    /// Configured token budget; immutable after construction. Zero means token
    /// limiting is disabled and `tokens_available` is reported as zero.
    token_budget: u64,
    /// Configured slot and queue limits; immutable after construction and
    /// exposed in snapshots so the dashboard can draw usage bars.
    max_concurrent: usize,
    max_queue: usize,
    /// Configured per-request context cap; immutable after construction. Zero
    /// means the cap is disabled.
    backend_context_tokens: usize,
    /// 413 rejections for either an oversized body or a reservation that can
    /// never fit in the token budget.
    oversize_rejected_total: AtomicU64,
    /// 413 rejections for a reservation exceeding BACKEND_CONTEXT_TOKENS.
    context_rejected_total: AtomicU64,
    prompt_estimate_error_count: AtomicU64,
    /// Signed sum of (estimated prompt tokens - actual prompt tokens).
    prompt_estimate_error_sum: AtomicI64,
    /// Sum of absolute prompt estimation errors.
    prompt_estimate_error_abs_sum: AtomicU64,
    /// Signed sum of (reservation - actual prompt - actual completion tokens).
    reservation_waste_total: AtomicI64,
    usage_missing_total: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MetricsSnapshot {
    pub in_flight: usize,
    pub queued: usize,
    pub rejected_total: u64,
    pub queue_timeout_total: u64,
    pub skipped_ahead_total: u64,
    pub aged_barrier_total: u64,
    pub admission_wait_ms_sum: u64,
    pub admission_wait_count: u64,
    pub admission_wait_ms_max: u64,
    pub completed_total: u64,
    pub cancelled_total: u64,
    pub upstream_error_total: u64,
    pub timeout_total: u64,
    pub tokens_reserved: u64,
    pub tokens_available: u64,
    pub oversize_rejected_total: u64,
    pub context_rejected_total: u64,
    pub prompt_estimate_error_count: u64,
    pub prompt_estimate_error_sum: i64,
    pub prompt_estimate_error_abs_sum: u64,
    pub reservation_waste_total: i64,
    pub usage_missing_total: u64,
    /// Configured limits copied into every snapshot so clients can render
    /// usage ratios without reading process configuration separately.
    pub max_concurrent: usize,
    pub max_queue: usize,
    pub token_budget: u64,
    pub backend_context_tokens: usize,
}

impl Metrics {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates metrics for a gateway with the given token budget. A budget of
    /// zero disables token limiting; `tokens_available` then stays zero.
    pub fn with_token_budget(token_budget: u32) -> Self {
        Self {
            token_budget: u64::from(token_budget),
            ..Self::default()
        }
    }

    /// Creates metrics that also report the configured slot, queue, token, and
    /// per-request context limits in snapshots.
    pub fn with_limits(
        max_concurrent: usize,
        max_queue: usize,
        token_budget: u32,
        backend_context_tokens: usize,
    ) -> Self {
        Self {
            max_concurrent,
            max_queue,
            token_budget: u64::from(token_budget),
            backend_context_tokens,
            ..Self::default()
        }
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        // Relaxed is sufficient: each counter is independent and a snapshot is
        // only a point-in-time observation, not a cross-counter transaction.
        let tokens_reserved = self.tokens_reserved.load(Ordering::Relaxed);
        MetricsSnapshot {
            in_flight: self.in_flight.load(Ordering::Relaxed),
            queued: self.queued.load(Ordering::Relaxed),
            rejected_total: self.rejected_total.load(Ordering::Relaxed),
            queue_timeout_total: self.queue_timeout_total.load(Ordering::Relaxed),
            skipped_ahead_total: self.skipped_ahead_total.load(Ordering::Relaxed),
            aged_barrier_total: self.aged_barrier_total.load(Ordering::Relaxed),
            admission_wait_ms_sum: self.admission_wait_ms_sum.load(Ordering::Relaxed),
            admission_wait_count: self.admission_wait_count.load(Ordering::Relaxed),
            admission_wait_ms_max: self.admission_wait_ms_max.load(Ordering::Relaxed),
            completed_total: self.completed_total.load(Ordering::Relaxed),
            cancelled_total: self.cancelled_total.load(Ordering::Relaxed),
            upstream_error_total: self.upstream_error_total.load(Ordering::Relaxed),
            timeout_total: self.timeout_total.load(Ordering::Relaxed),
            tokens_reserved,
            tokens_available: self.token_budget.saturating_sub(tokens_reserved),
            oversize_rejected_total: self.oversize_rejected_total.load(Ordering::Relaxed),
            context_rejected_total: self.context_rejected_total.load(Ordering::Relaxed),
            prompt_estimate_error_count: self.prompt_estimate_error_count.load(Ordering::Relaxed),
            prompt_estimate_error_sum: self.prompt_estimate_error_sum.load(Ordering::Relaxed),
            prompt_estimate_error_abs_sum: self
                .prompt_estimate_error_abs_sum
                .load(Ordering::Relaxed),
            reservation_waste_total: self.reservation_waste_total.load(Ordering::Relaxed),
            usage_missing_total: self.usage_missing_total.load(Ordering::Relaxed),
            max_concurrent: self.max_concurrent,
            max_queue: self.max_queue,
            token_budget: self.token_budget,
            backend_context_tokens: self.backend_context_tokens,
        }
    }

    pub(crate) fn inc_queued(&self) {
        self.queued.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn dec_queued(&self) {
        self.queued.fetch_sub(1, Ordering::Relaxed);
    }

    pub(crate) fn inc_in_flight(&self) {
        self.in_flight.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_rejected(&self) {
        self.rejected_total.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_queue_timeout(&self) {
        self.queue_timeout_total.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn add_skipped_ahead(&self, delta: u64) {
        if delta > 0 {
            self.skipped_ahead_total.fetch_add(delta, Ordering::Relaxed);
        }
    }

    pub(crate) fn add_aged_barriers(&self, delta: u64) {
        if delta > 0 {
            self.aged_barrier_total.fetch_add(delta, Ordering::Relaxed);
        }
    }

    /// Records one admitted request's admission wait in whole milliseconds.
    /// Immediate admission records 0; queued admission records grant time
    /// minus enqueue time.
    pub(crate) fn record_admission_wait(&self, wait: Duration) {
        let millis = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        self.admission_wait_ms_sum
            .fetch_add(millis, Ordering::Relaxed);
        self.admission_wait_count.fetch_add(1, Ordering::Relaxed);
        self.admission_wait_ms_max
            .fetch_max(millis, Ordering::Relaxed);
    }

    pub(crate) fn record_oversize_rejected(&self) {
        self.oversize_rejected_total.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_context_rejected(&self) {
        self.context_rejected_total.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn add_tokens_reserved(&self, tokens: u64) {
        self.tokens_reserved.fetch_add(tokens, Ordering::Relaxed);
    }

    /// Accounts for one slot release. The caller must invoke this before
    /// dropping the `Grant` (which sends `Release` to the scheduler actor) so
    /// `in_flight` and `tokens_reserved` are updated before the capacity can
    /// be reused, and must call it exactly once per permit.
    pub(crate) fn record_slot_release(&self, outcome: SlotOutcome, tokens_reserved: u64) {
        if tokens_reserved > 0 {
            self.tokens_reserved
                .fetch_sub(tokens_reserved, Ordering::Relaxed);
        }
        self.in_flight.fetch_sub(1, Ordering::Relaxed);

        let counter = match outcome {
            SlotOutcome::Completed => &self.completed_total,
            SlotOutcome::Cancelled => &self.cancelled_total,
            SlotOutcome::UpstreamError => &self.upstream_error_total,
            SlotOutcome::Timeout => &self.timeout_total,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// Records estimation error and reservation waste for one completed
    /// response whose backend reported usage. Arithmetic saturates into the
    /// snapshot types so hostile backend usage values cannot overflow.
    pub(crate) fn record_usage(
        &self,
        estimated_prompt_tokens: u64,
        reservation: u64,
        actual_prompt_tokens: u64,
        actual_completion_tokens: u64,
    ) {
        let error = i128::from(estimated_prompt_tokens) - i128::from(actual_prompt_tokens);
        let error_i64 = error.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        let abs_error = error.unsigned_abs().min(u128::from(u64::MAX)) as u64;

        let actual_total = i128::from(actual_prompt_tokens) + i128::from(actual_completion_tokens);
        let waste = i128::from(reservation) - actual_total;
        let waste_i64 = waste.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;

        self.prompt_estimate_error_count
            .fetch_add(1, Ordering::Relaxed);
        self.prompt_estimate_error_sum
            .fetch_add(error_i64, Ordering::Relaxed);
        self.prompt_estimate_error_abs_sum
            .fetch_add(abs_error, Ordering::Relaxed);
        self.reservation_waste_total
            .fetch_add(waste_i64, Ordering::Relaxed);
    }

    pub(crate) fn record_usage_missing(&self) {
        self.usage_missing_total.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_gauges_follow_reservations_and_budget() {
        let metrics = Metrics::with_limits(4, 16, 1000, 500);
        assert_eq!(metrics.snapshot().tokens_available, 1000);
        assert_eq!(metrics.snapshot().tokens_reserved, 0);
        assert_eq!(metrics.snapshot().max_concurrent, 4);
        assert_eq!(metrics.snapshot().max_queue, 16);
        assert_eq!(metrics.snapshot().token_budget, 1000);
        assert_eq!(metrics.snapshot().backend_context_tokens, 500);

        metrics.inc_in_flight();
        metrics.add_tokens_reserved(400);
        let reserved = metrics.snapshot();
        assert_eq!(reserved.tokens_reserved, 400);
        assert_eq!(reserved.tokens_available, 600);

        metrics.record_slot_release(SlotOutcome::Completed, 400);
        let released = metrics.snapshot();
        assert_eq!(released.tokens_reserved, 0);
        assert_eq!(released.tokens_available, 1000);
        assert_eq!(released.in_flight, 0);
        assert_eq!(released.completed_total, 1);
    }

    #[test]
    fn disabled_token_budget_reports_zero_available() {
        let metrics = Metrics::new();
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.tokens_available, 0);
        assert_eq!(snapshot.tokens_reserved, 0);
        assert_eq!(snapshot.max_concurrent, 0);
        assert_eq!(snapshot.max_queue, 0);
        assert_eq!(snapshot.token_budget, 0);
        assert_eq!(snapshot.backend_context_tokens, 0);
    }

    #[test]
    fn snapshot_preserves_configured_limits_without_reservations() {
        let metrics = Metrics::with_limits(2, 6, 4096, 2048);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.max_concurrent, 2);
        assert_eq!(snapshot.max_queue, 6);
        assert_eq!(snapshot.token_budget, 4096);
        assert_eq!(snapshot.tokens_available, 4096);
        assert_eq!(snapshot.backend_context_tokens, 2048);
    }

    #[test]
    fn usage_metrics_track_signed_estimation_error_and_waste() {
        let metrics = Metrics::new();
        metrics.record_usage(10, 266, 4, 6);
        metrics.record_usage(14, 34, 20, 1);
        metrics.record_usage_missing();

        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.prompt_estimate_error_count, 2);
        // (10 - 4) + (14 - 20) = 0
        assert_eq!(snapshot.prompt_estimate_error_sum, 0);
        // |6| + |-6| = 12
        assert_eq!(snapshot.prompt_estimate_error_abs_sum, 12);
        // (266 - 10) + (34 - 21) = 256 + 13 = 269
        assert_eq!(snapshot.reservation_waste_total, 269);
        assert_eq!(snapshot.usage_missing_total, 1);
    }

    #[test]
    fn scheduler_metrics_track_skips_barriers_and_admission_wait() {
        let metrics = Metrics::new();
        metrics.add_skipped_ahead(2);
        metrics.add_aged_barriers(1);
        metrics.record_admission_wait(Duration::ZERO);
        metrics.record_admission_wait(Duration::from_millis(35));
        metrics.record_admission_wait(Duration::from_millis(12));

        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.skipped_ahead_total, 2);
        assert_eq!(snapshot.aged_barrier_total, 1);
        assert_eq!(snapshot.admission_wait_count, 3);
        assert_eq!(snapshot.admission_wait_ms_sum, 47);
        assert_eq!(snapshot.admission_wait_ms_max, 35);
    }

    #[test]
    fn rejection_counters_are_separate() {
        let metrics = Metrics::new();
        metrics.record_oversize_rejected();
        metrics.record_context_rejected();
        metrics.record_context_rejected();

        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.oversize_rejected_total, 1);
        assert_eq!(snapshot.context_rejected_total, 2);
        assert_eq!(snapshot.rejected_total, 0);
        assert_eq!(snapshot.queue_timeout_total, 0);
    }
}
