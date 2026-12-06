//! The descriptors of the interrupt lines (the handler registered for each
//! line), and the call of the handler of an interrupt.
//!
//! A line has at most one handler: the lines are not shared. The handler is
//! called while holding the lock of its descriptor, like an interrupt in
//! progress in Linux: a line is handled by one CPU at a time, and a handler
//! being unregistered is never running anymore once its registration is
//! dropped. Calling a handler costs no copy and no reference count.
//!
//! The interrupts of a line that its handler does not claim, or that arrive
//! while it has no handler, are counted, and only the first
//! [`UNCLAIMED_LOG_LIMIT`] ones of each line are logged, the last one saying
//! that the next ones of the line will not be: a line stuck active, or a
//! device that is not configured, would otherwise flood the log, and freeze
//! the CPU that receives the interrupts.
//!
//! The handlers of each line are timed with [`arch::time::timestamp`], for
//! the statistics of the interrupts (see [`super::stats`]).
use super::{Context, Handler, IrqStatus, Line};
use crate::{
    arch,
    library::{lock::spin::Spinlock, report::ReportLimit, stats::DurationStats},
};

/// The number of unclaimed interrupts of a line that are logged, from the
/// registration of its handler.
pub const UNCLAIMED_LOG_LIMIT: u64 = 1000;

/// The descriptor of a line: its handler, if it has one, the number of its
/// interrupts that were not claimed, and the durations of its handlers.
#[derive(Debug)]
pub struct IrqDescriptor {
    handler: Option<Handler>,
    unclaimed: ReportLimit,
    durations: DurationStats,
}

impl IrqDescriptor {
    /// Creates a descriptor without handler.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            handler: None,
            unclaimed: ReportLimit::new(UNCLAIMED_LOG_LIMIT),
            durations: DurationStats::new(),
        }
    }

    /// Returns whether the line has a handler.
    #[must_use]
    pub const fn has_handler(&self) -> bool {
        self.handler.is_some()
    }

    /// Sets the handler of the line, and forgets the unclaimed interrupts
    /// counted so far.
    ///
    /// # Panics
    /// Panics if the line already has a handler.
    pub fn register(&mut self, handler: Handler) {
        assert!(
            !self.has_handler(),
            "the interrupt line already has a handler"
        );
        self.handler = Some(handler);
        self.unclaimed.reset();
    }

    /// Removes the handler of the line, and returns it. The caller drops it
    /// once the lock of the descriptor is released, so that a closure is not
    /// freed under the lock.
    pub fn unregister(&mut self) -> Option<Handler> {
        self.handler.take()
    }

    /// Returns the number of interrupts of the line that were not claimed
    /// since its handler was registered.
    #[must_use]
    pub fn unclaimed(&self) -> u64 {
        self.unclaimed.count()
    }

    /// Returns the durations of the calls of the handlers of the line since
    /// the boot, in cycles of [`arch::time::timestamp`]. They are kept when
    /// the handler changes.
    #[must_use]
    pub const fn durations(&self) -> &DurationStats {
        &self.durations
    }
}

impl Default for IrqDescriptor {
    fn default() -> Self {
        Self::new()
    }
}

/// The descriptor of each line.
static DESCRIPTORS: [Spinlock<IrqDescriptor>; Line::MAX] =
    [const { Spinlock::new(IrqDescriptor::new()) }; Line::MAX];

/// Returns the descriptor of `line`.
///
/// # Panics
/// Panics if the line is beyond [`Line::MAX`]: the lines are checked when
/// their handler is registered.
#[must_use]
pub fn get(line: Line) -> &'static Spinlock<IrqDescriptor> {
    let index = line.index().expect("interrupt line beyond Line::MAX");
    &DESCRIPTORS[index]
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
///
/// An interrupt that the handler does not claim, or that arrives while the
/// line has no handler, is counted, and only the first ones of the line are
/// logged (see [`UNCLAIMED_LOG_LIMIT`]).
pub fn handle(line: Line, context: &Context) {
    let descriptor = get(line).lock();
    let status = descriptor.handler.as_ref().map(|handler| {
        let start = arch::time::timestamp();
        let status = handler.call(context);
        let end = arch::time::timestamp();
        descriptor.durations.record(end.saturating_sub(start));
        status
    });

    if status == Some(IrqStatus::Handled) {
        return;
    }

    if let Some(report) = descriptor.unclaimed.record() {
        let number = line.number();
        if status.is_some() {
            log::debug!("Interrupt on line {number} not handled ({report})");
        } else {
            log::warn!("Unexpected interrupt on line {number} ({report})");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{IrqDescriptor, get, handle};
    use crate::{
        arch::{
            irq::{self, Context, Handler, IrqStatus, Line},
            target::irq::InterruptFrame,
        },
        test::ktest,
    };

    /// A line that no device of the test machine uses.
    const UNUSED_LINE: Line = Line::new(5);

    #[ktest]
    fn unclaimed_interrupts_are_counted() {
        let frame = InterruptFrame::default();
        let context = Context::new(Some(UNUSED_LINE), &frame);
        let registration =
            irq::request(UNUSED_LINE, Handler::function(|_| IrqStatus::NotHandled)).unwrap();
        for _ in 0..3 {
            handle(UNUSED_LINE, &context);
        }
        assert_eq!(get(UNUSED_LINE).lock().unclaimed(), 3);
        drop(registration);

        // The interrupts received without handler are counted too, and the
        // count starts again with the next handler.
        handle(UNUSED_LINE, &context);
        assert_eq!(get(UNUSED_LINE).lock().unclaimed(), 4);
        let registration =
            irq::request(UNUSED_LINE, Handler::function(|_| IrqStatus::Handled)).unwrap();
        handle(UNUSED_LINE, &context);
        assert_eq!(get(UNUSED_LINE).lock().unclaimed(), 0);
        drop(registration);
    }

    #[ktest]
    fn calls_of_the_handler_are_timed() {
        let frame = InterruptFrame::default();
        let context = Context::new(Some(UNUSED_LINE), &frame);
        let count = get(UNUSED_LINE).lock().durations().count();

        // An interrupt without handler is not timed.
        handle(UNUSED_LINE, &context);
        assert_eq!(get(UNUSED_LINE).lock().durations().count(), count);

        let registration =
            irq::request(UNUSED_LINE, Handler::function(|_| IrqStatus::Handled)).unwrap();
        handle(UNUSED_LINE, &context);
        handle(UNUSED_LINE, &context);
        drop(registration);
        assert_eq!(get(UNUSED_LINE).lock().durations().count(), count + 2);
    }

    #[ktest]
    fn descriptor_has_a_single_handler() {
        let mut descriptor = IrqDescriptor::new();
        assert!(!descriptor.has_handler());
        descriptor.register(Handler::function(|_| IrqStatus::Handled));
        assert!(descriptor.has_handler());
        assert!(descriptor.unregister().is_some());
        assert!(!descriptor.has_handler());
        assert!(descriptor.unregister().is_none());
    }

    #[ktest(should_panic)]
    fn registering_a_second_handler_panics() {
        let mut descriptor = IrqDescriptor::new();
        descriptor.register(Handler::function(|_| IrqStatus::Handled));
        descriptor.register(Handler::function(|_| IrqStatus::Handled));
    }
}
