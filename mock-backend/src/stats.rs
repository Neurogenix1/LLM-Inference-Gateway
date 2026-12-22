use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use serde::Serialize;

/// Tracks how many mock completion streams are currently active and the highest
/// value ever observed. Used by tests to verify the gateway never exceeds its
/// configured upstream concurrency.
///
/// The same stats object also owns the shared KV-token accounting used by
/// calibrated simulation mode: `kv_used` is the sum of prompt tokens plus
/// generated tokens held by running requests, `kv_peak` is the high-water
/// mark, and `kv_failures` counts prompt-start and mid-stream growth failures.
#[derive(Debug, Default)]
pub struct Stats {
    current: AtomicUsize,
    max_observed: AtomicUsize,
    kv_used: AtomicU64,
    kv_peak: AtomicU64,
    kv_failures: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct StatsSnapshot {
    pub current: usize,
    pub max_observed: usize,
    pub kv_used: u64,
    pub kv_peak: u64,
    pub kv_failures: u64,
}

/// Marker returned when the shared KV pool cannot satisfy an allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KvExhausted;

impl Stats {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks one request as active. The returned guard decrements `current`
    /// when dropped, so moving it into the response stream makes the count
    /// follow the actual lifetime of the stream, including client disconnects.
    pub fn enter(self: &Arc<Self>) -> ConcurrencyGuard {
        let current = self.current.fetch_add(1, Ordering::SeqCst) + 1;
        // `fetch_max` is monotonic: concurrent requests racing here can only
        // raise the high-water mark, never overwrite it with a smaller value.
        self.max_observed.fetch_max(current, Ordering::SeqCst);

        ConcurrencyGuard {
            stats: Arc::clone(self),
        }
    }

    /// Reserves `tokens` in the shared KV pool. A limit of zero means
    /// unbounded; usage and peak are still tracked so `/stats` stays useful.
    /// On failure `kv_failures` is incremented and `kv_used` is unchanged.
    pub fn try_acquire_kv(
        self: &Arc<Self>,
        tokens: u64,
        limit: u64,
    ) -> Result<KvGuard, KvExhausted> {
        if self.try_allocate_kv(tokens, limit).is_err() {
            return Err(KvExhausted);
        }
        Ok(KvGuard {
            stats: Arc::clone(self),
            held: tokens,
        })
    }

    fn try_allocate_kv(&self, tokens: u64, limit: u64) -> Result<(), KvExhausted> {
        if limit == 0 {
            let previous = self.kv_used.fetch_add(tokens, Ordering::SeqCst);
            let new_used = previous.saturating_add(tokens);
            self.kv_peak.fetch_max(new_used, Ordering::SeqCst);
            return Ok(());
        }

        loop {
            let used = self.kv_used.load(Ordering::SeqCst);
            let Some(new_used) = used.checked_add(tokens) else {
                self.kv_failures.fetch_add(1, Ordering::SeqCst);
                return Err(KvExhausted);
            };
            if new_used > limit {
                self.kv_failures.fetch_add(1, Ordering::SeqCst);
                return Err(KvExhausted);
            }
            if self
                .kv_used
                .compare_exchange(used, new_used, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                self.kv_peak.fetch_max(new_used, Ordering::SeqCst);
                return Ok(());
            }
        }
    }

    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            current: self.current.load(Ordering::SeqCst),
            max_observed: self.max_observed.load(Ordering::SeqCst),
            kv_used: self.kv_used.load(Ordering::SeqCst),
            kv_peak: self.kv_peak.load(Ordering::SeqCst),
            kv_failures: self.kv_failures.load(Ordering::SeqCst),
        }
    }
}

pub struct ConcurrencyGuard {
    stats: Arc<Stats>,
}

impl Drop for ConcurrencyGuard {
    fn drop(&mut self) {
        self.stats.current.fetch_sub(1, Ordering::SeqCst);
    }
}

/// RAII lease for tokens held in the shared KV pool. Dropping it (normal
/// completion, error abort, or client cancel) frees exactly the tokens still
/// held by this request, including every generated token grown since start.
pub struct KvGuard {
    stats: Arc<Stats>,
    held: u64,
}

impl KvGuard {
    /// Reserves one more token for a newly generated decode token. On failure
    /// the failure counter is incremented and the lease is unchanged.
    pub fn grow_one(&mut self, limit: u64) -> Result<(), KvExhausted> {
        self.stats.try_allocate_kv(1, limit)?;
        self.held = self.held.saturating_add(1);
        Ok(())
    }

    pub fn held(&self) -> u64 {
        self.held
    }
}

impl Drop for KvGuard {
    fn drop(&mut self) {
        if self.held > 0 {
            self.stats.kv_used.fetch_sub(self.held, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kv_pool_tracks_start_growth_peak_failure_and_release() {
        let stats = Arc::new(Stats::new());
        let limit = 10;

        let mut first = stats
            .try_acquire_kv(6, limit)
            .expect("six tokens fit an empty ten-token pool");
        assert_eq!(first.held(), 6);
        let after_first = stats.snapshot();
        assert_eq!(after_first.kv_used, 6);
        assert_eq!(after_first.kv_peak, 6);
        assert_eq!(after_first.kv_failures, 0);

        assert_eq!(stats.try_acquire_kv(5, limit).err(), Some(KvExhausted));
        let after_reject = stats.snapshot();
        assert_eq!(after_reject.kv_used, 6);
        assert_eq!(after_reject.kv_peak, 6);
        assert_eq!(after_reject.kv_failures, 1);

        first.grow_one(limit).expect("7 <= 10");
        first.grow_one(limit).expect("8 <= 10");
        first.grow_one(limit).expect("9 <= 10");
        first.grow_one(limit).expect("10 <= 10");
        assert_eq!(first.held(), 10);
        assert_eq!(stats.snapshot().kv_used, 10);
        assert_eq!(stats.snapshot().kv_peak, 10);

        assert_eq!(first.grow_one(limit).err(), Some(KvExhausted));
        let after_growth_failure = stats.snapshot();
        assert_eq!(after_growth_failure.kv_used, 10);
        assert_eq!(after_growth_failure.kv_failures, 2);

        drop(first);
        let after_release = stats.snapshot();
        assert_eq!(after_release.kv_used, 0);
        assert_eq!(after_release.kv_peak, 10);
        assert_eq!(after_release.kv_failures, 2);

        let full = stats
            .try_acquire_kv(10, limit)
            .expect("full capacity is reusable after release");
        assert_eq!(full.held(), 10);
        assert_eq!(stats.snapshot().kv_used, 10);
    }

    #[test]
    fn cancel_frees_all_prompt_and_generated_tokens() {
        let stats = Arc::new(Stats::new());
        let limit = 12;
        let mut cancelled = stats.try_acquire_kv(5, limit).expect("prompt tokens fit");
        cancelled
            .grow_one(limit)
            .expect("first generated token fits");
        cancelled
            .grow_one(limit)
            .expect("second generated token fits");
        assert_eq!(cancelled.held(), 7);
        assert_eq!(stats.snapshot().kv_used, 7);

        // Simulates a client disconnect: dropping the lease frees the poll.
        drop(cancelled);
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.kv_used, 0);
        assert_eq!(snapshot.kv_peak, 7);
        assert_eq!(snapshot.kv_failures, 0);

        let next = stats
            .try_acquire_kv(12, limit)
            .expect("all tokens are available after cancellation");
        assert_eq!(stats.snapshot().kv_used, 12);
        drop(next);
        assert_eq!(stats.snapshot().kv_used, 0);
        assert_eq!(stats.snapshot().kv_peak, 12);
    }

    #[test]
    fn unlimited_pool_still_tracks_used_peak_and_failures() {
        let stats = Arc::new(Stats::new());
        let mut lease = stats.try_acquire_kv(4, 0).expect("zero limit is unbounded");
        lease.grow_one(0).expect("unbounded growth succeeds");
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.kv_used, 5);
        assert_eq!(snapshot.kv_peak, 5);
        assert_eq!(snapshot.kv_failures, 0);
        drop(lease);
        assert_eq!(stats.snapshot().kv_used, 0);
    }
}
