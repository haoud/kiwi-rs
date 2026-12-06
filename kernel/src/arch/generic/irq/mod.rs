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

pub use context::Context;
pub use descriptor::handle;
pub use handler::{Handler, IrqStatus};
pub use line::{Error, Line, Registration, request};

use crate::arch;

/// A guard that disables IRQs for the duration of its lifetime and restores
/// the previous state of IRQs when dropped.
///
/// This is useful for ensuring that IRQs are properly disabled and re-enabled
/// in a safe and ergonomic way.
#[derive(Debug)]
pub struct IrqGuard {
    state: State,
}

impl IrqGuard {
    /// Create a new `IrqGuard` by saving the current state of IRQs and
    /// disabling them. Interrupts will be disabled for the duration of
    /// the `IrqGuard`'s lifetime, and will be restored to their previous
    /// state when the `IrqGuard` is dropped.
    #[must_use]
    pub fn new() -> Self {
        let state = save_and_disable();
        Self { state }
    }
}

impl Default for IrqGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        // SAFETY: We checked that IRQs were enabled before disabling them.
        // Thus, it is safe to assume that enabling them again is safe since
        // it should not cause any undefined behavior for the caller if they
        // were already enabled and working correctly.
        unsafe {
            restore(self.state);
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
pub unsafe fn restore(state: State) {
    match state {
        State::Enabled => enable(),
        State::Disabled => disable(),
    }
}

/// Execute the given closure with IRQs disabled, returning the result of the
/// closure. If IRQs were already disabled, they will remain disabled after the
/// execution of the closure.
pub fn without<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let state = save_and_disable();
    let ret = f();

    // SAFETY: We checked that IRQs were enabled before disabling them.
    // Thus, it is safe to assume that enabling them again is safe since
    // it should not cause any undefined behavior for the caller if they
    // were already enabled and working correctly.
    unsafe {
        restore(state);
    };
    ret
}
