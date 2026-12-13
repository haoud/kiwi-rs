use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};

use macros::{init, per_cpu};

use crate::{
    library::lock::spin::Spinlock,
    time::{duration::Duration, instant::Instant, jiffies::Tick},
};

/// The callback type for timers. It is a boxed closure that takes a mutable
/// reference to the timer that is being executed, allowing the callback to
/// modify the timer's state (e.g. rearm it with a new deadline) if needed.
///
/// The callback is always executed in the interrupt context of the CPU that
/// registered the timer. The `Send` bound is still required because the timer
/// may be registered from a thread, which can migrate to another CPU, and the
/// callback is executed in an interrupt context that is unrelated to the thread
/// that registered it.
pub type TimerCallback = Box<dyn FnMut(&mut Timer) + Send>;

/// The mode of a timer, which determines whether it is a one-shot timer or a
/// periodic timer. This will affect the behavior of the timer after its
/// callback is executed: A one-shot timer will be dropped, while a periodic
/// timer will be rearmed with a new deadline and registered again with the
/// timer manager to execute its callback again when it expires.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TimerMode {
    /// A one-shot timer that will execute its callback once when it expires and
    /// then be removed from the active timers list. This is the default mode
    /// for timers.
    #[default]
    OneShot,

    /// A periodic timer that will execute its callback every time it expires,
    /// and then be rearmed with a new deadline based on the timer's original
    /// deadline and the current time. This allows the timer to maintain a
    /// consistent period even if there are delays in executing the callback or
    /// in handling expired timers.
    ///
    /// The period is at least [`Timer::MIN_PERIOD`] (a shorter period is raised
    /// to it), and should not be shorter than a tick of the kernel timer (see
    /// [`Timer::new`]).
    Periodic(Duration),
}

/// A timer that can be registered with the timer manager to execute a callback
/// at a specific deadline.
///
/// The timer callback will never be executed before the timer's deadline, but
/// a small delay after the deadline is possible due to the kernel's timer
/// resolution and scheduling.
///
/// The timer can be cancelled by dropping its guard, which will prevent the
/// callback from being executed even if the timer has expired.
pub struct Timer {
    /// The deadline of this timer, represented as an `Instant`. When
    /// the current time reaches or exceeds this deadline, the timer is
    /// considered expired and its associated callback should be executed.
    pub deadline: Instant,

    /// The guard of this timer, which will cancel the timer when dropped. If
    /// the guard is dropped, the timer will be cancelled and its callback will
    /// not be executed even if the timer has expired.
    guard: TimerGuard,

    /// The mode of this timer, which determines whether it is a one-shot timer
    /// or a periodic timer.
    mode: TimerMode,

    /// The callback function to execute when this timer expires.
    callback: Option<TimerCallback>,

    /// The number of periods of a periodic timer that elapsed after its
    /// deadline before its callback could run, and that are therefore skipped.
    /// See [`Timer::missed_periods`].
    missed: u64,

    /// The time at which the callback being run was started, so that the
    /// lateness and the missed periods seen by the callback are measured at
    /// the same instant. `None` outside of the callback.
    handled_at: Option<Instant>,
}

impl Timer {
    /// The shortest period of a periodic timer. A null period would make no
    /// sense (the timer would expire continuously), and this lower bound also
    /// rejects the periods so short that they are most likely mistakes.
    pub const MIN_PERIOD: Duration = Duration::from_micros(100);

    /// Creates a new timer with the given deadline and callback. The timer is
    /// active upon creation, but must be registered with the timer manager to
    /// be executed when it expires.
    ///
    /// A periodic timer can have a period shorter than a tick of the kernel
    /// timer, but there is no guarantee on how often its callback will run:
    /// timers are only handled when a timer interrupt occurs, so the callback
    /// usually runs once per tick and reports the other periods as missed (see
    /// [`Timer::missed_periods`]). A warning is logged for such timers.
    ///
    /// A period shorter than [`Timer::MIN_PERIOD`] is most likely a mistake:
    /// it is raised to [`Timer::MIN_PERIOD`], with a warning, rather than
    /// stopping the whole kernel because of a faulty caller.
    #[must_use]
    pub fn new(deadline: Instant, mut mode: TimerMode, callback: TimerCallback) -> Self {
        if let TimerMode::Periodic(period) = &mut mode {
            if *period < Self::MIN_PERIOD {
                log::warn!(
                    "Periodic timer with a period of {} ns, raised to the minimum of {} ns",
                    period.as_nanos(),
                    Self::MIN_PERIOD.as_nanos()
                );
                *period = Self::MIN_PERIOD;
            }
            if *period < Tick::DURATION {
                log::warn!(
                    "Periodic timer with a period of {} ns, shorter than a tick: \
                    its callback may not run at every period",
                    period.as_nanos()
                );
            }
        }

        Self {
            guard: TimerGuard::default(),
            mode,
            deadline,
            callback: Some(callback),
            missed: 0,
            handled_at: None,
        }
    }

    /// Returns how long after its deadline the timer is handled, or zero if its
    /// deadline is still to come. In a callback, this is the delay between the
    /// deadline of the timer and the start of the callback, caused by the
    /// resolution of the kernel timer or by the interrupts being disabled: it
    /// does not change while the callback runs, and is the one used to count
    /// the missed periods.
    ///
    /// # Context
    /// Like [`Timer::missed_periods`], this is meant to be called in the
    /// callback of the timer: it is measured against the deadline being
    /// handled, which is replaced by the next one once the callback of a
    /// periodic timer returns.
    #[must_use]
    pub fn lateness(&self) -> Duration {
        self.handled_at
            .unwrap_or_else(Instant::now)
            .duration_since(self.deadline)
    }

    /// Returns, in the callback of a periodic timer, the number of periods
    /// that elapsed between the deadline of the timer and the execution of the
    /// callback (the lateness divided by the period, rounded down). Those
    /// deadlines are skipped: the callback runs once, and the next deadline is
    /// the next one of the periodic sequence, so the timer keeps its phase. A
    /// callback that must account for every period (e.g. to measure time) can
    /// use this count to catch up.
    ///
    /// This is always 0 for a one-shot timer, and in the callback of a periodic
    /// timer that runs on time.
    ///
    /// # Context
    /// This is only meaningful in the callback of the timer, where it is
    /// computed just before the callback runs. Outside of the callback, the
    /// only reachable `Timer` is one that has not been registered yet (a
    /// registered timer belongs to the timer manager), for which this is
    /// always 0.
    #[must_use]
    pub fn missed_periods(&self) -> u64 {
        self.missed
    }

    /// Rearms the timer. This can be used to reactivate a timer that has been
    /// cancelled or to update the timer's deadline in the timer callback.
    /// This does not change the timer's deadline nor insert the timer back
    /// into the active timers list, it is the caller's responsibility to do
    /// this.
    pub fn rearm(&mut self) {
        self.guard.rearm();
    }

    /// Verifies whether this timer has expired by comparing the current time
    /// with the timer's deadline. If the current time is greater than or equal
    /// to the deadline, this function returns `true`, indicating that the
    /// timer has expired and its callback should be executed, otherwise it
    /// returns `false`.
    #[must_use]
    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// Verifies whether this timer is active by checking the state of its
    /// guard. If a guard has been dropped, the timer is considered inactive
    /// and should not be executed even if it has expired.
    #[must_use]
    pub fn active(&self) -> bool {
        self.guard.is_active()
    }

    /// Consumes this timer and executes its callback, without checking whether
    /// the timer has expired. Nothing is done if the timer is not active.
    ///
    /// Returns the timer if it must be registered again: a periodic timer that
    /// is still active after its callback (with its next deadline), or a
    /// one-shot timer rearmed by its callback. It is the timer manager that ran
    /// the timer that registers it again, so that a timer never leaves the
    /// manager it was registered with.
    #[must_use]
    fn run_callback(mut self) -> Option<Self> {
        if !self.guard.is_active() {
            return None;
        }

        if let Some(mut callback) = self.callback.take() {
            self.handled_at = Some(Instant::now());
            if let TimerMode::Periodic(period) = self.mode {
                // The deadlines that passed while the timer was waiting to be
                // handled are skipped: the callback is told how many of them
                // were missed instead of being run once for each of them.
                self.missed = self.lateness().as_nanos() / period.as_nanos();

                // A periodic timer stays active while its callback runs, so
                // that the callback (or anyone else) can cancel it by dropping
                // one of its guards: it is only registered again if it is
                // still active afterwards.
                (callback)(&mut self);
                self.handled_at = None;
                if self.guard.is_active() {
                    // Keep the original phase: the next deadline is the first
                    // one of the periodic sequence that is still to come, even
                    // if the callback itself took more than a period.
                    let now = Instant::now();
                    self.deadline += period;
                    if self.deadline <= now {
                        let late = now.duration_since(self.deadline).as_nanos();
                        let missed = late / period.as_nanos() + 1;
                        self.deadline += Duration::from_nanos(missed * period.as_nanos());
                    }
                    self.callback = Some(callback);
                    return Some(self);
                }
            } else {
                self.guard.cancel();
                (callback)(&mut self);
                self.handled_at = None;
                if self.guard.is_active() {
                    // If the timer guard is still active after running the
                    // callback, it means that the timer was rearmed by the
                    // callback, so it must be registered again with the timer
                    // manager to be executed again when it expires
                    self.callback = Some(callback);
                    return Some(self);
                }
            }
        } else {
            log::warn!("Called run_callback on a timer with no callback !");
        }
        None
    }
}

/// A guard that will cancel the timer when dropped. It can be cloned to create
/// multiple guards that will all cancel the timer when dropped. If one guard
/// is dropped, the corresponding timer will be cancelled even if other guards
/// are still alive.
#[derive(Debug, Clone)]
#[must_use = "Dropping a TimerGuard will cancel the associated timer, which is likely \
not what you want. Use TimerGuard::ignore() to prevent this if you want to drop the \
guard without cancelling the timer."]
pub struct TimerGuard {
    /// The atomic boolean that will be set to false when the timer is
    /// cancelled. It is shared with the timer and with all the guards that
    /// have been cloned from the original guard.
    active: Option<Arc<AtomicBool>>,

    /// Set to true if the guard should not cancel the timer when dropped,
    /// allowing to drop the guard without cancelling the timer. This is not
    /// shared between clones, so it only affects this guard and not any
    /// clones of it.
    ignore_drop: bool,
}

impl TimerGuard {
    /// Creates a new dummy guard that is not active and will not cancel any
    /// timer when dropped.
    pub fn dummy() -> Self {
        Self {
            ignore_drop: false,
            active: None,
        }
    }

    /// Returns true if the timer is active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        if let Some(active) = &self.active {
            active.load(Ordering::Acquire)
        } else {
            false
        }
    }

    /// Prevents this guard from cancelling the timer when dropped.
    pub fn ignore(mut self) {
        self.ignore_drop = true;
    }

    /// Rearms the timer by setting its active state to true. This can be used
    /// to reactivate a timer that has been cancelled by dropping one of its
    /// guards. However, the state of the associated timer is not guaranteed to
    /// be consistent: The timer may have already been deleted.
    pub fn rearm(&mut self) {
        if let Some(active) = &self.active {
            active.store(true, Ordering::Release);
        }
    }

    /// Cancels the timer.
    pub fn cancel(&self) {
        if let Some(active) = &self.active {
            active.store(false, Ordering::Release);
        }
    }
}

impl Default for TimerGuard {
    /// Creates a new active guard that will share an atomic boolean with the
    /// timer and with all its clones, and will cancel the timer when one of
    /// the guards is dropped.
    fn default() -> Self {
        Self {
            active: Some(Arc::new(AtomicBool::new(true))),
            ignore_drop: false,
        }
    }
}

impl Drop for TimerGuard {
    fn drop(&mut self) {
        if !self.ignore_drop {
            self.cancel();
        }
    }
}

/// The timer manager is responsible for managing the active timers and
/// executing their callbacks when they expire.
///
/// Each CPU has its own timer manager, and a timer is always executed by the
/// manager of the CPU that registered it. The spinlock is therefore never
/// contended: it is only used to protect the list of timers against an
/// interrupt that would occur on the same CPU while the list is modified.
pub struct TimerManager {
    /// A list of active timers, protected by a spinlock to allow concurrent
    /// access. The timers in this list are not sorted, since I don't expect
    /// to have a large number of active timers at the same time until I have
    /// a more complete kernel. If performance becomes an issue, I can switch
    /// to a more efficient data structure without changing the public API of
    /// the timer manager.
    timers: Spinlock<Vec<Timer>>,
}

impl TimerManager {
    /// Creates a new `TimerManager` instance with empty timer queues.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            timers: Spinlock::new(Vec::new()),
        }
    }

    /// Registers a new timer with this timer manager and return a guard that
    /// can be dropped to cancel the timer. If a one-shot timer is already
    /// expired, it is executed immediately and the returned guard is inactive,
    /// unless the callback rearmed the timer: the timer is then registered
    /// again, and the returned guard is the one of the rearmed timer.
    ///
    /// A periodic timer is never executed immediately, even if it is already
    /// expired: it is executed when the expired timers are handled. Otherwise,
    /// a periodic timer whose next deadline is already past when it registers
    /// itself again after its callback would run its callback again from the
    /// callback, recursively.
    ///
    /// A timer is only ever registered again with the manager that ran it
    /// (see [`Timer::run_callback`]): it never moves to another manager.
    pub fn register_timer(&self, timer: Timer) -> TimerGuard {
        if timer.mode == TimerMode::OneShot && timer.expired() {
            if let Some(rearmed) = timer.run_callback() {
                self.register_timer(rearmed)
            } else {
                TimerGuard::dummy()
            }
        } else {
            let guard = timer.guard.clone();
            self.timers.lock().push(timer);
            guard
        }
    }

    /// Handles expired timers by executing their callbacks and removing them
    /// from the active timers list. Also removes timers that have been
    /// cancelled by dropping their guards.
    pub fn handle_expired_timers(&self) {
        // Remove the expired and the cancelled timers from the list, and
        // release the lock before doing anything else with them: dropping a
        // timer drops what its callback captured, whose destructor may use
        // the list of timers.
        // PERF: Instead of collecting the removed timers in a vector allocated
        // on the heap, we could instead allocate a fixed-size array on the
        // stack and fill it with them, and repeat this process until there are
        // no more timers to remove.
        let removed: Vec<Timer> = self
            .timers
            .lock()
            .extract_if(.., |timer| timer.expired() || !timer.active())
            .collect();

        // Execute the expired timers: a cancelled one is only dropped, by
        // `run_callback`. We need to do this outside of the lock on the active
        // timers list to allow callbacks to modify the active timers list.
        // Without this, a callback could deadlock the system by trying to
        // acquire the active timers list lock. The timers that must run again
        // are registered again with this manager.
        for timer in removed {
            if let Some(timer) = timer.run_callback() {
                self.register_timer(timer).ignore();
            }
        }
    }
}

impl Default for TimerManager {
    fn default() -> Self {
        Self::new()
    }
}

/// The timer manager of the current CPU. Each CPU handles its own timers in its
/// own timer interrupt, so the callback of a timer is always executed on the
/// CPU that registered it. This is required for callbacks that act on per-CPU
/// state (e.g. requesting a reschedule of the current task or spawning a future
/// on the executor of the current CPU), and also spreads the cost of handling
/// timers across all CPUs instead of putting everything on the BSP.
///
/// The cancellation of a timer is still possible from any CPU, since the guard
/// of a timer only shares an atomic boolean with it.
#[per_cpu]
static TIMER_MANAGER: TimerManager = TimerManager::new();

/// Initializes the timer subsystem.
///
/// # Safety
/// This function should only be called once during the kernel initialization
/// process, after the memory management subsystem has been set up, and before
/// any timers are registered or any timer-related functions are called.
#[init]
pub unsafe fn setup() {
    // Nothing to do for now, but this function exists to allow for future
    // initialization of the timer subsystem if needed without having to modify
    // the main function.
}

/// Registers a new timer with the timer manager of the current CPU: its
/// callback will be executed on this CPU when the timer expires.
///
/// See [`TimerManager::register_timer`] for more details since this function
/// is just a wrapper around it.
pub fn register(timer: Timer) -> TimerGuard {
    TIMER_MANAGER.local().register_timer(timer)
}

/// Schedules a new timer to execute the given callback at the specified
/// instant using the specified timer mode, which determines whether the
/// timer is a one-shot or a periodic timer.
///
/// The returned guard can be dropped to cancel the timer before it
/// expires. If the specified instant is in the past, the callback of a
/// one-shot timer will be executed immediately and the returned guard will be
/// inactive (unless the callback rearmed the timer), while a periodic timer
/// will be executed at the next timer tick.
pub fn schedule<F>(mode: TimerMode, at: Instant, callback: F) -> TimerGuard
where
    F: FnMut(&mut Timer) + Send + 'static,
{
    register(Timer::new(at, mode, Box::new(callback)))
}

/// Schedules a new timer to execute the given callback after the specified
/// duration has elapsed from the current time. The returned guard can be
/// dropped to cancel the timer before it expires.
pub fn schedule_in<F>(duration: Duration, callback: F) -> TimerGuard
where
    F: FnMut(&mut Timer) + Send + 'static,
{
    register(Timer::new(
        Instant::now() + duration,
        TimerMode::OneShot,
        Box::new(callback),
    ))
}

/// Schedules a new timer to execute the given callback at the specified
/// deadline. The returned guard can be dropped to cancel the timer before it
/// expires. If the deadline is in the past, the callback will be executed
/// immediately and the returned guard will be inactive, unless the callback
/// rearmed the timer.
pub fn schedule_at<F>(deadline: Instant, callback: F) -> TimerGuard
where
    F: FnMut(&mut Timer) + Send + 'static,
{
    register(Timer::new(deadline, TimerMode::OneShot, Box::new(callback)))
}

/// Schedules a new periodic timer to execute the given callback every time the
/// specified period elapses. The returned guard can be dropped to cancel the
/// timer. The first execution of the callback will be scheduled to occur after
/// the specified period elapses from the current time.
///
/// A period shorter than [`Timer::MIN_PERIOD`] is raised to it. See
/// [`Timer::new`] for the periods shorter than a tick.
pub fn schedule_periodic<F>(period: Duration, callback: F) -> TimerGuard
where
    F: FnMut(&mut Timer) + Send + 'static,
{
    register(Timer::new(
        Instant::now() + period,
        TimerMode::Periodic(period),
        Box::new(callback),
    ))
}

/// Handles the expired timers of the current CPU by executing their callbacks
/// and removing them from the active timers list. Also removes timers that
/// have been cancelled by dropping their guards.
///
/// This function should be called periodically by the architecture-specific
/// timer interrupt handler of each CPU to ensure that expired timers are
/// executed in a timely manner.
pub fn handle_expired_timers() {
    TIMER_MANAGER.local().handle_expired_timers();
}

/// Tests of the timers.
///
/// The expected behaviors are the documented contract of the timer API: a
/// timer never fires before its deadline, dropping any guard of a timer cancels
/// it unless the guard was ignored, an expired timer runs immediately when it
/// is registered (and the guard of a one-shot timer is then inactive), a
/// periodic timer fires once per period until it is cancelled, and a callback
/// runs on the processor that registered the timer. The tests use the real
/// clock of the kernel, driven by the timer interrupts.
#[cfg(test)]
mod tests {
    use alloc::{boxed::Box, sync::Arc, vec::Vec};
    use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    use super::{Timer, TimerGuard, TimerManager, TimerMode};
    use crate::{
        arch::{irq, smp},
        library::lock::spin::Spinlock,
        scheduler::preempt,
        test::{ktest, wait},
        time::{self, duration::Duration, instant::Instant},
    };

    /// A generous upper bound for anything that should happen "soon".
    const TIMEOUT: Duration = Duration::from_secs(2);

    /// Returns the time elapsed since `origin` in nanoseconds, to store it in
    /// an atomic.
    fn offset_since(origin: Instant) -> u64 {
        Instant::now().duration_since(origin).as_nanos()
    }

    /// Creates a one-shot timer counting its executions.
    fn counting_timer(deadline: Instant) -> (Timer, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let timer = Timer::new(deadline, TimerMode::OneShot, {
            let count = Arc::clone(&count);
            Box::new(move |_| {
                count.fetch_add(1, Ordering::SeqCst);
            })
        });
        (timer, count)
    }

    /// Waits until the given instant.
    fn wait_until(deadline: Instant) {
        assert!(wait::until(TIMEOUT, || Instant::now() >= deadline));
    }

    #[ktest]
    fn default_mode_is_one_shot() {
        assert_eq!(TimerMode::default(), TimerMode::OneShot);
    }

    #[ktest]
    fn dummy_guard_is_inactive() {
        assert!(!TimerGuard::dummy().is_active());
    }

    #[ktest]
    fn new_guard_is_active_and_shared_by_its_clones() {
        let guard = TimerGuard::default();
        let clone = guard.clone();
        assert!(guard.is_active() && clone.is_active());
        clone.cancel();
        assert!(
            !guard.is_active(),
            "Cancelling a clone did not cancel the timer"
        );
    }

    #[ktest]
    fn dropping_any_guard_cancels_the_timer() {
        let guard = TimerGuard::default();
        drop(guard.clone());
        assert!(!guard.is_active());
    }

    #[ktest]
    fn ignored_guard_keeps_the_timer_active() {
        let guard = TimerGuard::default();
        guard.clone().ignore();
        assert!(guard.is_active());
    }

    #[ktest]
    fn rearmed_guard_is_active_again() {
        let mut guard = TimerGuard::default();
        guard.cancel();
        guard.rearm();
        assert!(guard.is_active());
    }

    #[ktest]
    fn timer_expires_at_its_deadline() {
        let deadline = Instant::now() + Duration::from_millis(30);
        let (timer, _) = counting_timer(deadline);
        assert!(timer.active());
        assert_eq!(timer.expired(), Instant::now() >= deadline);
        wait_until(deadline);
        assert!(timer.expired(), "Timer not expired at its deadline");
    }

    #[ktest]
    fn manager_runs_the_callback_once_after_the_deadline() {
        let manager = TimerManager::new();
        let deadline = Instant::now() + Duration::from_millis(30);
        let (timer, count) = counting_timer(deadline);
        let guard = manager.register_timer(timer);
        assert!(guard.is_active());

        manager.handle_expired_timers();
        if Instant::now() < deadline {
            assert_eq!(
                count.load(Ordering::SeqCst),
                0,
                "Callback ran before the deadline"
            );
        }

        wait_until(deadline);
        manager.handle_expired_timers();
        assert_eq!(count.load(Ordering::SeqCst), 1);

        manager.handle_expired_timers();
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "A one-shot timer ran twice"
        );
        assert!(
            !guard.is_active(),
            "The guard of a completed timer is active"
        );
    }

    #[ktest]
    fn manager_never_runs_a_cancelled_timer() {
        let manager = TimerManager::new();
        let deadline = Instant::now() + Duration::from_millis(10);
        let (timer, count) = counting_timer(deadline);
        drop(manager.register_timer(timer));
        wait_until(deadline);
        manager.handle_expired_timers();
        assert_eq!(count.load(Ordering::SeqCst), 0, "A cancelled timer ran");
    }

    #[ktest]
    fn manager_never_runs_a_timer_cancelled_after_its_deadline() {
        let manager = TimerManager::new();
        let deadline = Instant::now() + Duration::from_millis(10);
        let (timer, count) = counting_timer(deadline);
        let guard = manager.register_timer(timer);
        wait_until(deadline);
        drop(guard);
        manager.handle_expired_timers();
        assert_eq!(count.load(Ordering::SeqCst), 0, "A cancelled timer ran");
    }

    /// Captured by the callback of a timer: records, when it is dropped,
    /// whether the list of timers of the manager was locked.
    struct LockProbe {
        manager: Arc<TimerManager>,
        dropped_under_lock: Arc<Spinlock<Option<bool>>>,
    }

    impl Drop for LockProbe {
        fn drop(&mut self) {
            let locked = self.manager.timers.is_locked();
            *self.dropped_under_lock.lock() = Some(locked);
        }
    }

    #[ktest]
    fn cancelled_timer_is_dropped_outside_of_the_lock() {
        // A capture dropped under the lock would deadlock the CPU if its
        // destructor registered or handled a timer.
        for delay in [Duration::ZERO, Duration::from_secs(60)] {
            let manager = Arc::new(TimerManager::new());
            let dropped_under_lock = Arc::new(Spinlock::new(None));
            let probe = LockProbe {
                manager: Arc::clone(&manager),
                dropped_under_lock: Arc::clone(&dropped_under_lock),
            };
            // Periodic, so that an expired timer is not run when registered.
            let timer = Timer::new(
                Instant::now() + delay,
                TimerMode::Periodic(Duration::from_secs(60)),
                Box::new(move |_| {
                    let _probe = &probe;
                }),
            );
            drop(manager.register_timer(timer));

            manager.handle_expired_timers();
            assert_eq!(
                *dropped_under_lock.lock(),
                Some(false),
                "Cancelled timer not dropped, or dropped under the lock"
            );
        }
    }

    #[ktest]
    fn manager_runs_an_expired_timer_when_registered() {
        let manager = TimerManager::new();
        let (timer, count) = counting_timer(Instant::now());
        let guard = manager.register_timer(timer);
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "Expired timer not run immediately"
        );
        assert!(
            !guard.is_active(),
            "The guard of an expired one-shot timer is active"
        );
        manager.handle_expired_timers();
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    /// What the callback of a timer observes the first time it runs: its
    /// lateness and the number of missed periods.
    type Observation = Arc<Spinlock<Option<(Duration, u64)>>>;

    /// Creates a periodic timer recording what its callback observes the first
    /// time it runs.
    fn observing_periodic_timer(deadline: Instant, period: Duration) -> (Timer, Observation) {
        let seen = Arc::new(Spinlock::new(None));
        let timer = Timer::new(deadline, TimerMode::Periodic(period), {
            let seen = Arc::clone(&seen);
            Box::new(move |timer: &mut Timer| {
                seen.lock()
                    .get_or_insert((timer.lateness(), timer.missed_periods()));
            })
        });
        (timer, seen)
    }

    #[ktest]
    fn expired_periodic_timer_is_not_run_when_registered() {
        let manager = TimerManager::new();
        let (timer, seen) = observing_periodic_timer(Instant::now(), Duration::from_millis(10));
        let guard = manager.register_timer(timer);
        assert!(
            seen.lock().is_none(),
            "An expired periodic timer ran when registered"
        );
        assert!(guard.is_active());
        manager.handle_expired_timers();
        assert!(
            seen.lock().is_some(),
            "An expired periodic timer did not run"
        );
    }

    #[ktest]
    fn periodic_callback_knows_how_late_it_runs() {
        // The timer is handled 25 ms after its deadline, with a period of
        // 10 ms: two whole periods elapsed after the deadline.
        let manager = TimerManager::new();
        let period = Duration::from_millis(10);
        let deadline = Instant::now() + period;
        let (timer, seen) = observing_periodic_timer(deadline, period);
        let guard = manager.register_timer(timer);
        wait_until(deadline + Duration::from_millis(25));
        manager.handle_expired_timers();
        drop(guard);

        let (lateness, missed) = seen.lock().expect("The timer did not run");
        assert!(
            lateness >= Duration::from_millis(25),
            "Lateness of {lateness:?}"
        );
        let expected = lateness.as_nanos() / period.as_nanos();
        assert_eq!(
            missed, expected,
            "Missed periods for a lateness of {lateness:?}"
        );
        assert!(missed >= 2);
    }

    #[ktest]
    fn on_time_periodic_callback_missed_no_period() {
        let manager = TimerManager::new();
        let period = Duration::from_millis(100);
        let deadline = Instant::now() + Duration::from_millis(5);
        let (timer, seen) = observing_periodic_timer(deadline, period);
        let guard = manager.register_timer(timer);
        wait_until(deadline);
        manager.handle_expired_timers();
        drop(guard);
        let (lateness, missed) = seen.lock().expect("The timer did not run");
        assert!(lateness < period);
        assert_eq!(missed, 0);
    }

    #[ktest]
    fn too_short_period_is_raised_to_the_minimum() {
        // A period of 1 ns must neither panic nor be used as is: the missed
        // periods are counted with the minimum period.
        let manager = TimerManager::new();
        let deadline = Instant::now();
        let (timer, seen) = observing_periodic_timer(deadline, Duration::from_nanos(1));
        let guard = manager.register_timer(timer);
        wait_until(deadline + Duration::from_millis(5));
        manager.handle_expired_timers();
        drop(guard);
        let (lateness, missed) = seen.lock().expect("The timer did not run");
        assert_eq!(missed, lateness.as_nanos() / Timer::MIN_PERIOD.as_nanos());
    }

    #[ktest]
    fn lateness_does_not_change_while_the_callback_runs() {
        // The missed periods are computed from the lateness when the callback
        // starts: a lateness measured again later in the callback could count
        // more periods than `missed_periods`.
        let manager = TimerManager::new();
        let deadline = Instant::now();
        let seen = Arc::new(Spinlock::new(None));
        let timer = Timer::new(deadline, TimerMode::Periodic(Timer::MIN_PERIOD), {
            let seen = Arc::clone(&seen);
            Box::new(move |timer: &mut Timer| {
                let before = timer.lateness();
                wait::for_duration(Duration::from_millis(3));
                seen.lock()
                    .get_or_insert((before, timer.lateness(), timer.missed_periods()));
            })
        });
        let guard = manager.register_timer(timer);
        wait_until(deadline + Duration::from_millis(2));
        manager.handle_expired_timers();
        drop(guard);
        let (before, after, missed) = seen.lock().expect("The timer did not run");
        assert_eq!(before, after, "The lateness changed while the callback ran");
        assert_eq!(missed, before.as_nanos() / Timer::MIN_PERIOD.as_nanos());
    }

    #[ktest]
    fn one_shot_callback_missed_no_period() {
        let manager = TimerManager::new();
        let missed = Arc::new(AtomicU64::new(u64::MAX));
        let deadline = Instant::now() + Duration::from_millis(5);
        let timer = Timer::new(deadline, TimerMode::OneShot, {
            let missed = Arc::clone(&missed);
            Box::new(move |timer: &mut Timer| {
                missed.store(timer.missed_periods(), Ordering::SeqCst);
            })
        });
        let _guard = manager.register_timer(timer);
        wait_until(deadline + Duration::from_millis(20));
        manager.handle_expired_timers();
        assert_eq!(missed.load(Ordering::SeqCst), 0);
    }

    #[ktest]
    fn manager_runs_all_the_expired_timers_and_only_them() {
        let manager = TimerManager::new();
        let start = Instant::now();
        let timers: Vec<_> = (1..=10u64)
            .map(|i| counting_timer(start + Duration::from_millis(20 * i)))
            .map(|(timer, count)| (manager.register_timer(timer), count))
            .collect();

        let middle = start + Duration::from_millis(100);
        wait_until(middle);
        manager.handle_expired_timers();
        let now = Instant::now();
        for (i, (_, count)) in timers.iter().enumerate() {
            let deadline = start + Duration::from_millis(20 * (i as u64 + 1));
            let ran = count.load(Ordering::SeqCst);
            if deadline <= middle {
                assert_eq!(ran, 1, "Expired timer {} not run", i + 1);
            } else if deadline > now {
                assert_eq!(ran, 0, "Timer {} run before its deadline", i + 1);
            }
        }

        wait_until(start + Duration::from_millis(200));
        manager.handle_expired_timers();
        assert!(
            timers
                .iter()
                .all(|(_, count)| count.load(Ordering::SeqCst) == 1)
        );
    }

    #[ktest]
    fn one_shot_timer_fires_after_its_deadline() {
        // The time of the callback is stored as an offset from `origin`, plus one
        // so that zero means that the callback has not run yet.
        let origin = Instant::now();
        let fired_at = Arc::new(AtomicU64::new(0));
        let delay = Duration::from_millis(20);
        let guard = time::timer::schedule_at(origin + delay, {
            let fired_at = Arc::clone(&fired_at);
            move |_| fired_at.store(offset_since(origin) + 1, Ordering::SeqCst)
        });

        assert!(wait::until(TIMEOUT, || fired_at.load(Ordering::SeqCst) != 0));
        let fired_at = Duration::from_nanos(fired_at.load(Ordering::SeqCst) - 1);
        assert!(
            fired_at >= delay,
            "The timer fired after {} ms instead of {} ms",
            fired_at.as_millis(),
            delay.as_millis()
        );
        drop(guard);
    }

    #[ktest]
    fn dropping_the_guard_cancels_the_timer() {
        let fired = Arc::new(AtomicBool::new(false));
        let guard = time::timer::schedule_in(Duration::from_millis(20), {
            let fired = Arc::clone(&fired);
            move |_| fired.store(true, Ordering::SeqCst)
        });
        drop(guard);
        wait::for_duration(Duration::from_millis(60));
        assert!(!fired.load(Ordering::SeqCst), "A cancelled timer fired");
    }

    #[ktest]
    fn ignored_guard_does_not_cancel_the_timer() {
        let fired = Arc::new(AtomicBool::new(false));
        time::timer::schedule_in(Duration::from_millis(10), {
            let fired = Arc::clone(&fired);
            move |_| fired.store(true, Ordering::SeqCst)
        })
        .ignore();
        assert!(wait::until(TIMEOUT, || fired.load(Ordering::SeqCst)));
    }

    #[ktest]
    fn timer_in_the_past_fires_immediately() {
        let fired = Arc::new(AtomicBool::new(false));
        let guard = time::timer::schedule_at(Instant::now(), {
            let fired = Arc::clone(&fired);
            move |_| fired.store(true, Ordering::SeqCst)
        });
        assert!(
            fired.load(Ordering::SeqCst),
            "An expired timer was not run immediately"
        );
        assert!(
            !guard.is_active(),
            "The guard of an expired one-shot timer is active"
        );
    }

    #[ktest]
    fn rearmed_one_shot_timer_fires_again() {
        let count = Arc::new(AtomicUsize::new(0));
        time::timer::schedule_in(Duration::from_millis(5), {
            let count = Arc::clone(&count);
            move |timer| {
                if count.fetch_add(1, Ordering::SeqCst) + 1 < 3 {
                    timer.deadline += Duration::from_millis(5);
                    timer.rearm();
                }
            }
        })
        .ignore();
        assert!(wait::until(TIMEOUT, || count.load(Ordering::SeqCst) == 3));
        wait::for_duration(Duration::from_millis(30));
        assert_eq!(
            count.load(Ordering::SeqCst),
            3,
            "A one-shot timer fired once too many"
        );
    }

    #[ktest(smp)]
    fn timer_callback_runs_on_the_registering_cpu() {
        for _ in 0..8 {
            let ran_on = Arc::new(AtomicUsize::new(usize::MAX));
            // The preemption is disabled to prevent the thread from migrating
            // to another processor between the identification and the
            // registration.
            let registered_on = preempt::without(|| {
                let ran_on = Arc::clone(&ran_on);
                time::timer::schedule_in(Duration::from_millis(3), move |_| {
                    ran_on.store(usize::from(smp::cpu_identifier()), Ordering::SeqCst);
                })
                .ignore();
                usize::from(smp::cpu_identifier())
            });
            assert!(wait::until(TIMEOUT, || ran_on.load(Ordering::SeqCst) != usize::MAX));
            assert_eq!(ran_on.load(Ordering::SeqCst), registered_on);
        }
    }

    #[ktest]
    fn periodic_timer_fires_once_per_period() {
        let count = Arc::new(AtomicUsize::new(0));
        let period = Duration::from_millis(10);
        let start = Instant::now();
        let guard = time::timer::schedule_periodic(period, {
            let count = Arc::clone(&count);
            move |_| {
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        wait::for_duration(Duration::from_millis(200));
        let elapsed = start.elapsed();
        let fired = count.load(Ordering::SeqCst);
        drop(guard);

        // The timer fires at `start + k * period` for k >= 1. Allow one tick of
        // jitter on each side.
        let expected = usize::try_from(elapsed.as_nanos() / period.as_nanos()).unwrap();
        assert!(
            fired + 1 >= expected && fired <= expected + 1,
            "Periodic timer fired {fired} times in {} ms, expected about {expected}",
            elapsed.as_millis()
        );
    }

    #[ktest]
    fn late_periodic_timer_keeps_its_phase() {
        // The timer is handled at least 35 ms after its first deadline, with a
        // period of 10 ms: the deadlines that passed (at least +10, +20 and
        // +30 ms) are skipped, and the next one is the first deadline of the
        // sequence still to come when the timer is registered again. The exact
        // instant of that registration is unknown: it lies between the clock
        // readings taken before and after handling the timer.
        let period = Duration::from_millis(10);
        let first = Instant::now();
        let deadlines = Arc::new(Spinlock::new(Vec::new()));
        let timer = Timer::new(first, TimerMode::Periodic(period), {
            let deadlines = Arc::clone(&deadlines);
            Box::new(move |timer: &mut Timer| deadlines.lock().push(timer.deadline))
        });
        let manager = TimerManager::new();
        let guard = manager.register_timer(timer);
        wait_until(first + Duration::from_millis(35));
        let before = Instant::now();
        manager.handle_expired_timers();
        let after = Instant::now();
        assert_eq!(
            deadlines.lock().len(),
            1,
            "A late periodic timer ran once per missed period"
        );

        // Once run, the timer is registered again with the same manager, which
        // runs it at its next deadline.
        let next = {
            let timers = manager.timers.lock();
            assert_eq!(
                timers.len(),
                1,
                "The periodic timer left the manager that ran it"
            );
            timers[0].deadline
        };
        assert!(
            next > before && next <= after + period,
            "Next deadline {:?} after the first one, handled between {:?} and {:?}",
            next.duration_since(first),
            before.duration_since(first),
            after.duration_since(first)
        );
        assert_eq!(
            next.duration_since(first).as_nanos() % period.as_nanos(),
            0,
            "The periodic timer lost its phase"
        );

        wait_until(next);
        manager.handle_expired_timers();
        assert_eq!(deadlines.lock().len(), 2);
        drop(guard);

        let deadlines = deadlines.lock();
        assert_eq!(deadlines[0], first);
        assert_eq!(deadlines[1], next);
    }

    /// Makes the only timer of the manager expire now, and handles it. The
    /// deadline is changed with the lock held, and the lock is released before
    /// the timer is handled, so that the test does not depend on how long the
    /// real clock takes to reach a deadline.
    fn expire_the_only_timer(manager: &TimerManager) {
        {
            let mut timers = manager.timers.lock();
            assert_eq!(timers.len(), 1, "The manager has not a single timer");
            timers[0].deadline = Instant::now();
        }
        manager.handle_expired_timers();
    }

    #[ktest]
    fn rearmed_one_shot_timer_stays_in_its_manager() {
        // The deadlines are far away: the timer only expires when the test
        // makes it expire, so its rearmed deadline is never already past.
        let manager = TimerManager::new();
        let count = Arc::new(AtomicUsize::new(0));
        let first = Instant::now() + Duration::from_secs(60);
        let timer = Timer::new(first, TimerMode::OneShot, {
            let count = Arc::clone(&count);
            Box::new(move |timer: &mut Timer| {
                if count.fetch_add(1, Ordering::SeqCst) == 0 {
                    timer.deadline = Instant::now() + Duration::from_secs(60);
                    timer.rearm();
                }
            })
        });
        let _guard = manager.register_timer(timer);
        expire_the_only_timer(&manager);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            manager.timers.lock().len(),
            1,
            "The rearmed timer left the manager that ran it"
        );

        expire_the_only_timer(&manager);
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert!(manager.timers.lock().is_empty());
    }

    #[ktest]
    fn guard_of_an_immediately_rearmed_one_shot_timer_cancels_it() {
        // An expired one-shot timer runs when it is registered: if its callback
        // rearms it, the returned guard is the one of the rearmed timer.
        let manager = TimerManager::new();
        let count = Arc::new(AtomicUsize::new(0));
        let timer = Timer::new(Instant::now(), TimerMode::OneShot, {
            let count = Arc::clone(&count);
            Box::new(move |timer: &mut Timer| {
                count.fetch_add(1, Ordering::SeqCst);
                timer.deadline = Instant::now() + Duration::from_secs(60);
                timer.rearm();
            })
        });
        let guard = manager.register_timer(timer);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(
            guard.is_active(),
            "The guard of a rearmed one-shot timer is inactive"
        );

        drop(guard);
        expire_the_only_timer(&manager);
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "Dropping the guard did not cancel the rearmed timer"
        );
        assert!(manager.timers.lock().is_empty());
    }

    #[ktest]
    fn scheduled_timers_start_at_the_requested_deadline() {
        let deadlines = Arc::new(Spinlock::new(Vec::new()));
        let record = || {
            let deadlines = Arc::clone(&deadlines);
            move |timer: &mut Timer| deadlines.lock().push(timer.deadline)
        };

        let at = Instant::now() + Duration::from_millis(10);
        let one_shot = time::timer::schedule(TimerMode::OneShot, at, record());
        assert!(wait::until(TIMEOUT, || deadlines.lock().len() == 1));
        assert!(Instant::now() >= at, "The timer ran before its deadline");
        drop(one_shot);

        // A periodic timer first expires one period after it is scheduled.
        let period = Duration::from_millis(20);
        let before = Instant::now();
        let periodic = time::timer::schedule_periodic(period, record());
        let after = Instant::now();
        assert!(wait::until(TIMEOUT, || deadlines.lock().len() == 2));
        drop(periodic);

        let deadlines = deadlines.lock();
        assert_eq!(deadlines[0], at);
        assert!(
            deadlines[1] >= before + period && deadlines[1] <= after + period,
            "First deadline of a periodic timer at {:?} after it was scheduled",
            deadlines[1].duration_since(before)
        );
    }

    #[ktest]
    fn periodic_timer_stops_when_cancelled() {
        let count = Arc::new(AtomicUsize::new(0));
        let guard = time::timer::schedule_periodic(Duration::from_millis(5), {
            let count = Arc::clone(&count);
            move |_| {
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        assert!(wait::until(TIMEOUT, || count.load(Ordering::SeqCst) >= 3));
        drop(guard);
        // A callback may be running on another processor while the guard is
        // dropped: allow it to complete.
        wait::for_duration(Duration::from_millis(10));
        let after_cancel = count.load(Ordering::SeqCst);
        wait::for_duration(Duration::from_millis(50));
        assert_eq!(
            count.load(Ordering::SeqCst),
            after_cancel,
            "A cancelled timer still fires"
        );
    }

    #[ktest]
    fn periodic_timer_cancelled_from_its_callback_stops() {
        // The guard is stored where the callback can reach it, and the callback
        // drops it (cancelling its own timer) the third time it runs.
        static GUARD: Spinlock<Option<TimerGuard>> = Spinlock::new(None);
        let count = Arc::new(AtomicUsize::new(0));

        irq::without(|| {
            let guard = time::timer::schedule_periodic(Duration::from_millis(5), {
                let count = Arc::clone(&count);
                move |_| {
                    if count.fetch_add(1, Ordering::SeqCst) + 1 == 3 {
                        drop(GUARD.lock().take());
                    }
                }
            });
            *GUARD.lock() = Some(guard);
        });

        assert!(wait::until(TIMEOUT, || count.load(Ordering::SeqCst) >= 3));
        wait::for_duration(Duration::from_millis(50));
        assert_eq!(
            count.load(Ordering::SeqCst),
            3,
            "A periodic timer cancelled by its own callback kept firing"
        );
    }
}
