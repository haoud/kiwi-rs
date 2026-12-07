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
//!   `from_user` for the state of the interrupted code (`Frame`).
//!
//! See `docs/interrupts.md`.
pub mod context;
pub mod descriptor;
pub mod handler;
pub mod line;
pub mod stats;

use core::{
    cell::Cell,
    marker::PhantomData,
    sync::atomic::{Ordering, compiler_fence},
};

pub use context::Context;
pub use descriptor::handle;
pub use handler::{Handler, IrqStatus};
pub use line::{Error, Line, Registration, request};
use macros::per_cpu;

use crate::arch;

/// The nesting of the [`IrqGuard`]s of a CPU.
///
/// Like `preempt_count` in Linux, it is what lets the guards be dropped in any
/// order: the interrupts are only restored once the last guard is dropped, and
/// to the state they had when the first one was created.
struct Nesting {
    /// The number of guards alive on this CPU.
    depth: Cell<usize>,

    /// The state of the interrupts when the first guard was created. It is
    /// only meaningful while `depth` is not zero.
    state: Cell<State>,
}

/// The nesting of the guards of each CPU.
#[per_cpu]
static NESTING: Nesting = Nesting {
    depth: Cell::new(0),
    state: Cell::new(State::Disabled),
};

/// Returns the number of [`IrqGuard`]s alive on the current CPU. It is meant
/// for assertions: no guard may be alive when a thread is resumed, otherwise
/// it would run with the nesting of the scheduler.
#[must_use]
pub fn guards() -> usize {
    let state = save_and_disable();
    // SAFETY: The interrupts are disabled, so the CPU cannot change.
    let depth = unsafe { local_nesting() }.depth.get();
    // SAFETY: The interrupts were in this state when the function was called.
    unsafe { restore(state) };
    depth
}

/// Returns the nesting of the current CPU.
///
/// # Safety
/// The interrupts must be disabled for as long as the returned reference is
/// used, so that the code is not moved to another CPU, nor interrupted by a
/// handler that uses the guards (which restore the nesting they found before
/// returning).
unsafe fn local_nesting() -> &'static Nesting {
    // SAFETY: The variable is initialized, since the per-CPU area of each CPU
    // is set up as its first action (`arch::percpu::setup_at`), and only the
    // current CPU accesses its own copy, with its interrupts disabled. It
    // cannot use `PerCpu::local`, which takes a guard.
    unsafe { NESTING.local_unchecked().as_ref().unwrap_unchecked() }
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
        // SAFETY: The interrupts have just been disabled.
        let nesting = unsafe { local_nesting() };

        // A non-maskable interrupt can arrive between any two of these steps,
        // and its handler takes guards (the log is behind a lock). The depth
        // is raised before the state is saved, so that such a guard nests
        // instead of overwriting the state with the one it finds (the
        // interrupts are already disabled). The fence keeps the compiler from
        // reordering the stores.
        let depth = nesting.depth.get();
        nesting.depth.set(depth + 1);
        compiler_fence(Ordering::SeqCst);
        if depth == 0 {
            nesting.state.set(state);
        }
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
        // The interrupts are disabled by this guard, or by another one of the
        // CPU that is still alive.
        // SAFETY: The interrupts are disabled.
        let nesting = unsafe { local_nesting() };

        // The state is read while the guard is still counted, so that a
        // non-maskable interrupt in between nests (see `new`).
        let depth = nesting.depth.get() - 1;
        let state = nesting.state.get();
        compiler_fence(Ordering::SeqCst);
        nesting.depth.set(depth);
        if depth == 0 {
            // SAFETY: This is the state before the first guard, whose caller
            // could handle the interrupts it had enabled.
            unsafe { restore(state) };
        }
    }
}

/// The state of IRQs, either enabled or disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Enabled,
    Disabled,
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
