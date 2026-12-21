use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::metrics::{Metrics, SlotOutcome};
use crate::scheduler::{SchedulerState, SubmitResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimiterError {
    /// The request does not fit right now and every queue spot is occupied,
    /// so the caller must be rejected now.
    QueueFull,
    /// The request waited longer than `queue_wait_timeout` for admission. No
    /// slot outcome is recorded because it was not admitted.
    WaitTimeout,
    /// Token limiting is enabled and the requested reservation exceeds the
    /// whole token budget, so it could never be admitted.
    TooLarge,
    /// The scheduler actor's command channel is closed. The gateway never
    /// closes it while requests are running, but the API models it instead of
    /// panicking on an impossible error.
    Closed,
}

/// Commands processed by the single scheduler actor task.
enum Command {
    Submit {
        id: u64,
        reservation: u32,
        reply: oneshot::Sender<Result<Grant, LimiterError>>,
        /// Sender handed to the `Grant` so its Drop can send `Release` back.
        release_sender: mpsc::UnboundedSender<Command>,
    },
    Cancel {
        id: u64,
    },
    Release {
        reservation: u32,
    },
}

/// Admission control for upstream requests.
///
/// A single actor task owns the pure [`SchedulerState`] and receives commands
/// over an unbounded mpsc channel. The channel is unbounded so submitting or
/// cancelling can never block inside the actor's own event loop (for example a
/// `Grant::drop` sending `Release` while the actor is dispatching), and every
/// waiter is already bounded by the scheduler's `max_queue`.
pub struct Limiter {
    commands: mpsc::UnboundedSender<Command>,
    token_budget: u32,
    queue_wait_timeout: Duration,
    metrics: Arc<Metrics>,
    next_id: AtomicU64,
    /// Test-only handle used to stop the actor and exercise `/healthz`
    /// liveness behavior without exposing production shutdown control.
    #[cfg(test)]
    actor: tokio::task::AbortHandle,
}

impl Limiter {
    /// Creates a slot-only limiter (token limiting disabled).
    pub fn new(
        max_concurrent: usize,
        max_queue: usize,
        queue_wait_timeout: Duration,
        aging: Duration,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self::with_token_budget(
            max_concurrent,
            max_queue,
            0,
            queue_wait_timeout,
            aging,
            metrics,
        )
    }

    /// Creates a limiter with both slot and token limits. A `token_budget` of
    /// zero disables token limiting and behaves identically to [`Limiter::new`].
    pub fn with_token_budget(
        max_concurrent: usize,
        max_queue: usize,
        token_budget: u32,
        queue_wait_timeout: Duration,
        aging: Duration,
        metrics: Arc<Metrics>,
    ) -> Self {
        let (commands, receiver) = mpsc::unbounded_channel();
        let state = SchedulerState::new(max_concurrent, token_budget, max_queue, aging);
        let actor = tokio::spawn(run_actor(receiver, state, metrics.clone()));
        #[cfg(test)]
        let actor_abort = actor.abort_handle();
        // WHY a monitor task: the actor owns all scheduler capacity, so an
        // unexpected exit or panic would otherwise silently turn every future
        // admission into `LimiterError::Closed`. Logging at error level makes
        // that failure visible to operators.
        tokio::spawn(async move {
            match actor.await {
                Ok(()) => tracing::error!(
                    "scheduler actor exited; scheduler commands can no longer be processed"
                ),
                Err(error) if error.is_panic() => {
                    let panic = error.into_panic();
                    let message = if let Some(message) = panic.downcast_ref::<&'static str>() {
                        *message
                    } else if let Some(message) = panic.downcast_ref::<String>() {
                        message.as_str()
                    } else {
                        "non-string panic payload"
                    };
                    tracing::error!(
                        panic = %message,
                        "scheduler actor panicked; scheduler commands can no longer be processed"
                    );
                }
                Err(error) => tracing::error!(
                    %error,
                    "scheduler actor task stopped; scheduler commands can no longer be processed"
                ),
            }
        });
        Self {
            commands,
            token_budget,
            queue_wait_timeout,
            metrics,
            next_id: AtomicU64::new(1),
            #[cfg(test)]
            actor: actor_abort,
        }
    }

    /// Returns true while the scheduler actor can still receive commands.
    pub fn is_alive(&self) -> bool {
        // The unbounded sender is closed exactly when the actor drops its
        // receiver, which happens on normal exit or panic unwinding.
        !self.commands.is_closed()
    }

    /// Test-only hook that stops the scheduler actor so tests can exercise
    /// liveness reporting without exposing shutdown control in production.
    #[cfg(test)]
    pub(crate) fn stop_actor_for_test(&self) {
        self.actor.abort();
    }

    /// Acquires a slot without reserving any tokens (slot-only path).
    pub async fn acquire(&self) -> Result<SlotPermit, LimiterError> {
        self.acquire_with_reservation(0).await
    }

    /// Submits a request to the scheduler and waits up to
    /// `queue_wait_timeout` for admission.
    ///
    /// `SlotPermit` (which marks the request admitted/in-flight and counts its
    /// outcome) is created only after the actor grants capacity. A request
    /// that leaves before admission (disconnect or wait timeout) never has a
    /// `SlotPermit` and records no slot outcome.
    pub async fn acquire_with_reservation(
        &self,
        reservation: u32,
    ) -> Result<SlotPermit, LimiterError> {
        // WHY check this here too: defense in depth. The proxy already rejects
        // reservations larger than the whole token budget, and the scheduler
        // core also returns TooLarge, but checking first guarantees the
        // invariant error wins over queue-full or any wait and never touches
        // the actor.
        if self.token_budget > 0 && reservation > self.token_budget {
            return Err(LimiterError::TooLarge);
        }
        let effective_reservation = if self.token_budget > 0 {
            reservation
        } else {
            0
        };

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = oneshot::channel();
        let release_sender = self.commands.clone();
        self.commands
            .send(Command::Submit {
                id,
                reservation: effective_reservation,
                reply: reply_tx,
                release_sender,
            })
            .map_err(|_| LimiterError::Closed)?;

        // WHY CancelGuard: if this future is cancelled (client disconnect) or
        // the timeout below fires, the queued waiter must be removed from the
        // actor's queue. Otherwise it could later be granted capacity that
        // nobody will ever release. Disarmed only once a reply arrived.
        let mut cancel_guard = CancelGuard::new(id, self.commands.clone());
        match tokio::time::timeout(self.queue_wait_timeout, reply_rx).await {
            Ok(Ok(Ok(grant))) => {
                cancel_guard.disarm();
                Ok(SlotPermit::new(grant, self.metrics.clone()))
            }
            Ok(Ok(Err(error))) => {
                cancel_guard.disarm();
                Err(error)
            }
            Ok(Err(_recv_error)) => {
                cancel_guard.disarm();
                Err(LimiterError::Closed)
            }
            Err(_elapsed) => {
                // Dropping `reply_rx` also covers the race where the actor
                // granted capacity just as the timeout fired: the Grant inside
                // the dropped channel is dropped and returns its capacity.
                // CancelGuard drops below and sends Cancel for the queued case.
                self.metrics.record_queue_timeout();
                Err(LimiterError::WaitTimeout)
            }
        }
    }
}

/// Sends `Cancel` for a queued waiter unless disarmed.
struct CancelGuard {
    id: u64,
    commands: mpsc::UnboundedSender<Command>,
    armed: bool,
}

impl CancelGuard {
    fn new(id: u64, commands: mpsc::UnboundedSender<Command>) -> Self {
        Self {
            id,
            commands,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.commands.send(Command::Cancel { id: self.id });
        }
    }
}

/// RAII proof that the scheduler granted one slot and its token reservation.
///
/// `reservation` is the effective reservation (zero when token limiting is
/// disabled). Dropping a Grant sends `Release` to the actor.
///
/// WHY Drop sends Release: the actor sends a Grant through a oneshot, and the
/// receiver can be dropped after the grant was sent but before the request
/// ever builds a `SlotPermit` (the wait timed out, or the client disconnected
/// right then). Without RAII release, that capacity would leak forever. Drop
/// also covers the race where `reply.is_closed()` was false but `send` still
/// fails because the receiver was dropped between the check and the send.
struct Grant {
    reservation: u32,
    commands: mpsc::UnboundedSender<Command>,
}

impl Grant {
    fn new(reservation: u32, commands: mpsc::UnboundedSender<Command>) -> Self {
        Self {
            reservation,
            commands,
        }
    }
}

impl Drop for Grant {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Release {
            reservation: self.reservation,
        });
    }
}

/// Proof that the holder is admitted and owns one upstream concurrency slot
/// (and, when token limiting is enabled, its token reservation).
///
/// It wraps a [`Grant`]. The outcome and gauges are recorded BEFORE the Grant
/// is dropped: dropping the Grant sends `Release` to the actor, which may
/// immediately grant that capacity to another request, and a new holder must
/// never be counted in `in_flight`/`tokens_reserved` before the previous
/// holder is subtracted. It is created only after the actor grants capacity,
/// so requests that leave before admission record no slot outcome. Dropping
/// it releases capacity and accounts for the release as cancelled unless
/// [`SlotPermit::release`] already classified it.
pub struct SlotPermit {
    // `None` means the release outcome has already been recorded and the
    // Grant has been dropped; Drop then has nothing left to do.
    grant: Option<Grant>,
    metrics: Arc<Metrics>,
}

impl SlotPermit {
    fn new(grant: Grant, metrics: Arc<Metrics>) -> Self {
        // Publish admission gauges before the caller can run with this guard.
        metrics.inc_in_flight();
        if grant.reservation > 0 {
            metrics.add_tokens_reserved(u64::from(grant.reservation));
        }
        Self {
            grant: Some(grant),
            metrics,
        }
    }

    fn release_inner(&mut self, outcome: SlotOutcome) {
        if let Some(grant) = self.grant.take() {
            // WHY record outcome before dropping the Grant: dropping it sends
            // Release to the actor, which can grant the capacity to a new
            // request right away. That new holder must not be able to acquire
            // and count this capacity before the previous holder is
            // subtracted from `in_flight` and `tokens_reserved`.
            self.metrics
                .record_slot_release(outcome, u64::from(grant.reservation));
            drop(grant);
        }
    }

    /// Releases the slot and token reservation together and records exactly
    /// one terminal outcome.
    pub fn release(mut self, outcome: SlotOutcome) {
        self.release_inner(outcome);
    }
}

impl Drop for SlotPermit {
    fn drop(&mut self) {
        // A permit still held here was never explicitly classified, most
        // commonly because the handler future was cancelled after admission
        // (e.g. while waiting for upstream headers). Requests cancelled before
        // admission never have a SlotPermit and record no outcome.
        self.release_inner(SlotOutcome::Cancelled);
    }
}

struct PendingWaiter {
    reservation: u32,
    enqueued_at: Instant,
    reply: oneshot::Sender<Result<Grant, LimiterError>>,
    release_sender: mpsc::UnboundedSender<Command>,
}

/// Single owner of all scheduler state. Commands are processed one at a time,
/// and after every command waiting requests are dispatched.
async fn run_actor(
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut state: SchedulerState,
    metrics: Arc<Metrics>,
) {
    let mut pending: HashMap<u64, PendingWaiter> = HashMap::new();
    let mut reported_skipped_ahead = 0u64;
    let mut reported_aged_barriers = 0u64;

    while let Some(command) = commands.recv().await {
        match command {
            Command::Submit {
                id,
                reservation,
                reply,
                release_sender,
            } => {
                let now = Instant::now();
                match state.submit(id, reservation, now) {
                    SubmitResult::Granted => {
                        deliver_grant(
                            reservation,
                            reply,
                            release_sender,
                            Duration::ZERO,
                            &mut state,
                            &metrics,
                        );
                    }
                    SubmitResult::Queued => {
                        metrics.inc_queued();
                        pending.insert(
                            id,
                            PendingWaiter {
                                reservation,
                                enqueued_at: now,
                                reply,
                                release_sender,
                            },
                        );
                    }
                    SubmitResult::QueueFull => {
                        metrics.record_rejected();
                        let _ = reply.send(Err(LimiterError::QueueFull));
                    }
                    SubmitResult::TooLarge => {
                        let _ = reply.send(Err(LimiterError::TooLarge));
                    }
                }
            }
            Command::Cancel { id } => {
                if state.cancel(id) && pending.remove(&id).is_some() {
                    metrics.dec_queued();
                }
            }
            Command::Release { reservation } => {
                release_capacity(&mut state, reservation);
            }
        }

        sync_scheduler_counters(
            &state,
            &metrics,
            &mut reported_skipped_ahead,
            &mut reported_aged_barriers,
        );
        dispatch_waiters(
            &mut state,
            &mut pending,
            &metrics,
            &mut reported_skipped_ahead,
            &mut reported_aged_barriers,
        );
    }
}

/// Releases capacity and logs at error level if the scheduler had to clamp a
/// double release. WHY: the clamp keeps the scheduler invariant intact, while
/// the error log preserves visibility into the accounting bug.
fn release_capacity(state: &mut SchedulerState, reservation: u32) {
    if !state.release(reservation) {
        tracing::error!(
            reservation,
            free_slots = state.free_slots(),
            free_tokens = state.free_tokens(),
            "scheduler release exceeded configured capacity and was clamped"
        );
    }
}

/// Hands one granted reservation to its requester.
///
/// The pre-grant `reply.is_closed()` check avoids building and sending a Grant
/// into a channel nobody is listening to (the waiter timed out or its client
/// disconnected between submitting and being granted). When it is closed, the
/// capacity is returned to the scheduler immediately and the caller continues
/// dispatching, so a later waiter can use it right away.
fn deliver_grant(
    reservation: u32,
    reply: oneshot::Sender<Result<Grant, LimiterError>>,
    release_sender: mpsc::UnboundedSender<Command>,
    wait: Duration,
    state: &mut SchedulerState,
    metrics: &Metrics,
) {
    if reply.is_closed() {
        release_capacity(state, reservation);
        return;
    }
    let grant = Grant::new(reservation, release_sender);
    match reply.send(Ok(grant)) {
        Ok(()) => {
            // Recorded only when the grant is actually handed over, i.e. when
            // the request is admitted. Immediate admission passes wait = 0.
            metrics.record_admission_wait(wait);
        }
        Err(Ok(grant)) => {
            // Receiver closed between is_closed and send. Grant's Drop sends
            // Release, which the actor processes as its next command.
            drop(grant);
        }
        Err(Err(_)) => {}
    }
}

/// Runs `dispatch` until no more grants can be made. If a closed reply returns
/// capacity immediately, dispatch again so another waiter can use it.
fn dispatch_waiters(
    state: &mut SchedulerState,
    pending: &mut HashMap<u64, PendingWaiter>,
    metrics: &Metrics,
    reported_skipped_ahead: &mut u64,
    reported_aged_barriers: &mut u64,
) {
    loop {
        let now = Instant::now();
        let granted = state.dispatch(now);
        sync_scheduler_counters(
            state,
            metrics,
            reported_skipped_ahead,
            reported_aged_barriers,
        );
        if granted.is_empty() {
            break;
        }

        let mut capacity_returned = false;
        for id in granted {
            let Some(waiter) = pending.remove(&id) else {
                continue;
            };
            metrics.dec_queued();
            let wait = now.saturating_duration_since(waiter.enqueued_at);
            if waiter.reply.is_closed() {
                release_capacity(state, waiter.reservation);
                capacity_returned = true;
                continue;
            }
            let grant = Grant::new(waiter.reservation, waiter.release_sender);
            match waiter.reply.send(Ok(grant)) {
                Ok(()) => metrics.record_admission_wait(wait),
                Err(Ok(grant)) => drop(grant),
                Err(Err(_)) => {}
            }
        }
        if !capacity_returned {
            break;
        }
    }
}

/// Mirrors the scheduler core's cumulative skip-ahead and barrier counters into
/// the process-wide metrics, adding only the delta since the last call.
fn sync_scheduler_counters(
    state: &SchedulerState,
    metrics: &Metrics,
    reported_skipped_ahead: &mut u64,
    reported_aged_barriers: &mut u64,
) {
    let skipped = state.skipped_ahead_total();
    if skipped > *reported_skipped_ahead {
        metrics.add_skipped_ahead(skipped - *reported_skipped_ahead);
        *reported_skipped_ahead = skipped;
    }
    let barriers = state.aged_barrier_total();
    if barriers > *reported_aged_barriers {
        metrics.add_aged_barriers(barriers - *reported_aged_barriers);
        *reported_aged_barriers = barriers;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const TEST_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
    const TEST_AGING: Duration = Duration::from_secs(10);

    /// Waits briefly for actor-processed bookkeeping (for example `queued`
    /// decremented after a Cancel command) to reach the expected state.
    async fn wait_for_condition<F>(metrics: &Metrics, predicate: F)
    where
        F: Fn(&crate::metrics::MetricsSnapshot) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let snapshot = metrics.snapshot();
            if predicate(&snapshot) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "condition not reached; last snapshot: {snapshot:?}"
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    #[tokio::test]
    async fn queue_full_rejects_without_waiting() {
        let metrics = Arc::new(Metrics::new());
        let limiter = Arc::new(Limiter::new(
            1,
            1,
            TEST_WAIT_TIMEOUT,
            TEST_AGING,
            metrics.clone(),
        ));

        let active = limiter
            .acquire()
            .await
            .expect("first request gets the slot");
        let waiting = {
            let limiter = limiter.clone();
            tokio::spawn(async move { limiter.acquire().await })
        };

        // Wait until the spawned task has submitted its queued request.
        wait_for_condition(&metrics, |snapshot| snapshot.queued == 1).await;

        let result = tokio::time::timeout(Duration::from_millis(100), limiter.acquire()).await;
        assert!(matches!(result, Ok(Err(LimiterError::QueueFull))));

        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 1);
        assert_eq!(snapshot.queued, 1);
        assert_eq!(snapshot.rejected_total, 1);

        drop(active);
        let second = waiting
            .await
            .expect("waiting task should not panic")
            .expect("waiting request should get the released slot");
        assert_eq!(metrics.snapshot().in_flight, 1);
        assert_eq!(metrics.snapshot().queued, 0);
        drop(second);
        assert_eq!(metrics.snapshot().in_flight, 0);
    }

    #[tokio::test]
    async fn zero_queue_only_admits_when_slot_is_free() {
        let metrics = Arc::new(Metrics::new());
        let limiter = Limiter::new(1, 0, TEST_WAIT_TIMEOUT, TEST_AGING, metrics.clone());

        let first = limiter
            .acquire()
            .await
            .expect("free slot should be admitted");
        assert!(matches!(
            limiter.acquire().await,
            Err(LimiterError::QueueFull)
        ));
        assert_eq!(metrics.snapshot().in_flight, 1);
        assert_eq!(metrics.snapshot().queued, 0);
        assert_eq!(metrics.snapshot().rejected_total, 1);

        drop(first);
        let second = limiter.acquire().await.expect("released slot is reusable");
        drop(second);
        assert_eq!(metrics.snapshot().in_flight, 0);
    }

    #[tokio::test]
    async fn every_slot_release_is_counted_exactly_once() {
        let metrics = Arc::new(Metrics::new());
        let limiter = Limiter::new(4, 0, TEST_WAIT_TIMEOUT, TEST_AGING, metrics.clone());

        for outcome in [
            SlotOutcome::Completed,
            SlotOutcome::Cancelled,
            SlotOutcome::UpstreamError,
            SlotOutcome::Timeout,
        ] {
            let permit = limiter
                .acquire()
                .await
                .expect("free slot should be admitted");
            permit.release(outcome);
        }

        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(snapshot.completed_total, 1);
        assert_eq!(snapshot.cancelled_total, 1);
        assert_eq!(snapshot.upstream_error_total, 1);
        assert_eq!(snapshot.timeout_total, 1);

        // An unclassified drop (e.g. cancelled handler) falls back to cancelled.
        let fallback = limiter
            .acquire()
            .await
            .expect("free slot should be admitted");
        drop(fallback);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(snapshot.cancelled_total, 2);
        assert_eq!(
            snapshot.completed_total
                + snapshot.cancelled_total
                + snapshot.upstream_error_total
                + snapshot.timeout_total,
            5
        );
    }

    #[tokio::test]
    async fn token_budget_limits_concurrency_independently_of_slots() {
        let metrics = Arc::new(Metrics::with_token_budget(1000));
        let limiter = Arc::new(Limiter::with_token_budget(
            10,
            4,
            1000,
            TEST_WAIT_TIMEOUT,
            TEST_AGING,
            metrics.clone(),
        ));

        let first = limiter
            .acquire_with_reservation(400)
            .await
            .expect("first reservation fits");
        let second = limiter
            .acquire_with_reservation(400)
            .await
            .expect("second reservation fits");
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.tokens_reserved, 800);
        assert_eq!(snapshot.tokens_available, 200);
        assert_eq!(snapshot.in_flight, 2);

        let third = {
            let limiter = limiter.clone();
            tokio::spawn(async move { limiter.acquire_with_reservation(400).await })
        };
        wait_for_condition(&metrics, |snapshot| snapshot.queued == 1).await;
        assert!(
            !third.is_finished(),
            "third request must wait: 400 tokens do not fit in the remaining 200"
        );
        let waiting = metrics.snapshot();
        assert_eq!(waiting.queued, 1);
        assert_eq!(
            waiting.in_flight, 2,
            "a request waiting for tokens is not admitted yet and must not count in in_flight"
        );
        assert_eq!(waiting.tokens_reserved, 800);
        assert_eq!(waiting.tokens_available, 200);

        first.release(SlotOutcome::Completed);
        let third_permit = tokio::time::timeout(Duration::from_secs(1), third)
            .await
            .expect("third should acquire the released tokens")
            .expect("waiting task should not panic")
            .expect("third request should be admitted");
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.tokens_reserved, 800);
        assert_eq!(snapshot.tokens_available, 200);
        assert_eq!(snapshot.queued, 0);
        assert_eq!(snapshot.in_flight, 2);

        second.release(SlotOutcome::Completed);
        third_permit.release(SlotOutcome::Completed);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.tokens_reserved, 0);
        assert_eq!(snapshot.tokens_available, 1000);
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(snapshot.completed_total, 3);
    }

    #[tokio::test]
    async fn cancelling_while_waiting_for_tokens_leaves_queue_without_outcome() {
        let metrics = Arc::new(Metrics::with_token_budget(400));
        let limiter = Arc::new(Limiter::with_token_budget(
            2,
            1,
            400,
            TEST_WAIT_TIMEOUT,
            TEST_AGING,
            metrics.clone(),
        ));

        let holder = limiter
            .acquire_with_reservation(400)
            .await
            .expect("holder fits the whole budget");

        let waiter = {
            let limiter = limiter.clone();
            tokio::spawn(async move { limiter.acquire_with_reservation(400).await })
        };
        wait_for_condition(&metrics, |snapshot| snapshot.queued == 1).await;
        let waiting = metrics.snapshot();
        assert_eq!(
            waiting.in_flight, 1,
            "the token waiter is not admitted and must not count in in_flight"
        );
        assert_eq!(waiting.queued, 1);
        assert_eq!(waiting.tokens_reserved, 400);
        assert_eq!(waiting.tokens_available, 0);

        waiter.abort();
        match waiter.await {
            Err(error) => assert!(error.is_cancelled(), "waiter task should be cancelled"),
            Ok(_) => panic!("waiter task should have been cancelled"),
        }

        // CancelGuard sends Cancel when the aborted task drops the acquire
        // future; the actor processes it asynchronously.
        wait_for_condition(&metrics, |snapshot| snapshot.queued == 0).await;
        let after_cancel = metrics.snapshot();
        assert_eq!(after_cancel.in_flight, 1);
        assert_eq!(after_cancel.queued, 0);
        assert_eq!(after_cancel.tokens_reserved, 400);
        assert_eq!(after_cancel.tokens_available, 0);
        assert_eq!(
            after_cancel.cancelled_total, 0,
            "a request cancelled before admission records no slot outcome"
        );
        assert_eq!(after_cancel.completed_total, 0);

        // The cancelled token waiter never held capacity, even though no slot
        // outcome was recorded: a zero-reservation request can use the second
        // slot while the holder is still active.
        let other_slot = limiter
            .acquire()
            .await
            .expect("cancelled token waiter must leave the second slot free");
        assert_eq!(metrics.snapshot().in_flight, 2);
        other_slot.release(SlotOutcome::Completed);

        holder.release(SlotOutcome::Completed);
        let after_release = metrics.snapshot();
        assert_eq!(after_release.in_flight, 0);
        assert_eq!(after_release.tokens_reserved, 0);
        assert_eq!(after_release.tokens_available, 400);
        assert_eq!(after_release.completed_total, 2);
        assert_eq!(after_release.cancelled_total, 0);
    }

    #[tokio::test]
    async fn zero_queue_with_token_budget_rejects_when_tokens_unavailable() {
        let metrics = Arc::new(Metrics::with_token_budget(400));
        let limiter =
            Limiter::with_token_budget(2, 0, 400, TEST_WAIT_TIMEOUT, TEST_AGING, metrics.clone());

        let holder = limiter
            .acquire_with_reservation(400)
            .await
            .expect("holder fits the whole budget");

        // A slot is free, but the token budget is exhausted. Never-wait mode
        // rejects immediately without granting any capacity.
        assert!(matches!(
            limiter.acquire_with_reservation(400).await,
            Err(LimiterError::QueueFull)
        ));
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 1);
        assert_eq!(snapshot.queued, 0);
        assert_eq!(snapshot.rejected_total, 1);
        assert_eq!(snapshot.tokens_reserved, 400);
        assert_eq!(snapshot.tokens_available, 0);
        assert_eq!(snapshot.cancelled_total, 0);
        assert_eq!(snapshot.completed_total, 0);

        holder.release(SlotOutcome::Completed);
        // The rejected attempt never consumed capacity, so the full budget is
        // available again.
        let next = limiter
            .acquire_with_reservation(400)
            .await
            .expect("capacity should be reusable");
        next.release(SlotOutcome::Completed);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(snapshot.tokens_reserved, 0);
        assert_eq!(snapshot.tokens_available, 400);
        assert_eq!(snapshot.completed_total, 2);
        assert_eq!(snapshot.cancelled_total, 0);
    }

    #[tokio::test]
    async fn zero_token_budget_disables_token_limiting() {
        let metrics = Arc::new(Metrics::with_token_budget(0));
        let limiter =
            Limiter::with_token_budget(2, 0, 0, TEST_WAIT_TIMEOUT, TEST_AGING, metrics.clone());

        let first = limiter
            .acquire_with_reservation(1_000_000)
            .await
            .expect("slot-only mode ignores reservation size");
        let second = limiter
            .acquire_with_reservation(1_000_000)
            .await
            .expect("slot-only mode ignores reservation size");
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 2);
        assert_eq!(snapshot.tokens_reserved, 0);
        assert_eq!(snapshot.tokens_available, 0);

        first.release(SlotOutcome::Completed);
        second.release(SlotOutcome::Completed);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(snapshot.tokens_reserved, 0);
        assert_eq!(snapshot.completed_total, 2);
    }

    #[tokio::test]
    async fn too_large_reservation_is_rejected_immediately() {
        let metrics = Arc::new(Metrics::with_token_budget(400));
        let limiter = Arc::new(Limiter::with_token_budget(
            1,
            1,
            400,
            TEST_WAIT_TIMEOUT,
            TEST_AGING,
            metrics.clone(),
        ));

        let holder = limiter
            .acquire_with_reservation(400)
            .await
            .expect("holder fits the whole budget");

        // Occupy the single queue spot too, so TooLarge must win over
        // QueueFull and be checked before any wait.
        let waiter = {
            let limiter = limiter.clone();
            tokio::spawn(async move { limiter.acquire_with_reservation(400).await })
        };
        wait_for_condition(&metrics, |snapshot| snapshot.queued == 1).await;

        let result = tokio::time::timeout(
            Duration::from_millis(100),
            limiter.acquire_with_reservation(401),
        )
        .await;
        assert!(
            matches!(result, Ok(Err(LimiterError::TooLarge))),
            "TooLarge must return immediately, before queue/slot/token waits"
        );

        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 1);
        assert_eq!(snapshot.queued, 1);
        assert_eq!(snapshot.rejected_total, 0);
        assert_eq!(snapshot.queue_timeout_total, 0);
        assert_eq!(snapshot.tokens_reserved, 400);
        assert_eq!(
            snapshot.completed_total
                + snapshot.cancelled_total
                + snapshot.upstream_error_total
                + snapshot.timeout_total,
            0
        );

        holder.release(SlotOutcome::Completed);
        let waiter_permit = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("waiter should finish")
            .expect("waiter task should not panic")
            .expect("waiter should be admitted after holder releases");
        waiter_permit.release(SlotOutcome::Completed);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(snapshot.queued, 0);
        assert_eq!(snapshot.completed_total, 2);
        assert_eq!(snapshot.cancelled_total, 0);
    }

    #[tokio::test]
    async fn queue_wait_timeout_bounds_token_wait_without_outcome() {
        let metrics = Arc::new(Metrics::with_token_budget(400));
        let limiter = Arc::new(Limiter::with_token_budget(
            2,
            1,
            400,
            Duration::from_millis(50),
            TEST_AGING,
            metrics.clone(),
        ));

        let holder = limiter
            .acquire_with_reservation(400)
            .await
            .expect("holder fits the whole budget");

        let started = Instant::now();
        let result = limiter.acquire_with_reservation(400).await;
        let elapsed = started.elapsed();
        assert!(matches!(result, Err(LimiterError::WaitTimeout)));
        assert!(
            elapsed >= Duration::from_millis(30),
            "timeout returned too early: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "timeout took too long: {elapsed:?}"
        );

        // CancelGuard sends Cancel when the timeout fires; wait for the actor
        // to remove the waiter before inspecting gauges.
        wait_for_condition(&metrics, |snapshot| snapshot.queued == 0).await;
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 1);
        assert_eq!(snapshot.queued, 0);
        assert_eq!(snapshot.tokens_reserved, 400);
        assert_eq!(snapshot.tokens_available, 0);
        assert_eq!(snapshot.queue_timeout_total, 1);
        assert_eq!(snapshot.rejected_total, 0);
        assert_eq!(snapshot.completed_total, 0);
        assert_eq!(snapshot.cancelled_total, 0);
        assert_eq!(snapshot.upstream_error_total, 0);
        assert_eq!(snapshot.timeout_total, 0);

        // The timed-out waiter never held capacity: a zero-reservation
        // request can use the second slot while the holder is still active.
        let other_slot = limiter
            .acquire()
            .await
            .expect("timed-out waiter must leave the second slot free");
        assert_eq!(metrics.snapshot().in_flight, 2);
        assert_eq!(metrics.snapshot().tokens_reserved, 400);
        assert_eq!(metrics.snapshot().queue_timeout_total, 1);
        other_slot.release(SlotOutcome::Completed);

        // The full token budget is reusable once the holder finishes.
        holder.release(SlotOutcome::Completed);
        let next = limiter
            .acquire_with_reservation(400)
            .await
            .expect("capacity should be reusable");
        next.release(SlotOutcome::Completed);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(snapshot.queued, 0);
        assert_eq!(snapshot.tokens_reserved, 0);
        assert_eq!(snapshot.tokens_available, 400);
        assert_eq!(snapshot.queue_timeout_total, 1);
        assert_eq!(snapshot.completed_total, 3);
        assert_eq!(snapshot.cancelled_total, 0);
    }

    #[tokio::test]
    async fn queue_wait_timeout_bounds_slot_wait_without_outcome() {
        let metrics = Arc::new(Metrics::new());
        let limiter = Arc::new(Limiter::new(
            1,
            1,
            Duration::from_millis(50),
            TEST_AGING,
            metrics.clone(),
        ));

        let holder = limiter.acquire().await.expect("holder gets the only slot");

        let started = Instant::now();
        let result = limiter.acquire().await;
        let elapsed = started.elapsed();
        assert!(matches!(result, Err(LimiterError::WaitTimeout)));
        assert!(
            elapsed >= Duration::from_millis(30),
            "timeout returned too early: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "timeout took too long: {elapsed:?}"
        );

        // CancelGuard sends Cancel when the timeout fires; wait for the actor
        // to remove the waiter before inspecting gauges.
        wait_for_condition(&metrics, |snapshot| snapshot.queued == 0).await;
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 1);
        assert_eq!(snapshot.queued, 0);
        assert_eq!(snapshot.queue_timeout_total, 1);
        assert_eq!(snapshot.rejected_total, 0);
        assert_eq!(
            snapshot.completed_total
                + snapshot.cancelled_total
                + snapshot.upstream_error_total
                + snapshot.timeout_total,
            0
        );

        holder.release(SlotOutcome::Completed);
        let next = limiter
            .acquire()
            .await
            .expect("slot should be reusable after timeout");
        next.release(SlotOutcome::Completed);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight, 0);
        assert_eq!(snapshot.queued, 0);
        assert_eq!(snapshot.queue_timeout_total, 1);
        assert_eq!(snapshot.completed_total, 2);
        assert_eq!(snapshot.cancelled_total, 0);
    }

    struct StressRng(u64);

    impl StressRng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
    }

    async fn cancel_race_round(seed: u64) {
        let metrics = Arc::new(Metrics::with_token_budget(1000));
        let limiter = Arc::new(Limiter::with_token_budget(
            4,
            256,
            1000,
            Duration::from_secs(5),
            Duration::from_millis(20),
            metrics.clone(),
        ));
        let mut rng = StressRng(seed);
        let reservations = [100u32, 200, 250, 400, 600];
        let mut handles = Vec::new();

        for _ in 0..200 {
            let limiter = limiter.clone();
            let reservation = reservations[(rng.next() as usize) % reservations.len()];
            let hold_ms = rng.next() % 6;
            let release_completed = rng.next().is_multiple_of(2);
            handles.push(tokio::spawn(async move {
                if let Ok(permit) = limiter.acquire_with_reservation(reservation).await {
                    if hold_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(hold_ms)).await;
                    }
                    if release_completed {
                        permit.release(SlotOutcome::Completed);
                    } else {
                        drop(permit);
                    }
                }
            }));
        }

        // Abort half of the tasks at pseudo-random delays. Short delays hit
        // queued waiters; other delays land while a granted task is holding
        // its SlotPermit (or right as it is granted).
        let mut aborters = Vec::new();
        for (index, handle) in handles.iter().enumerate() {
            if index.is_multiple_of(2) {
                let abort_handle = handle.abort_handle();
                let delay_ms = rng.next() % 30;
                aborters.push(tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    abort_handle.abort();
                }));
            }
        }
        for aborter in aborters {
            let _ = aborter.await;
        }
        for handle in handles {
            let _ = handle.await;
        }

        // Cancels and Releases are processed asynchronously by the actor.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = metrics.snapshot();
            if snapshot.in_flight == 0 && snapshot.queued == 0 && snapshot.tokens_reserved == 0 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "capacity did not settle after cancel race: {snapshot:?}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // All capacity must be back: acquire the whole budget across all four
        // slots. Any leaked slot or token makes one of these time out.
        let mut permits = Vec::new();
        for _ in 0..4 {
            let permit = tokio::time::timeout(
                Duration::from_secs(2),
                limiter.acquire_with_reservation(250),
            )
            .await
            .expect("full capacity should be acquirable after the race")
            .expect("full-capacity acquire should be admitted");
            permits.push(permit);
        }
        let full = metrics.snapshot();
        assert_eq!(full.in_flight, 4);
        assert_eq!(full.tokens_reserved, 1000);
        assert_eq!(full.tokens_available, 0);
        assert_eq!(full.queued, 0);

        for permit in permits {
            permit.release(SlotOutcome::Completed);
        }
        let settled = metrics.snapshot();
        assert_eq!(settled.in_flight, 0);
        assert_eq!(settled.queued, 0);
        assert_eq!(settled.tokens_reserved, 0);
        assert_eq!(settled.tokens_available, 1000);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cancel_race_stress_restores_all_capacity() {
        for round in 0..3u64 {
            cancel_race_round(0x9E37_79B9_7F4A_7C15 ^ (round + 1)).await;
        }
    }

    #[tokio::test]
    async fn dropping_grant_without_slot_permit_returns_capacity() {
        let metrics = Arc::new(Metrics::with_token_budget(400));
        let limiter = Arc::new(Limiter::with_token_budget(
            1,
            1,
            400,
            TEST_WAIT_TIMEOUT,
            TEST_AGING,
            metrics.clone(),
        ));

        // Submit directly so the raw Grant is received without ever building a
        // SlotPermit.
        let (reply_tx, reply_rx) = oneshot::channel();
        limiter
            .commands
            .send(Command::Submit {
                id: 1,
                reservation: 400,
                reply: reply_tx,
                release_sender: limiter.commands.clone(),
            })
            .expect("actor should be alive");
        let grant = reply_rx
            .await
            .expect("grant reply should arrive")
            .expect("grant should succeed");
        let before = metrics.snapshot();
        assert_eq!(before.in_flight, 0, "a raw Grant is not yet admitted");
        assert_eq!(before.tokens_reserved, 0);

        drop(grant);
        let permit = tokio::time::timeout(
            Duration::from_secs(1),
            limiter.acquire_with_reservation(400),
        )
        .await
        .expect("capacity should return after dropping the Grant")
        .expect("acquire should be admitted");
        let active = metrics.snapshot();
        assert_eq!(active.in_flight, 1);
        assert_eq!(active.tokens_reserved, 400);
        assert_eq!(active.tokens_available, 0);

        permit.release(SlotOutcome::Completed);
        let done = metrics.snapshot();
        assert_eq!(done.in_flight, 0);
        assert_eq!(done.tokens_reserved, 0);
        assert_eq!(done.tokens_available, 400);
        assert_eq!(done.completed_total, 1);
    }

    #[tokio::test]
    async fn closed_reply_before_grant_returns_capacity_and_continues_dispatch() {
        let metrics = Arc::new(Metrics::with_token_budget(400));
        let limiter = Arc::new(Limiter::with_token_budget(
            1,
            2,
            400,
            TEST_WAIT_TIMEOUT,
            TEST_AGING,
            metrics.clone(),
        ));
        let holder = limiter
            .acquire_with_reservation(400)
            .await
            .expect("holder fits the whole budget");

        let (tx_a, rx_a) = oneshot::channel();
        limiter
            .commands
            .send(Command::Submit {
                id: 10,
                reservation: 400,
                reply: tx_a,
                release_sender: limiter.commands.clone(),
            })
            .expect("actor should be alive");
        wait_for_condition(&metrics, |snapshot| snapshot.queued == 1).await;

        let (tx_b, rx_b) = oneshot::channel();
        limiter
            .commands
            .send(Command::Submit {
                id: 11,
                reservation: 400,
                reply: tx_b,
                release_sender: limiter.commands.clone(),
            })
            .expect("actor should be alive");
        wait_for_condition(&metrics, |snapshot| snapshot.queued == 2).await;

        // Drop the first waiter's receiver before capacity frees. When the
        // holder releases, the actor grants id 10 first, sees the closed
        // reply, returns that capacity immediately, and keeps dispatching so
        // id 11 is granted right away.
        drop(rx_a);
        holder.release(SlotOutcome::Completed);

        let grant_b = tokio::time::timeout(Duration::from_secs(1), rx_b)
            .await
            .expect("second waiter should be granted without waiting for a timeout")
            .expect("reply channel should stay open")
            .expect("second waiter should receive its grant");
        let after_grant = metrics.snapshot();
        assert_eq!(after_grant.queued, 0);
        assert_eq!(
            after_grant.in_flight, 0,
            "neither raw Grant built a SlotPermit"
        );
        assert_eq!(after_grant.tokens_reserved, 0);
        assert_eq!(after_grant.completed_total, 1);

        drop(grant_b);
        let permit = tokio::time::timeout(
            Duration::from_secs(1),
            limiter.acquire_with_reservation(400),
        )
        .await
        .expect("dropping the second raw Grant should return capacity")
        .expect("full budget should be reusable");
        permit.release(SlotOutcome::Completed);
        let done = metrics.snapshot();
        assert_eq!(done.in_flight, 0);
        assert_eq!(done.queued, 0);
        assert_eq!(done.tokens_reserved, 0);
        assert_eq!(done.tokens_available, 400);
    }
}
