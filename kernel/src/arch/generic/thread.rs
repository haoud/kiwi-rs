pub use crate::arch::target::thread::{KernelThreadStart, Thread};
use crate::{arch, library::lock::spin::Spinlock, scheduler};

/// Executes the given thread. This function will switch to the context of
/// the given thread and start executing it. When the thread is interrupted,
/// its context will be saved and this function will return normally to the
/// caller.
///
/// The thread is only locked to take its context and to give it back: the lock
/// is not held while the thread runs, otherwise the thread would run with
/// the interrupt guard of this lock alive.
///
/// The interrupts of the current CPU must be disabled, without any
/// [`IrqGuard`](crate::arch::irq::IrqGuard) alive: the thread starts with the
/// interrupts of its own context, and its locks must not be nested with the
/// guards of the scheduler. No
/// [`PreemptGuard`](crate::scheduler::preempt::PreemptGuard) must be alive
/// either, otherwise the thread would inherit the counter of the scheduler.
pub fn execute(thread: &Spinlock<Thread>) {
    debug_assert!(!arch::irq::enabled());
    debug_assert_eq!(scheduler::preempt::count(), 0);
    arch::target::thread::execute(thread);
}

/// Returns whether the current CPU is running the code of a thread, as opposed
/// to a trap handler or the scheduler: only a thread can [`yield_now`].
#[must_use]
pub fn in_thread() -> bool {
    arch::target::thread::in_thread()
}

/// Saves the context of the current thread and returns to the scheduler
/// immediately, without waiting for an interrupt. This function returns once
/// the scheduler resumes the thread, which may be right away if the policy
/// lets it continue: to ask for another thread to run, use
/// [`scheduler::schedule`].
///
/// If the interrupts or the preemption are disabled, the caller must not
/// yield: another thread would run in the middle of its critical section (see
/// [`scheduler::preempt::enabled`]).
///
/// # Panics
/// This function panics if the interrupts or the preemption are disabled, or
/// if it is not called from a thread (see [`in_thread`]).
pub fn yield_now() {
    assert!(
        scheduler::preempt::enabled(),
        "Yielding with the interrupts or the preemption disabled"
    );
    arch::target::thread::yield_now();
}

/// Exits the current thread. This function will terminate the current thread
/// and switch to the next thread in the scheduler.
pub fn exit() -> ! {
    arch::target::thread::exit();
}

#[cfg(test)]
mod tests {
    use alloc::sync::Arc;
    use core::sync::atomic::{AtomicBool, Ordering};

    use super::{in_thread, yield_now};
    use crate::{
        arch::irq,
        future,
        scheduler::preempt,
        test::{ktest, wait},
        time::{self, duration::Duration},
    };

    #[ktest]
    fn a_thread_is_in_a_thread() {
        assert!(in_thread());
    }

    #[ktest]
    fn a_trap_handler_is_not_in_a_thread() {
        let seen = Arc::new(AtomicBool::new(true));
        let done = Arc::new(AtomicBool::new(false));
        // The callbacks of the timers run in the timer interrupt.
        let _timer = time::timer::schedule_in(Duration::from_millis(1), {
            let (seen, done) = (Arc::clone(&seen), Arc::clone(&done));
            move |_| {
                seen.store(in_thread(), Ordering::SeqCst);
                done.store(true, Ordering::SeqCst);
            }
        });
        assert!(wait::until(Duration::from_secs(5), || done.load(Ordering::SeqCst)));
        assert!(!seen.load(Ordering::SeqCst));
    }

    #[ktest]
    fn the_scheduler_is_not_in_a_thread() {
        let seen = Arc::new(AtomicBool::new(true));
        let done = Arc::new(AtomicBool::new(false));
        // The futures are polled by the scheduler.
        future::executor::spawn({
            let (seen, done) = (Arc::clone(&seen), Arc::clone(&done));
            async move {
                seen.store(in_thread(), Ordering::SeqCst);
                done.store(true, Ordering::SeqCst);
            }
        });
        assert!(wait::until(Duration::from_secs(5), || done.load(Ordering::SeqCst)));
        assert!(!seen.load(Ordering::SeqCst));
    }

    #[ktest(should_panic(expected = "Yielding with the interrupts or the preemption disabled"))]
    fn yielding_with_the_interrupts_disabled_panics() {
        irq::without(yield_now);
    }

    #[ktest(should_panic(expected = "Yielding with the interrupts or the preemption disabled"))]
    fn yielding_with_the_preemption_disabled_panics() {
        preempt::without(yield_now);
    }
}
