//! Disabling the preemption of the current thread, without disabling the
//! interrupts.
//!
//! Each CPU counts the [`PreemptGuard`]s alive on it, like `preempt_count` in
//! Linux. While the counter is not zero, a trap that interrupts a thread
//! resumes it instead of returning to the scheduler: the interrupts are still
//! handled, but the thread keeps the CPU, and cannot move to another one.
//!
//! The scheduler is not entered at all while the counter is not zero, so the
//! work it does after each trap (the futures of the executor, the accounting
//! of the time slice) waits too. The CPU remembers that a trap was deferred,
//! and when the last guard is dropped, the thread returns to the scheduler
//! immediately if so, or if a request to reschedule is pending. If the guard
//! is dropped where the thread cannot yield (with the interrupts disabled, or
//! in a trap handler), the work waits for the next trap, at most one tick
//! later.
//!
//! The counter is per CPU rather than per thread, which is equivalent: a
//! thread never leaves its CPU with a guard alive (the scheduler checks it).
//!
//! Disabling the interrupts disables the preemption too, without a guard: no
//! interrupt can return to the scheduler, and the only trap that would (a
//! fault that kills the thread) requires the interrupts to be enabled. Like
//! `preemptible()` in Linux, [`enabled`] therefore checks both, while
//! [`count`] only counts the guards. This is why a spinlock, which disables
//! the interrupts, does not take a guard.
//!
//! A trap handler and the scheduler can never be preempted either, but
//! [`enabled`] does not detect it: this rule is implicit. A trap that
//! interrupts a trap handler or the scheduler always resumes it, since only a
//! trap that interrupts a thread outside of a trap handler returns to the
//! scheduler. Both usually run with the interrupts disabled, but not always
//! (the scheduler runs the executor with the interrupts enabled).
//!
//! TODO: Count the interrupt contexts in the per-CPU header, like the hardirq
//! count of Linux, once the kernel runs user threads: their system calls will
//! run in a trap handler, and must be preemptible. [`enabled`] will then check
//! this counter too, and a lock that only disables the preemption will be able
//! to check that it is never taken by an interrupt handler.
//!
//! See `docs/preemption.md`.
use core::{cell::Cell, marker::PhantomData};

use macros::per_cpu;

use crate::{arch, scheduler};

/// Whether a trap of the current CPU resumed its thread instead of returning
/// to the scheduler because a guard was alive.
#[per_cpu]
static PENDING: Cell<bool> = Cell::new(false);

/// A guard that disables the preemption of the current thread for the
/// duration of its lifetime, without disabling the interrupts.
///
/// The guards can be nested and dropped in any order: the thread can be
/// preempted again once all the guards of its CPU are dropped. A guard cannot
/// be sent to another thread, because dropping it changes the counter of the
/// CPU that runs it, which is the one that created it.
#[derive(Debug)]
#[must_use = "The preemption is enabled again as soon as the guard is dropped"]
pub struct PreemptGuard {
    /// Makes the guard neither [`Send`] nor [`Sync`].
    _cpu: PhantomData<*const ()>,
}

impl PreemptGuard {
    /// Disables the preemption of the current thread until the returned guard,
    /// and all the other guards of the CPU, are dropped.
    pub fn new() -> Self {
        arch::target::percpu::preempt_increment();
        Self { _cpu: PhantomData }
    }
}

impl Default for PreemptGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PreemptGuard {
    /// Enables the preemption again if this is the last guard. The thread then
    /// returns to the scheduler immediately if a trap was deferred, or if a
    /// request to reschedule is pending.
    fn drop(&mut self) {
        debug_assert_ne!(count(), 0, "More preemption guards dropped than created");
        arch::target::percpu::preempt_decrement();

        // A trap handler (and the scheduler) must not yield: the trap it
        // handles returns to the scheduler once it is done, if needed. An
        // interrupt may serve the request between these checks and the yield,
        // which then happens for nothing.
        if enabled()
            && arch::thread::in_thread()
            && (PENDING.local().get() || scheduler::need_reschedule())
        {
            arch::thread::yield_now();
        }
    }
}

/// Remembers that a trap of the current CPU could not return to the scheduler
/// because the preemption was disabled. It must be called by the trap handler.
pub(crate) fn set_pending() {
    PENDING.local().set(true);
}

/// Forgets the deferred trap of the current CPU, if any: the scheduler is
/// running.
pub(crate) fn clear_pending() {
    PENDING.local().set(false);
}

/// Returns the number of [`PreemptGuard`]s alive on the current CPU. It does
/// not tell whether the thread can be preempted: see [`enabled`].
///
/// The value is meaningful for the calling thread: if it is not zero, the
/// thread cannot move to another CPU, so the value cannot change behind its
/// back; if it is zero, the thread may move, but it holds no guard, and the
/// counter of any CPU it runs on is zero too (a thread never leaves its CPU
/// with a guard alive). It is meant for assertions.
#[must_use]
pub fn count() -> usize {
    arch::target::percpu::preempt_count()
}

/// Returns true if the current thread can be preempted: no [`PreemptGuard`]
/// is alive on the current CPU, and the interrupts are enabled (see the
/// documentation of the module).
///
/// It must only be called from a thread: in a trap handler or in the
/// scheduler, which can never be preempted, it may return true (see the
/// documentation of the module).
#[must_use]
pub fn enabled() -> bool {
    count() == 0 && arch::irq::enabled()
}

/// Executes the given closure with the preemption disabled, returning the
/// result of the closure. The interrupts are left as they are.
///
/// It is built on [`PreemptGuard`], so it nests with the guards of the closure
/// and of its caller, whatever the order they are dropped in.
pub fn without<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let _guard = PreemptGuard::new();
    f()
}

#[cfg(test)]
mod tests {
    use alloc::sync::Arc;
    use core::sync::atomic::{AtomicBool, Ordering};

    use static_assertions::assert_not_impl_any;

    use super::{PreemptGuard, clear_pending, count, enabled, without};
    use crate::{
        arch::{self, irq, smp},
        future,
        library::lock::spin::Spinlock,
        scheduler::{self, policy::rr::RoundRobin},
        test::{ktest, wait},
        time::{duration::Duration, instant::Instant},
    };

    // Dropping a guard changes the counter of the CPU that runs it: it cannot
    // move to another CPU.
    assert_not_impl_any!(PreemptGuard: Send, Sync);

    /// Enables the interrupts, which are enabled in the test threads but may
    /// have been left disabled by a previous test of the same thread.
    fn enable_irq() {
        // SAFETY: The interrupts are enabled in the test threads.
        unsafe { irq::enable() };
    }

    /// Spawns a thread, and returns the flag it sets once it runs.
    fn spawn_witness() -> Arc<AtomicBool> {
        let ran = Arc::new(AtomicBool::new(false));
        scheduler::spawn({
            let ran = Arc::clone(&ran);
            move || ran.store(true, Ordering::SeqCst)
        });
        ran
    }

    #[ktest]
    fn guards_are_counted() {
        enable_irq();
        assert_eq!(count(), 0);
        assert!(enabled());
        let outer = PreemptGuard::new();
        assert_eq!(count(), 1);
        let inner = PreemptGuard::new();
        assert_eq!(count(), 2);
        assert!(!enabled());
        drop(outer);
        assert_eq!(count(), 1);
        drop(inner);
        assert_eq!(count(), 0);
        assert!(enabled());
    }

    #[ktest]
    fn without_nests_with_the_guards_of_its_caller() {
        enable_irq();
        let outer = PreemptGuard::new();
        without(|| {
            drop(outer);
            assert!(!enabled(), "A guard enabled the preemption in `without`");
        });
        assert!(enabled());
        assert_eq!(without(count), 1);
    }

    #[ktest]
    fn a_guard_leaves_the_interrupts_as_they_are() {
        enable_irq();
        let guard = PreemptGuard::new();
        assert!(irq::enabled());
        drop(guard);
        assert!(irq::enabled());

        irq::disable();
        let guard = PreemptGuard::new();
        drop(guard);
        let state = irq::enabled();
        enable_irq();
        assert!(!state, "A guard enabled the interrupts");
    }

    #[ktest]
    fn disabled_interrupts_disable_the_preemption_without_a_guard() {
        enable_irq();
        let (inside, guards) = irq::without(|| (enabled(), count()));
        assert!(
            !inside,
            "The preemption is enabled with the interrupts disabled"
        );
        assert_eq!(guards, 0);
        assert!(enabled());
    }

    #[ktest]
    fn a_spinlock_disables_the_preemption_while_it_is_held() {
        enable_irq();
        let lock = Spinlock::new(());
        let guard = lock.lock();
        assert!(!enabled());
        assert_eq!(count(), 0, "A spinlock took a preemption guard");
        drop(guard);
        assert!(enabled());
    }

    /// The other CPUs are parked in the tests below: a spawned thread can only
    /// run on the CPU of the test, once the thread of the test gives it up.
    #[ktest]
    fn dropping_the_last_guard_serves_a_pending_request() {
        enable_irq();
        // Several attempts, so that a timer interrupt right after the drop
        // cannot make the test pass on its own.
        for _ in 0..10 {
            let guard = PreemptGuard::new();
            let ran = spawn_witness();
            scheduler::set_need_reschedule(true);
            // A timer interrupt may have been deferred already: forget it, so
            // that only the request is left.
            clear_pending();
            drop(guard);
            assert!(ran.load(Ordering::SeqCst), "The request was not served");
        }
    }

    #[ktest]
    fn dropping_a_nested_guard_does_not_yield() {
        enable_irq();
        let outer = PreemptGuard::new();
        let inner = PreemptGuard::new();
        let ran = spawn_witness();
        scheduler::set_need_reschedule(true);
        drop(inner);
        assert!(!ran.load(Ordering::SeqCst), "The thread gave up its CPU");
        drop(outer);
        assert!(ran.load(Ordering::SeqCst));
    }

    #[ktest]
    fn dropping_a_guard_with_interrupts_disabled_does_not_yield() {
        enable_irq();
        let guard = PreemptGuard::new();
        let ran = spawn_witness();
        irq::without(|| {
            scheduler::set_need_reschedule(true);
            drop(guard);
            assert!(!ran.load(Ordering::SeqCst), "The thread gave up its CPU");
        });
        // The request is served by the next trap.
        assert!(wait::until(Duration::from_secs(5), || ran.load(Ordering::SeqCst)));
    }

    #[ktest]
    fn dropping_a_guard_in_the_scheduler_does_not_yield() {
        enable_irq();
        let done = Arc::new(AtomicBool::new(false));
        // A future is polled by the scheduler, with the interrupts enabled:
        // yielding from there would panic.
        future::executor::spawn({
            let done = Arc::clone(&done);
            async move {
                assert!(irq::enabled());
                assert!(!arch::thread::in_thread());
                let guard = PreemptGuard::new();
                scheduler::set_need_reschedule(true);
                drop(guard);
                done.store(true, Ordering::SeqCst);
            }
        });
        assert!(wait::until(Duration::from_secs(5), || done.load(Ordering::SeqCst)));
    }

    /// Like the next test, this one runs while the other CPUs are parked.
    #[ktest]
    fn dropping_the_last_guard_runs_the_deferred_preemption() {
        enable_irq();
        // Several attempts, so that a timer interrupt right after the drop
        // cannot make the test pass on its own.
        for _ in 0..10 {
            let ran = Arc::new(AtomicBool::new(false));
            let guard = PreemptGuard::new();
            {
                let ran = Arc::clone(&ran);
                scheduler::spawn(move || ran.store(true, Ordering::SeqCst));
            }
            // Longer than the time slice of this thread.
            wait::for_duration(RoundRobin::QUANTUM + Duration::from_millis(10));
            assert!(!ran.load(Ordering::SeqCst), "The thread was preempted");

            drop(guard);
            assert!(
                ran.load(Ordering::SeqCst),
                "The thread kept the CPU after its last guard was dropped"
            );
        }
    }

    /// The other CPUs are parked while the test runs (it is not declared with
    /// `smp`): the spawned thread can only run on the CPU of the test.
    #[ktest]
    fn a_thread_is_not_preempted_while_a_guard_is_alive() {
        enable_irq();
        let ran = Arc::new(AtomicBool::new(false));
        let guard = PreemptGuard::new();
        let cpu = smp::cpu_identifier();
        {
            let ran = Arc::clone(&ran);
            scheduler::spawn(move || ran.store(true, Ordering::SeqCst));
        }

        // The clock advances with the timer interrupts: they are handled while
        // the guard is alive, but the thread keeps the CPU.
        let start = Instant::now();
        wait::for_duration(Duration::from_millis(100));
        assert!(Instant::now().duration_since(start) >= Duration::from_millis(100));
        assert!(irq::enabled());
        assert!(!ran.load(Ordering::SeqCst), "The thread was preempted");
        assert_eq!(
            smp::cpu_identifier(),
            cpu,
            "The thread moved to another CPU"
        );

        drop(guard);
        assert!(wait::until(Duration::from_secs(5), || ran.load(Ordering::SeqCst)));
    }
}
