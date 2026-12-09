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

/// Exits the current thread. This function will terminate the current thread
/// and switch to the next thread in the scheduler.
pub fn exit() -> ! {
    arch::target::thread::exit();
}
