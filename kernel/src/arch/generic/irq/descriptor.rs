//! The descriptors of the interrupt lines (the handler registered for each
//! line), and the call of the handler of an interrupt.
//!
//! A line has at most one handler: the lines are not shared. The handler is
//! called while holding the lock of its descriptor, like an interrupt in
//! progress in Linux: a line is handled by one CPU at a time, and a handler
//! being unregistered is never running anymore once its registration is
//! dropped. Calling a handler costs no copy and no reference count.
use crate::library::lock::spin::Spinlock;

use super::{Context, Handler, IrqStatus, Line};

/// The descriptor of a line: its handler, if it has one.
pub type IrqDescriptor = Option<Handler>;

/// The descriptor of each line.
static DESCS: [Spinlock<IrqDescriptor>; Line::MAX] = [const { Spinlock::new(None) }; Line::MAX];

/// Returns the descriptor of `line`.
///
/// # Panics
/// Panics if the line is beyond [`Line::MAX`]: the lines are checked when
/// their handler is registered.
#[must_use]
pub fn get(line: Line) -> &'static Spinlock<IrqDescriptor> {
    let index = line.index().expect("interrupt line beyond Line::MAX");
    &DESCS[index]
}

/// Calls the handler of the line `line`, for an interrupt received by the
/// architecture. The architecture signals the end of the interrupt afterwards
/// (see [`Context::acknowledge_irq`]).
///
/// The handler is called by reference, while holding the lock of the
/// descriptor: the same line received by another CPU waits until the handler
/// returns, and dropping a [`Registration`](super::Registration) waits for its
/// handler to return. A handler must therefore never request an interrupt line
/// nor drop a registration: it would wait for its own lock.
pub fn handle(line: Line, context: &Context) {
    let descriptor = get(line).lock();
    match descriptor.as_ref().map(|handler| handler.call(context)) {
        Some(IrqStatus::Handled) => {}
        Some(IrqStatus::NotHandled) => {
            log::debug!("Interrupt on line {} not handled", line.number());
        }
        None => log::warn!("Unexpected interrupt on line {}", line.number()),
    }
}
