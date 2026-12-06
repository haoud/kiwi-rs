//! The interrupt lines, and the registration of their handlers.
//!
//! A line has at most one handler: the lines are not shared. A line is
//! enabled on the interrupt controller of the architecture (`activate_line`)
//! when its handler is registered, and disabled (`deactivate_line`) when it is
//! unregistered, both while holding the lock of its descriptor.
use super::{Handler, descriptor};
use crate::arch;

/// An interrupt line of the platform, numbered like the global system
/// interrupts of ACPI: on a PC, it is the input pin of the I/O APIC, and the
/// legacy ISA interrupts use the lines 0 to 15.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Line(u32);

impl Line {
    /// The number of lines the kernel can handle: the lines are numbered from
    /// 0 to `MAX - 1`. The interrupt controller may have fewer lines.
    pub const MAX: usize = 256;

    /// Creates the line with the given number.
    #[must_use]
    pub const fn new(number: u32) -> Self {
        Self(number)
    }

    /// Returns the number of the line.
    #[must_use]
    pub const fn number(self) -> u32 {
        self.0
    }

    /// Returns the number of the line as an index of a table of [`Line::MAX`]
    /// entries, or `None` if the line is beyond.
    #[must_use]
    pub fn index(self) -> Option<usize> {
        usize::try_from(self.0)
            .ok()
            .filter(|&index| index < Self::MAX)
    }
}

/// The errors of the registration of interrupt handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Error {
    /// No vector is left for the line.
    NoFreeVector,
    /// The line already has a handler: the lines are not shared.
    LineBusy,
    /// The line does not exist on this platform.
    InvalidLine,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::NoFreeVector => "no free interrupt vector",
            Self::LineBusy => "interrupt line already in use",
            Self::InvalidLine => "invalid interrupt line",
        })
    }
}

impl core::error::Error for Error {}

/// The handler registered for an interrupt line. The handler stays registered
/// until the registration is dropped, which disables the line.
///
/// Dropping the registration waits for its handler to return if it is running
/// on another CPU: once dropped, the handler is never called again, and the
/// state it uses can be freed. It must therefore not be dropped by a handler.
#[derive(Debug)]
#[must_use = "dropping the registration unregisters the handler"]
pub struct Registration {
    line: Line,
}

impl Registration {
    /// Returns the line of the handler.
    #[must_use]
    pub const fn line(&self) -> Line {
        self.line
    }

    /// Keeps the handler registered until the kernel is reset. This is
    /// useful for the drivers that are never unloaded, such as the keyboard.
    pub fn never_unloaded(self) {
        core::mem::forget(self);
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let handler = descriptor::get(self.line).with_lock(|descriptor| {
            arch::target::irq::deactivate_line(self.line);
            descriptor.unregister()
        });
        drop(handler);
    }
}

/// Registers `handler` for the interrupt line `line`, and enables the line.
/// The lines are not shared: a line has at most one handler.
///
/// The handler stays registered until the returned [`Registration`] is
/// dropped, which disables the line.
///
/// `name` names the handler for debugging (e.g. `ps2-keyboard`), like the
/// name given to `request_irq` in Linux: the debug console displays it. It is
/// copied and truncated to [`NAME_MAX`](super::descriptor::NAME_MAX) bytes, so
/// it does not need to outlive the registration.
///
/// # Errors
/// - [`Error::InvalidLine`] if the line does not exist.
/// - [`Error::LineBusy`] if the line already has a handler.
/// - [`Error::NoFreeVector`] if no vector is left for the line.
pub fn request(line: Line, name: &str, handler: Handler) -> Result<Registration, Error> {
    if line.index().is_none() {
        return Err(Error::InvalidLine);
    }

    arch::target::irq::check_line(line)?;
    let mut descriptor = descriptor::get(line).lock();
    if descriptor.has_handler() {
        return Err(Error::LineBusy);
    }
    // The handler is registered before the line is enabled: an interrupt
    // received right after is handled. If the line cannot be enabled, the
    // handler is dropped with the error, after the lock is released.
    descriptor.register(name, handler);
    if let Err(error) = arch::target::irq::activate_line(line) {
        let handler = descriptor.unregister();
        drop(descriptor);
        drop(handler);
        return Err(error);
    }
    Ok(Registration { line })
}

#[cfg(test)]
mod tests {
    use alloc::sync::Arc;

    use crate::{
        arch::irq::{self, Error, Handler, IrqStatus, Line},
        test::ktest,
    };

    /// A line that no device of the test machine uses.
    const UNUSED_LINE: Line = Line::new(5);

    fn not_mine() -> Handler {
        Handler::function(|_| IrqStatus::NotHandled)
    }

    #[ktest]
    fn line_has_a_single_handler() {
        let registration = irq::request(UNUSED_LINE, "test", not_mine()).unwrap();
        assert_eq!(registration.line(), UNUSED_LINE);
        assert_eq!(
            irq::request(UNUSED_LINE, "test", not_mine()).map(|_| ()),
            Err(Error::LineBusy)
        );
        // The line can be requested again once its handler is unregistered.
        drop(registration);
        drop(irq::request(UNUSED_LINE, "test", not_mine()).unwrap());
    }

    #[ktest]
    fn requesting_a_missing_line_fails() {
        for line in [Line::new(256), Line::new(u32::MAX)] {
            assert_eq!(
                irq::request(line, "test", not_mine()).map(|_| ()),
                Err(Error::InvalidLine)
            );
        }
    }

    #[ktest]
    fn dropping_a_registration_frees_its_closure() {
        let state = Arc::new(());
        let handler = {
            let state = Arc::clone(&state);
            Handler::closure(move |_| {
                let _ = &state;
                IrqStatus::NotHandled
            })
        };
        let registration = irq::request(UNUSED_LINE, "test", handler).unwrap();
        assert_eq!(Arc::strong_count(&state), 2);
        drop(registration);
        assert_eq!(Arc::strong_count(&state), 1);
    }
}
