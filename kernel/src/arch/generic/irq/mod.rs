//! The interrupts: enabling and disabling them on the current CPU, and the
//! interrupt lines of the devices, with their handlers.
//!
//! The handling of the interrupt lines is split in two layers, like in Linux
//! (`kernel/irq/` and the `irq_chip` of each interrupt controller):
//!
//! - This module is arch-neutral: it keeps the handler of each line
//!   ([`descriptor`]), registers and unregisters it ([`request`],
//!   [`Registration`]), and calls it ([`handle`]). It also keeps the statistics
//!   of the interrupts ([`stats`]).
//! - The architecture receives the interrupts, finds their line and calls
//!   [`handle`]. Like the other modules of `arch`, this module calls the
//!   functions of the architecture in `arch::target::irq`, which are listed in
//!   `docs/interrupts.md`: `check_line`, `activate_line` and `deactivate_line`
//!   for the lines, `end_of_interrupt`, and `instruction_pointer` and
//!   `from_user` for the state of the interrupted code (`Frame`). The guards
//!   count themselves with `irq_guard_enter`, `irq_guard_exit` and
//!   `irq_guards`, in `arch::target::percpu`.
//!
//! See `docs/interrupts.md`.
pub mod context;
pub mod descriptor;
pub mod handler;
pub mod line;
pub mod stats;

use core::marker::PhantomData;

pub use context::Context;
pub use descriptor::handle;
pub use handler::{Handler, IrqStatus};
pub use line::{Error, Line, Registration, request};

use crate::arch;

/// Returns the number of [`IrqGuard`]s alive on the current CPU. It is meant
/// for assertions: no guard may be alive when a thread is resumed, otherwise
/// it would run with the nesting of the scheduler.
///
/// A value that is not zero is stable: the interrupts are disabled, so the
/// code stays on its CPU.
#[must_use]
pub fn guards() -> usize {
    arch::target::percpu::irq_guards()
}

/// A guard that disables IRQs for the duration of its lifetime, and restores
/// them when the last guard of the CPU is dropped.
///
/// The guards can be nested and dropped in any order: the interrupts are
/// restored to the state they had before the first guard, once all the guards
/// are dropped. A guard cannot be sent to another thread, because dropping it
/// changes the state of the interrupts of the CPU that runs it, which is the
/// one that created it.
///
/// Like `preempt_count` in Linux, the guards of a CPU are counted, with the
/// state of the interrupts before the first one, in the per-CPU header of the
/// architecture.
///
/// This is useful for ensuring that IRQs are properly disabled and re-enabled
/// in a safe and ergonomic way.
#[derive(Debug)]
pub struct IrqGuard {
    /// Makes the guard neither [`Send`] nor [`Sync`].
    _cpu: PhantomData<*const ()>,
}

impl IrqGuard {
    /// Create a new `IrqGuard` by disabling the IRQs of the current CPU, and
    /// saving their state if this is the first guard. IRQs will be disabled
    /// for the duration of the `IrqGuard`'s lifetime, and restored to their
    /// previous state once all the guards of the CPU are dropped.
    #[must_use]
    pub fn new() -> Self {
        let state = save_and_disable();
        // SAFETY: The interrupts have just been disabled, and the per-CPU area
        // is set up as the first action of each CPU.
        unsafe { arch::target::percpu::irq_guard_enter(state == State::Enabled) };
        Self { _cpu: PhantomData }
    }
}

impl Default for IrqGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        // SAFETY: This guard is counted, and keeps the interrupts disabled.
        if let Some(enabled) = unsafe { arch::target::percpu::irq_guard_exit() } {
            // SAFETY: This is the state before the first guard, whose caller
            // could handle the interrupts it had enabled.
            unsafe { restore(State::from(enabled)) };
        }
    }
}

/// The state of IRQs, either enabled or disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Enabled,
    Disabled,
}

impl From<bool> for State {
    fn from(enabled: bool) -> Self {
        if enabled {
            State::Enabled
        } else {
            State::Disabled
        }
    }
}

/// Wait for an interrupt.
///
/// Depending on the architecture, this function may not work correctly if IRQs
/// are disabled and may wait indefinitely for an interrupt that will never
/// arrive. Therefore, it is advised to only call this function when IRQs are
/// enabled and working correctly.
pub fn wait() {
    crate::arch::target::irq::wait();
}

/// Enable IRQs.
///
/// # Safety
/// The caller must ensure that the kernel can handle IRQs correctly and that
/// enabling them is safe and will not cause any undefined behavior or memory
/// unsafety.
pub unsafe fn enable() {
    crate::arch::target::irq::enable();
}

/// Disable IRQs.
///
/// # Safety
/// Contrary to enabling IRQs, disabling them should be safe and should not
/// cause any side effect that could lead to undefined behavior.
pub fn disable() {
    arch::target::irq::disable();
}

/// Check if IRQs are enabled.
#[must_use]
pub fn enabled() -> bool {
    arch::target::irq::enabled()
}

/// Get the current state of IRQs, either enabled or disabled. The returned
/// state can be used to restore the state of IRQs later using [`restore()`].
#[must_use]
pub fn save() -> State {
    if enabled() {
        State::Enabled
    } else {
        State::Disabled
    }
}

/// Save the current state of IRQs and disable them. The returned state can be
/// used to restore the state of IRQs later using [`restore()`].
#[must_use]
pub fn save_and_disable() -> State {
    let state = save();
    disable();
    state
}

/// Restore the state of IRQs to the given state.
///
/// # Safety
/// This function is unsafe because it may enable IRQs, which can cause many,
/// many side effects that could lead to undefined behavior if the caller is
/// not careful. See the documentation of [`enable()`] for more details on the
/// safety requirements of enabling IRQs.
///
/// The [`IrqGuard`]s are not aware of this function: restoring the state while
/// one is alive enables the interrupts inside its critical section. Use a
/// guard (or [`without`]) unless the code must control the interrupts itself,
/// like the scheduler when it resumes a thread.
pub unsafe fn restore(state: State) {
    match state {
        State::Enabled => enable(),
        State::Disabled => disable(),
    }
}

/// Execute the given closure with IRQs disabled, returning the result of the
/// closure. If IRQs were already disabled, they will remain disabled after the
/// execution of the closure.
///
/// It is built on [`IrqGuard`], so it nests with the guards of the closure and
/// of its caller, whatever the order they are dropped in.
pub fn without<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let _guard = IrqGuard::new();
    f()
}

/// Execute the given closure with IRQs disabled, returning the result of the
/// closure. If IRQs were already disabled, they will remain disabled after the
/// execution of the closure.
///
/// This function is similar to [`without`], but it does not create an
/// [`IrqGuard`], but simply disables the interrupts and restores them to the
/// state they had when the function was called. It is useful for code that
/// must control the interrupts itself, like the scheduler when it resumes a
/// thread.
///
/// If unsure, use [`without`] instead, which is the correct choice for 99% of
/// the cases.
///
/// The closure must neither return nor keep alive an [`IrqGuard`], nor
/// anything that holds one (a spinlock guard, a per-CPU access): the state
/// restored at the end would enable the interrupts inside its critical
/// section, and dropping it would then disable them for good.
pub fn without_noguard<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let state = save_and_disable();
    let result = f();
    // SAFETY: The state was the one of the interrupts when the function was
    // called, therefore we can assume that restoring it is safe.
    unsafe { restore(state) };
    result
}

#[cfg(test)]
mod tests {
    use static_assertions::assert_not_impl_any;

    use super::{IrqGuard, disable, enabled, guards, without, without_noguard};
    use crate::test::ktest;

    // A guard restores the interrupts of the CPU that runs it: it cannot move
    // to another CPU.
    assert_not_impl_any!(IrqGuard: Send, Sync);

    /// Enables the interrupts, which are enabled in the test threads but may
    /// have been left disabled by a previous test of the same thread.
    fn enable() {
        // SAFETY: The interrupts are enabled in the test threads.
        unsafe { super::enable() };
    }

    #[ktest]
    fn guards_are_counted() {
        enable();
        assert_eq!(guards(), 0);
        let outer = IrqGuard::new();
        assert_eq!(guards(), 1);
        let inner = IrqGuard::new();
        assert_eq!(guards(), 2);
        drop(outer);
        assert_eq!(guards(), 1);
        drop(inner);
        assert_eq!(guards(), 0);
    }

    #[ktest]
    fn nested_guards_dropped_in_order_restore_enabled_interrupts() {
        enable();
        let outer = IrqGuard::new();
        let inner = IrqGuard::new();
        assert!(!enabled());
        drop(inner);
        assert!(!enabled());
        drop(outer);
        assert!(enabled());
    }

    #[ktest]
    fn nested_guards_dropped_out_of_order_restore_enabled_interrupts() {
        enable();
        let outer = IrqGuard::new();
        let inner = IrqGuard::new();

        // The outer guard saw the interrupts enabled, but they must stay
        // disabled for the inner one.
        drop(outer);
        assert!(!enabled(), "The outer guard enabled the interrupts");
        drop(inner);
        assert!(enabled(), "The last guard did not enable the interrupts");
    }

    #[ktest]
    fn guards_keep_disabled_interrupts_disabled_in_any_order() {
        for outer_first in [true, false] {
            disable();
            let outer = IrqGuard::new();
            let inner = IrqGuard::new();
            if outer_first {
                drop(outer);
                drop(inner);
            } else {
                drop(inner);
                drop(outer);
            }
            let state = enabled();
            enable();
            assert!(!state, "A guard enabled the interrupts");
        }
    }

    #[ktest]
    fn without_nests_with_the_guards_of_its_caller() {
        enable();
        let outer = IrqGuard::new();
        without(|| {
            drop(outer);
            assert!(!enabled(), "A guard enabled the interrupts in `without`");
        });
        assert!(enabled());
    }

    #[ktest]
    fn without_counts_its_guard() {
        enable();
        let outer = IrqGuard::new();
        assert_eq!(without(guards), 2);
        assert_eq!(guards(), 1);
        drop(outer);
        assert_eq!(without(guards), 1);
        assert_eq!(guards(), 0);
    }

    #[ktest]
    fn without_restores_the_interrupts_it_found() {
        enable();
        assert!(!without(enabled));
        assert!(enabled());

        disable();
        let state = without(enabled);
        let after = enabled();
        enable();
        assert!(!state && !after);
    }

    #[ktest]
    fn without_noguard_disables_the_interrupts_without_a_guard() {
        enable();
        let (inside, count) = without_noguard(|| (enabled(), guards()));
        assert!(!inside);
        assert_eq!(count, 0);
        assert!(enabled());
    }

    #[ktest]
    fn without_noguard_keeps_disabled_interrupts_disabled() {
        disable();
        let inside = without_noguard(enabled);
        let after = enabled();
        enable();
        assert!(!inside && !after);
    }
}
