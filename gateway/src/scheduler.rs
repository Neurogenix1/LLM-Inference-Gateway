use std::collections::VecDeque;
use std::time::Duration;

use tokio::time::Instant;

/// Outcome of trying to admit a request in the pure scheduler core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitResult {
    /// Capacity was available (and no aged barrier blocked it): the caller
    /// owns one slot and the request's token reservation immediately.
    Granted,
    /// The request was placed at the back of the bounded wait queue.
    Queued,
    /// The request does not fit right now and the wait queue is full.
    QueueFull,
    /// Token limiting is enabled and the reservation exceeds the whole token
    /// budget, so it could never be admitted.
    TooLarge,
}

/// One request waiting for admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waiter {
    pub id: u64,
    /// Effective reservation; zero when token limiting is disabled.
    pub reservation: u32,
    pub enqueued_at: Instant,
    /// True once this waiter has caused at least one aging barrier, so the
    /// barrier counter counts each waiter at most once.
    pub barrier_counted: bool,
}

/// Pure admission-scheduling state.
///
/// No async, no locking, and no clock reads: every mutation happens in the
/// limiter actor task and `now` is always passed in by the caller. A token
/// budget of zero disables token limiting, and every reservation is treated
/// as zero in that mode.
pub struct SchedulerState {
    total_slots: usize,
    free_slots: usize,
    token_budget: u32,
    free_tokens: u64,
    max_queue: usize,
    aging: Duration,
    waiting: VecDeque<Waiter>,
    skipped_ahead_total: u64,
    aged_barrier_total: u64,
}

impl SchedulerState {
    pub fn new(total_slots: usize, token_budget: u32, max_queue: usize, aging: Duration) -> Self {
        Self {
            total_slots,
            free_slots: total_slots,
            token_budget,
            free_tokens: u64::from(token_budget),
            max_queue,
            aging,
            waiting: VecDeque::new(),
            skipped_ahead_total: 0,
            aged_barrier_total: 0,
        }
    }

    fn normalize_reservation(&self, reservation: u32) -> u32 {
        if self.token_budget == 0 {
            0
        } else {
            reservation
        }
    }

    fn fits(&self, reservation: u32) -> bool {
        let reservation = self.normalize_reservation(reservation);
        self.free_slots >= 1 && self.free_tokens >= u64::from(reservation)
    }

    fn is_aged(&self, waiter: &Waiter, now: Instant) -> bool {
        // Zero aging means strict FIFO: every waiter is already aged, so an
        // unfit head is immediately a barrier and nobody may skip ahead.
        self.aging.is_zero() || now.saturating_duration_since(waiter.enqueued_at) >= self.aging
    }

    /// Tries to admit `id` immediately, otherwise enqueues it when there is
    /// room. `TooLarge` is checked first and wins over every other outcome.
    pub fn submit(&mut self, id: u64, reservation: u32, now: Instant) -> SubmitResult {
        if self.token_budget > 0 && reservation > self.token_budget {
            return SubmitResult::TooLarge;
        }
        let reservation = self.normalize_reservation(reservation);

        // An aged waiter that cannot fit blocks newcomers too; otherwise a
        // stream of newcomers could keep stealing capacity from it even after
        // it became a barrier. Unaged waiters may be skipped by a request that
        // fits, which is what removes head-of-line blocking.
        let aged_barrier_blocks = self
            .waiting
            .iter()
            .any(|waiter| self.is_aged(waiter, now) && !self.fits(waiter.reservation));

        if self.fits(reservation) && !aged_barrier_blocks {
            self.free_slots -= 1;
            self.free_tokens -= u64::from(reservation);
            if !self.waiting.is_empty() {
                // Immediate admission while others wait jumped over older
                // waiters, so it counts as one skipped-ahead grant.
                self.skipped_ahead_total += 1;
            }
            return SubmitResult::Granted;
        }

        // `max_queue == 0` naturally falls out here: `0 < 0` is false, so a
        // request that cannot be admitted immediately is rejected as
        // QueueFull without any special case.
        if self.waiting.len() < self.max_queue {
            self.waiting.push_back(Waiter {
                id,
                reservation,
                enqueued_at: now,
                barrier_counted: false,
            });
            SubmitResult::Queued
        } else {
            SubmitResult::QueueFull
        }
    }

    /// Returns one slot and `reservation` tokens to the free capacity.
    ///
    /// Returns `false` when either counter had to be clamped to its configured
    /// total, which indicates a double release or accounting bug. WHY clamp in
    /// all builds: a stray extra release must not corrupt the capacity
    /// invariant in production; the actor logs the `false` return at error
    /// level so the bug is still visible. The debug assertions still guard the
    /// invariant at entry while developing and testing.
    pub fn release(&mut self, reservation: u32) -> bool {
        debug_assert!(self.free_slots <= self.total_slots);
        debug_assert!(self.free_tokens <= u64::from(self.token_budget));

        let reservation = self.normalize_reservation(reservation);
        let next_slots = self.free_slots.saturating_add(1);
        let next_tokens = self.free_tokens.saturating_add(u64::from(reservation));
        let clamped = next_slots > self.total_slots || next_tokens > u64::from(self.token_budget);
        self.free_slots = next_slots.min(self.total_slots);
        self.free_tokens = next_tokens.min(u64::from(self.token_budget));
        !clamped
    }

    /// Removes a waiter if it is still queued. Returns true when one was
    /// removed. Cancelling an already-granted or unknown id is a no-op.
    pub fn cancel(&mut self, id: u64) -> bool {
        if let Some(index) = self.waiting.iter().position(|waiter| waiter.id == id) {
            self.waiting.remove(index);
            true
        } else {
            false
        }
    }

    /// Walks the wait queue in FIFO order and grants every waiter that fits,
    /// skipping unaged waiters that do not fit, and stopping at the first aged
    /// waiter that does not fit (a barrier).
    ///
    /// Complexity is O(queue) per event: each waiting request is inspected at
    /// most once, and the queue is bounded by `max_queue`.
    pub fn dispatch(&mut self, now: Instant) -> Vec<u64> {
        let mut granted = Vec::new();
        let mut index = 0;

        while index < self.waiting.len() {
            let waiter = self.waiting[index];
            if self.fits(waiter.reservation) {
                if index > 0 {
                    // There is at least one older waiter still ahead of this
                    // one, so this grant jumped over it.
                    self.skipped_ahead_total += 1;
                }
                self.free_slots -= 1;
                self.free_tokens -= u64::from(waiter.reservation);
                self.waiting.remove(index);
                granted.push(waiter.id);
                // Keep `index` unchanged: the next waiter shifts into this
                // position and the older waiters before it (if any) remain.
                continue;
            }

            if self.is_aged(&waiter, now) {
                // WHY barrier: aging turns a long-waiting, still-unfit waiter
                // into a hard barrier. Nobody younger may pass it, otherwise
                // continuous skip-ahead by small requests could starve a big
                // request forever. Once capacity grows enough for it, it is
                // granted first (or it can be cancelled to remove the barrier).
                if !waiter.barrier_counted {
                    self.waiting[index].barrier_counted = true;
                    self.aged_barrier_total += 1;
                }
                break;
            }

            // Unaged waiter that does not fit: skip ahead to later waiters
            // (backfill) without granting past any aged barrier.
            index += 1;
        }

        granted
    }

    pub fn free_slots(&self) -> usize {
        self.free_slots
    }

    pub fn free_tokens(&self) -> u64 {
        self.free_tokens
    }

    pub fn total_slots(&self) -> usize {
        self.total_slots
    }

    pub fn token_budget(&self) -> u32 {
        self.token_budget
    }

    pub fn waiting_len(&self) -> usize {
        self.waiting.len()
    }

    pub fn skipped_ahead_total(&self) -> u64 {
        self.skipped_ahead_total
    }

    pub fn aged_barrier_total(&self) -> u64 {
        self.aged_barrier_total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn at(base: Instant, millis: u64) -> Instant {
        base + Duration::from_millis(millis)
    }

    /// Fills the token budget with an 800 and a 200 holder, queues [400, 100,
    /// 100] while no capacity is free, then frees the 200 holder so exactly
    /// 200 tokens and two slots are available for dispatch.
    fn hol_state(aging: Duration) -> (SchedulerState, Instant) {
        let base = Instant::now();
        let mut state = SchedulerState::new(3, 1000, 8, aging);
        assert_eq!(state.submit(1, 800, base), SubmitResult::Granted);
        assert_eq!(state.submit(2, 200, base), SubmitResult::Granted);
        assert_eq!(state.submit(3, 400, base), SubmitResult::Queued);
        assert_eq!(state.submit(4, 100, base), SubmitResult::Queued);
        assert_eq!(state.submit(5, 100, base), SubmitResult::Queued);
        state.release(200);
        assert_eq!(state.free_slots(), 2);
        assert_eq!(state.free_tokens(), 200);
        (state, base)
    }

    #[test]
    fn hol_skip_ahead_grants_small_requests_and_zero_aging_keeps_fifo() {
        let (mut skip, base) = hol_state(Duration::from_secs(10));
        let granted = skip.dispatch(at(base, 1));
        assert_eq!(granted, vec![4, 5], "both small waiters fit and jump 400");
        assert_eq!(skip.waiting_len(), 1);
        assert_eq!(skip.waiting.front().map(|waiter| waiter.id), Some(3));
        assert_eq!(skip.free_slots(), 0);
        assert_eq!(skip.free_tokens(), 0);
        assert_eq!(skip.skipped_ahead_total(), 2);
        assert_eq!(skip.aged_barrier_total(), 0);

        // aging = 0 is strict FIFO: the unfit 400 head is immediately a
        // barrier, so neither small waiter is granted.
        let (mut fifo, base) = hol_state(Duration::ZERO);
        let granted = fifo.dispatch(at(base, 1));
        assert!(granted.is_empty(), "strict FIFO must not skip the head");
        assert_eq!(fifo.waiting_len(), 3);
        assert_eq!(fifo.free_slots(), 2);
        assert_eq!(fifo.free_tokens(), 200);
        assert_eq!(fifo.skipped_ahead_total(), 0);
        assert_eq!(fifo.aged_barrier_total(), 1);
    }

    #[test]
    fn aging_barrier_blocks_followers_until_head_is_granted_first() {
        let base = Instant::now();
        let aging = Duration::from_millis(100);
        let mut state = SchedulerState::new(2, 1000, 8, aging);
        assert_eq!(state.submit(1, 800, base), SubmitResult::Granted);
        assert_eq!(state.submit(2, 200, base), SubmitResult::Granted);
        assert_eq!(state.submit(3, 400, base), SubmitResult::Queued);
        assert_eq!(state.submit(4, 100, base), SubmitResult::Queued);

        state.release(200);
        assert_eq!(state.free_slots(), 1);
        assert_eq!(state.free_tokens(), 200);

        // Head is now older than aging and still does not fit: it becomes a
        // barrier and the fitting follower may not pass it.
        assert!(state.dispatch(at(base, 150)).is_empty());
        assert_eq!(state.waiting_len(), 2);
        assert_eq!(state.free_slots(), 1);
        assert_eq!(state.free_tokens(), 200);
        assert_eq!(state.aged_barrier_total(), 1);

        // A later dispatch while still blocked does not double count the same
        // waiter's barrier.
        assert!(state.dispatch(at(base, 300)).is_empty());
        assert_eq!(state.aged_barrier_total(), 1);
        assert_eq!(state.skipped_ahead_total(), 0);

        // Enough capacity frees for the head: it is granted first, then the
        // follower can use the remaining capacity.
        state.release(800);
        let granted = state.dispatch(at(base, 350));
        assert_eq!(granted, vec![3, 4]);
        assert_eq!(state.waiting_len(), 0);
        assert_eq!(state.skipped_ahead_total(), 0);
        assert_eq!(state.aged_barrier_total(), 1);
    }

    #[test]
    fn dispatch_never_grants_past_an_aged_unfit_waiter() {
        let base = Instant::now();
        let aging = Duration::from_millis(100);
        let mut state = SchedulerState::new(2, 1000, 8, aging);
        assert_eq!(state.submit(1, 800, base), SubmitResult::Granted);
        assert_eq!(state.submit(2, 200, base), SubmitResult::Granted);
        assert_eq!(state.submit(3, 400, base), SubmitResult::Queued);
        assert_eq!(state.submit(4, 100, base), SubmitResult::Queued);

        state.release(200);
        // At 150ms waiter 3 is an aged, unfit barrier; waiter 4 fits in the
        // free 200 tokens but must not be granted past it.
        let granted = dispatch_with_invariants(&mut state, at(base, 150));
        assert!(granted.is_empty());
        assert_eq!(state.waiting_len(), 2);
        assert_eq!(state.free_slots(), 1);
        assert_eq!(state.free_tokens(), 200);
    }

    #[test]
    fn starvation_bound_head_is_granted_within_bounded_events_once_aged() {
        let base = Instant::now();
        let aging_ms = 100u64;
        let mut state = SchedulerState::new(16, 1000, 64, Duration::from_millis(aging_ms));
        let mut reservations: HashMap<u64, u32> = HashMap::new();
        // Outstanding small grants: (id, release time in ms).
        let mut small_releases: Vec<(u64, u64)> = Vec::new();

        // Holder takes 500 tokens; the 600 head cannot fit yet.
        assert_eq!(state.submit(1, 500, base), SubmitResult::Granted);
        assert_eq!(state.submit(2, 600, base), SubmitResult::Queued);
        reservations.insert(2, 600);

        let mut head_granted_at = None;
        let mut submitted_events = 0u64;
        let mut post_aging_small_grants = 0u64;

        let record_grants = |granted: Vec<u64>,
                             t_ms: u64,
                             small_releases: &mut Vec<(u64, u64)>,
                             head_granted_at: &mut Option<u64>,
                             post_aging_small_grants: &mut u64| {
            for id in granted {
                if id == 2 {
                    *head_granted_at = Some(t_ms);
                } else {
                    if head_granted_at.is_none() && t_ms >= aging_ms {
                        *post_aging_small_grants += 1;
                    }
                    small_releases.push((id, t_ms + 60));
                }
            }
        };

        for t_ms in (10..=400).step_by(10) {
            let now = at(base, t_ms);
            // Release all smalls whose 60ms stream finished by now.
            let due: Vec<(u64, u64)> = small_releases
                .iter()
                .copied()
                .filter(|(_, release_at)| *release_at <= t_ms)
                .collect();
            small_releases.retain(|(_, release_at)| *release_at > t_ms);
            for (id, _) in due {
                let reservation = *reservations.get(&id).expect("known small");
                state.release(reservation);
                let granted = state.dispatch(now);
                record_grants(
                    granted,
                    t_ms,
                    &mut small_releases,
                    &mut head_granted_at,
                    &mut post_aging_small_grants,
                );
            }
            // The 500-token holder finishes at 150ms, freeing enough for the
            // 600 head once the small streams drain.
            if t_ms == 150 {
                state.release(500);
                let granted = state.dispatch(now);
                record_grants(
                    granted,
                    t_ms,
                    &mut small_releases,
                    &mut head_granted_at,
                    &mut post_aging_small_grants,
                );
            }

            // Endless stream: one 100-token request arrives every 10ms.
            submitted_events += 1;
            let id = 1000 + submitted_events;
            reservations.insert(id, 100);
            match state.submit(id, 100, now) {
                SubmitResult::Granted => {
                    if head_granted_at.is_none() && t_ms >= aging_ms {
                        post_aging_small_grants += 1;
                    }
                    small_releases.push((id, t_ms + 60));
                }
                SubmitResult::Queued => {}
                other => panic!("unexpected submit result at {t_ms}ms: {other:?}"),
            }
            let granted = state.dispatch(now);
            record_grants(
                granted,
                t_ms,
                &mut small_releases,
                &mut head_granted_at,
                &mut post_aging_small_grants,
            );

            if head_granted_at.is_some() {
                break;
            }
        }

        let granted_at = head_granted_at.expect("aged head must not starve");
        assert!(
            submitted_events <= 20,
            "head took {submitted_events} stream events to be granted"
        );
        assert!(
            granted_at >= aging_ms,
            "head was granted at {granted_at}ms, before it could age"
        );
        assert_eq!(
            post_aging_small_grants, 0,
            "no small request may pass an aged barrier"
        );
        assert!(state.aged_barrier_total() >= 1);
    }

    #[test]
    fn cancelling_aged_head_removes_barrier_and_unblocks_followers() {
        let base = Instant::now();
        let aging = Duration::from_millis(100);
        let mut state = SchedulerState::new(2, 1000, 8, aging);
        assert_eq!(state.submit(1, 800, base), SubmitResult::Granted);
        assert_eq!(state.submit(2, 200, base), SubmitResult::Granted);
        assert_eq!(state.submit(3, 400, base), SubmitResult::Queued);
        assert_eq!(state.submit(4, 100, base), SubmitResult::Queued);

        state.release(200);
        assert!(state.dispatch(at(base, 150)).is_empty());
        assert_eq!(state.aged_barrier_total(), 1);
        assert_eq!(state.waiting_len(), 2);

        assert!(state.cancel(3));
        assert!(!state.cancel(3), "cancelling twice is a no-op");
        let granted = state.dispatch(at(base, 150));
        assert_eq!(granted, vec![4], "follower is now the head and fits");
        assert_eq!(state.waiting_len(), 0);
        assert_eq!(state.skipped_ahead_total(), 0);
        assert_eq!(state.aged_barrier_total(), 1);
    }

    #[test]
    fn zero_max_queue_admits_only_when_it_fits_and_too_large_wins() {
        let base = Instant::now();
        let mut state = SchedulerState::new(1, 1000, 0, Duration::ZERO);

        assert_eq!(state.submit(1, 400, base), SubmitResult::Granted);
        assert_eq!(state.submit(2, 700, base), SubmitResult::QueueFull);
        assert_eq!(
            state.submit(3, 1001, base),
            SubmitResult::TooLarge,
            "TooLarge must win over QueueFull"
        );
        assert_eq!(state.waiting_len(), 0);

        state.release(400);
        assert_eq!(state.free_slots(), 1);
        assert_eq!(state.free_tokens(), 1000);
        assert_eq!(
            state.submit(4, 1001, base),
            SubmitResult::TooLarge,
            "TooLarge wins even when capacity is free"
        );
        assert_eq!(state.submit(5, 400, base), SubmitResult::Granted);
    }

    #[test]
    fn zero_token_budget_treats_reservations_as_zero() {
        let base = Instant::now();
        let mut state = SchedulerState::new(1, 0, 0, Duration::ZERO);

        assert_eq!(state.submit(1, u32::MAX, base), SubmitResult::Granted);
        assert_eq!(state.free_tokens(), 0);
        assert_eq!(state.submit(2, u32::MAX, base), SubmitResult::QueueFull);
        assert!(state.release(u32::MAX));
        assert_eq!(state.free_slots(), 1);
        assert_eq!(state.free_tokens(), 0);
        assert_eq!(state.submit(3, u32::MAX, base), SubmitResult::Granted);
    }

    #[test]
    fn release_clamps_to_configured_totals_and_reports_clamping() {
        let base = Instant::now();

        // A valid release succeeds and restores the configured totals.
        let mut state = SchedulerState::new(2, 1000, 4, Duration::ZERO);
        assert_eq!(state.submit(1, 600, base), SubmitResult::Granted);
        assert_eq!(state.free_slots(), 1);
        assert_eq!(state.free_tokens(), 400);
        assert!(state.release(600));
        assert_eq!(state.free_slots(), 2);
        assert_eq!(state.free_tokens(), 1000);

        // Releasing again clamps both counters instead of overflowing them and
        // reports that clamping happened.
        assert!(!state.release(600));
        assert_eq!(state.free_slots(), 2);
        assert_eq!(state.free_tokens(), 1000);

        // Token-only clamping also returns false and preserves the invariant.
        let mut token_clamp = SchedulerState::new(2, 1000, 4, Duration::ZERO);
        assert_eq!(token_clamp.submit(1, 600, base), SubmitResult::Granted);
        assert!(!token_clamp.release(700));
        assert_eq!(token_clamp.free_slots(), 2);
        assert_eq!(token_clamp.free_tokens(), 1000);
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
    }

    fn assert_invariants(
        state: &SchedulerState,
        waiting_reservations: &HashMap<u64, u32>,
        outstanding: &HashMap<u64, u32>,
    ) {
        let budget = u64::from(state.token_budget());
        assert!(state.free_slots() <= state.total_slots());
        assert!(state.free_tokens() <= budget);
        assert_eq!(state.waiting_len(), waiting_reservations.len());
        assert_eq!(
            outstanding.len() + state.free_slots(),
            state.total_slots(),
            "granted-but-unreleased slots + free slots must equal total slots"
        );
        let outstanding_tokens: u64 = outstanding.values().map(|&r| u64::from(r)).sum();
        assert_eq!(
            outstanding_tokens + state.free_tokens(),
            budget,
            "granted-but-unreleased tokens + free tokens must equal budget"
        );
    }

    /// Work-conserving invariant: after `dispatch(now)`, every waiter that
    /// still fits must be behind an earlier aged waiter that does not fit (a
    /// barrier). WHY: the scheduler must never leave capacity idle while a
    /// fitting waiter exists, except behind the anti-starvation barrier.
    fn assert_work_conserving_after_dispatch(state: &SchedulerState, now: Instant) {
        for (index, waiter) in state.waiting.iter().enumerate() {
            if !state.fits(waiter.reservation) {
                continue;
            }
            let has_earlier_barrier = state
                .waiting
                .iter()
                .take(index)
                .any(|earlier| state.is_aged(earlier, now) && !state.fits(earlier.reservation));
            assert!(
                has_earlier_barrier,
                "waiter {} fits after dispatch but is not behind an aged unfit barrier; waiting: {:?}",
                waiter.id, state.waiting
            );
        }
    }

    /// Runs one dispatch and checks the work-conserving and barrier-ordering
    /// invariants around it. A grant must never jump past an aged waiter that
    /// did not fit at the moment dispatch started.
    fn dispatch_with_invariants(state: &mut SchedulerState, now: Instant) -> Vec<u64> {
        let pre_dispatch: Vec<Waiter> = state.waiting.iter().copied().collect();
        let first_aged_unfit = state
            .waiting
            .iter()
            .position(|waiter| state.is_aged(waiter, now) && !state.fits(waiter.reservation));

        let granted = state.dispatch(now);

        if let Some(barrier_index) = first_aged_unfit {
            let barrier_id = pre_dispatch[barrier_index].id;
            for granted_id in &granted {
                let granted_index = pre_dispatch
                    .iter()
                    .position(|waiter| waiter.id == *granted_id)
                    .expect("granted waiter must have been waiting before dispatch");
                assert!(
                    granted_index < barrier_index,
                    "dispatch granted waiter {granted_id} past aged unfit waiter {barrier_id}"
                );
            }
        }

        assert_work_conserving_after_dispatch(state, now);
        granted
    }

    fn run_invariant_sequence(
        seed: u64,
        total_slots: usize,
        budget: u32,
        max_queue: usize,
        aging_ms: u64,
        steps: usize,
    ) {
        let mut rng = Rng(seed);
        let mut state = SchedulerState::new(
            total_slots,
            budget,
            max_queue,
            Duration::from_millis(aging_ms),
        );
        let mut waiting_reservations: HashMap<u64, u32> = HashMap::new();
        let mut outstanding: HashMap<u64, u32> = HashMap::new();
        let mut next_id = 1u64;
        let mut now = Instant::now();

        for step in 0..steps {
            now += Duration::from_millis(rng.next() % 121);
            let action = rng.next() % 100;

            if action < 40 {
                let id = next_id;
                next_id += 1;
                let choices: [u32; 8] = [0, 50, 100, 250, 400, 600, 900, 1001];
                let raw = choices[(rng.next() as usize) % choices.len()];
                let normalized = if budget == 0 { 0 } else { raw };
                let result = state.submit(id, raw, now);
                match result {
                    SubmitResult::Granted => {
                        assert!(outstanding.insert(id, normalized).is_none());
                    }
                    SubmitResult::Queued => {
                        assert!(waiting_reservations.insert(id, normalized).is_none());
                    }
                    SubmitResult::QueueFull => {
                        assert_eq!(state.waiting_len(), max_queue);
                    }
                    SubmitResult::TooLarge => {
                        assert!(budget > 0 && raw > budget);
                    }
                }
            } else if action < 70 {
                if !outstanding.is_empty() {
                    let index = (rng.next() as usize) % outstanding.len();
                    let id = *outstanding.keys().nth(index).expect("non-empty map");
                    let reservation = outstanding.remove(&id).expect("present id");
                    state.release(reservation);
                }
            } else if action < 85 {
                let id = if !waiting_reservations.is_empty() && rng.next().is_multiple_of(2) {
                    let index = (rng.next() as usize) % waiting_reservations.len();
                    *waiting_reservations
                        .keys()
                        .nth(index)
                        .expect("non-empty map")
                } else if next_id > 1 {
                    1 + (rng.next() % (next_id - 1))
                } else {
                    0
                };
                let cancelled = state.cancel(id);
                let was_waiting = waiting_reservations.remove(&id).is_some();
                assert_eq!(
                    cancelled, was_waiting,
                    "cancel must report exactly whether the id was queued"
                );
            } else {
                let granted = dispatch_with_invariants(&mut state, now);
                for id in granted {
                    let reservation = waiting_reservations
                        .remove(&id)
                        .expect("dispatched id must have been waiting");
                    assert!(outstanding.insert(id, reservation).is_none());
                }
            }

            assert_invariants(&state, &waiting_reservations, &outstanding);
            if state.waiting_len() > max_queue {
                panic!("step {step}: waiting queue exceeded max_queue");
            }
        }
    }

    #[test]
    fn pseudo_random_sequences_preserve_capacity_invariants() {
        run_invariant_sequence(0x1234_5678_9ABC_DEF1, 3, 1000, 5, 50, 3000);
        run_invariant_sequence(0x0FED_CBA9_8765_4321, 2, 0, 3, 0, 1500);
        run_invariant_sequence(0xDEAD_BEEF_CAFE_F00D, 1, 400, 0, 100, 1500);
    }
}
