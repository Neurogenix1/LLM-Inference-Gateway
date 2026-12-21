use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde::Serialize;

/// Tracks how many mock completion streams are currently active and the highest
/// value ever observed. Used by tests to verify the gateway never exceeds its
/// configured upstream concurrency.
#[derive(Debug, Default)]
pub struct Stats {
    current: AtomicUsize,
    max_observed: AtomicUsize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct StatsSnapshot {
    pub current: usize,
    pub max_observed: usize,
}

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

    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            current: self.current.load(Ordering::SeqCst),
            max_observed: self.max_observed.load(Ordering::SeqCst),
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
