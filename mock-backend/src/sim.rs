use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::config::Config;
use crate::stats::{ConcurrencyGuard, KvExhausted, KvGuard, Stats};

/// Shared calibrated simulator state. It is created only when SIM_PARALLEL is
/// greater than zero, so the existing mock path is untouched by default.
///
/// The semaphore bounds concurrently running streams to SIM_PARALLEL and
/// provides a fair internal FIFO wait queue. Tokio's semaphore hands permits
/// out in request order and removes cancelled waiters safely when their
/// acquire future is dropped. There is deliberately no preemption: an admitted
/// request holds its slot and KV tokens until it finishes, errors, or is
/// cancelled.
pub struct Simulator {
    parallel: usize,
    slots: Arc<Semaphore>,
    decode_tps: Vec<f64>,
    prefill_tps: f64,
    kv_pool_tokens: u64,
    stats: Arc<Stats>,
}

/// Failure to enter the simulator. Prompt KV exhaustion is returned as HTTP
/// 500 `kv_pool_exhausted` by the handler; a closed semaphore is an internal
/// error (it is never closed in normal operation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimReject {
    KvPoolExhausted,
    Unavailable,
}

/// Owns everything reserved by one running simulated request: the parallel
/// slot, the active-stream counter, and the shared KV lease. Dropping it for
/// normal completion, stream error, or client cancellation releases all three.
pub struct SimRequestGuard {
    _concurrency: ConcurrencyGuard,
    kv: KvGuard,
    _slot: OwnedSemaphorePermit,
}

impl SimRequestGuard {
    pub fn grow_kv(&mut self, limit: u64) -> Result<(), KvExhausted> {
        self.kv.grow_one(limit)
    }
}

impl Simulator {
    pub fn new(config: &Config, stats: Arc<Stats>) -> Self {
        let parallel = config.sim_parallel.max(1);
        let decode_tps = if config.sim_decode_tps.is_empty() {
            crate::config::DEFAULT_SIM_DECODE_TPS.to_vec()
        } else {
            config.sim_decode_tps.clone()
        };
        let prefill_tps = if config.sim_prefill_tps.is_finite() && config.sim_prefill_tps > 0.0 {
            config.sim_prefill_tps
        } else {
            crate::config::DEFAULT_SIM_PREFILL_TPS
        };
        Self {
            parallel,
            slots: Arc::new(Semaphore::new(parallel)),
            decode_tps,
            prefill_tps,
            kv_pool_tokens: config.kv_pool_tokens,
            stats,
        }
    }

    /// Waits in the internal FIFO queue for a running slot, then reserves the
    /// prompt's KV tokens. The KV check happens only after a slot is granted
    /// so queued requests hold no KV capacity. A prompt that cannot fit fails
    /// immediately rather than waiting for KV tokens to be freed; real
    /// vLLM-style servers preempt other requests in this situation, whereas
    /// this simulator intentionally fails without preemption.
    pub async fn acquire(
        self: &Arc<Self>,
        prompt_tokens: u64,
    ) -> Result<SimRequestGuard, SimReject> {
        let permit = match Arc::clone(&self.slots).acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => return Err(SimReject::Unavailable),
        };
        let kv = match self
            .stats
            .try_acquire_kv(prompt_tokens, self.kv_pool_tokens)
        {
            Ok(kv) => kv,
            Err(KvExhausted) => {
                drop(permit);
                return Err(SimReject::KvPoolExhausted);
            }
        };
        let concurrency = self.stats.enter();
        Ok(SimRequestGuard {
            _concurrency: concurrency,
            kv,
            _slot: permit,
        })
    }

    pub fn kv_pool_tokens(&self) -> u64 {
        self.kv_pool_tokens
    }

    pub fn prefill_delay(&self, prompt_tokens: u64) -> Duration {
        if prompt_tokens == 0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(prompt_tokens as f64 / self.prefill_tps)
        }
    }

    /// Per-stream decode delay for the current active stream count. Counts
    /// beyond the configured list hold the last measured value instead of
    /// extrapolating beyond the calibration range.
    pub fn decode_delay(&self) -> Duration {
        let active = self
            .parallel
            .saturating_sub(self.slots.available_permits())
            .max(1);
        let index = active.min(self.decode_tps.len()).saturating_sub(1);
        let rate = self.decode_tps[index];
        if !rate.is_finite() || rate <= 0.0 {
            return Duration::ZERO;
        }
        Duration::from_secs_f64(1.0 / rate)
    }
}
