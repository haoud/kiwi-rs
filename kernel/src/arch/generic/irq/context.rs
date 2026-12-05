//! The context of an interrupt, given to its handler.
use core::cell::Cell;

use crate::arch::{self, target::irq::InterruptFrame};

use super::Line;

/// The context of an interrupt, given to its handler: what was interrupted,
/// and whether the end of the interrupt was already signaled.
#[derive(Debug)]
pub struct Context<'a> {
    line: Option<Line>,
    frame: &'a InterruptFrame,
    acknowledged: Cell<bool>,
}

impl<'a> Context<'a> {
    /// Creates the context of an interrupt of the line `line` (`None` for an
    /// interrupt of the CPU itself, such as its timer), which interrupted the
    /// code whose state is saved in `frame`.
    #[must_use]
    pub const fn new(line: Option<Line>, frame: &'a InterruptFrame) -> Self {
        Self {
            line,
            frame,
            acknowledged: Cell::new(false),
        }
    }

    /// Returns the line of the interrupt, or `None` for an interrupt of the
    /// CPU itself.
    #[must_use]
    pub const fn line(&self) -> Option<Line> {
        self.line
    }

    /// Returns the address of the instruction that was interrupted (the next
    /// one to run when the interrupted code resumes).
    #[must_use]
    pub fn instruction_pointer(&self) -> usize {
        arch::target::irq::instruction_pointer(self.frame)
    }

    /// Returns whether the interrupted code ran in user mode.
    #[must_use]
    pub fn from_user(&self) -> bool {
        arch::target::irq::from_user(self.frame)
    }

    /// Signals the end of the interrupt to the interrupt controller now,
    /// instead of after the handler of the line. Does nothing if it was
    /// already signaled.
    ///
    /// A handler does it when it may wait for the next interrupt of the same
    /// line, or of a lower priority, before returning: until the end of the
    /// interrupt is signaled, the interrupt controller may not deliver them.
    pub fn acknowledge_irq(&self) {
        if !self.acknowledged.replace(true) {
            arch::target::irq::end_of_interrupt();
        }
    }

    /// Returns whether the end of the interrupt was signaled.
    #[must_use]
    pub fn irq_acknowledged(&self) -> bool {
        self.acknowledged.get()
    }
}
