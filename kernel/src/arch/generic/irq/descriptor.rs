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
//! the statistics of the interrupts (see [`super::stats`]), and named by their
//! driver ([`IrqName`]) to tell the lines apart when debugging.
use arrayvec::ArrayString;

use super::{Context, Handler, IrqStatus, Line};
use crate::{
    arch,
    library::{lock::spin::Spinlock, report::ReportLimit, stats::DurationStats},
};

/// The number of unclaimed interrupts of a line that are logged, from the
/// registration of its handler.
pub const UNCLAIMED_LOG_LIMIT: u64 = 1000;

/// The maximum length of the name of a handler, in bytes, like the name of a
/// task in Linux (`TASK_COMM_LEN`).
pub const NAME_MAX: usize = 24;

/// The name of the handler of a line, given by its driver, only used for
/// debugging (e.g. `ps2-keyboard`).
///
/// The name is copied, never borrowed: a driver loaded at run time may be
/// unloaded with the text of its name, while the descriptor of its line keeps
/// the name after the handler is unregistered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct IrqName(ArrayString<NAME_MAX>);

impl IrqName {
    /// The empty name, of a line that never had a handler.
    pub const EMPTY: Self = Self(ArrayString::new_const());

    /// Copies `name`, truncated to [`NAME_MAX`] bytes without splitting a
    /// character.
    #[must_use]
    pub fn new(name: &str) -> Self {
        let mut end = name.len().min(NAME_MAX);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        let mut copy = ArrayString::new();
        copy.push_str(&name[..end]);
        Self(copy)
    }

    /// Returns the name as a string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns whether the name is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl core::fmt::Display for IrqName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.pad(self.as_str())
    }
}

/// The descriptor of a line: its handler, if it has one, the name of its
/// last handler, the number of its interrupts that were not claimed, and the
/// durations of its handlers.
#[derive(Debug)]
pub struct IrqDescriptor {
    handler: Option<Handler>,
    name: IrqName,
    unclaimed: ReportLimit,
    durations: DurationStats,
}

impl IrqDescriptor {
    /// Creates a descriptor without handler.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            handler: None,
            name: IrqName::EMPTY,
            unclaimed: ReportLimit::new(UNCLAIMED_LOG_LIMIT),
            durations: DurationStats::new(),
        }
    }

    /// Returns whether the line has a handler.
    #[must_use]
    pub const fn has_handler(&self) -> bool {
        self.handler.is_some()
    }

    /// Sets the handler of the line and its name (copied, see [`IrqName`]),
    /// and forgets the unclaimed interrupts counted so far.
    ///
    /// # Panics
    /// Panics if the line already has a handler.
    pub fn register(&mut self, name: &str, handler: Handler) {
        assert!(
            !self.has_handler(),
            "the interrupt line already has a handler"
        );
        self.handler = Some(handler);
        self.name = IrqName::new(name);
        self.unclaimed.reset();
    }

    /// Removes the handler of the line, and returns it. The caller drops it
    /// once the lock of the descriptor is released, so that a closure is not
    /// freed under the lock. The name of the handler is kept, to tell whose
    /// the statistics of the line are.
    pub fn unregister(&mut self) -> Option<Handler> {
        self.handler.take()
    }

    /// Returns the name of the current handler of the line, or of its last
    /// handler if it has none anymore. It is empty if the line never had a
    /// handler.
    #[must_use]
    pub const fn name(&self) -> &IrqName {
        &self.name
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
    use alloc::string::String;

    use super::{IrqDescriptor, IrqName, NAME_MAX, get, handle};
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
        let registration = irq::request(
            UNUSED_LINE,
            "test",
            Handler::function(|_| IrqStatus::NotHandled),
        )
        .unwrap();
        for _ in 0..3 {
            handle(UNUSED_LINE, &context);
        }
        assert_eq!(get(UNUSED_LINE).lock().unclaimed(), 3);
        drop(registration);

        // The interrupts received without handler are counted too, and the
        // count starts again with the next handler.
        handle(UNUSED_LINE, &context);
        assert_eq!(get(UNUSED_LINE).lock().unclaimed(), 4);
        let registration = irq::request(
            UNUSED_LINE,
            "test",
            Handler::function(|_| IrqStatus::Handled),
        )
        .unwrap();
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

        let registration = irq::request(
            UNUSED_LINE,
            "test",
            Handler::function(|_| IrqStatus::Handled),
        )
        .unwrap();
        handle(UNUSED_LINE, &context);
        handle(UNUSED_LINE, &context);
        drop(registration);
        assert_eq!(get(UNUSED_LINE).lock().durations().count(), count + 2);
    }

    #[ktest]
    fn names_are_copied_and_kept_after_the_handler() {
        let mut descriptor = IrqDescriptor::new();
        assert!(descriptor.name().is_empty());

        // The name of a driver unloaded with its text stays readable.
        let name = String::from("loadable");
        descriptor.register(&name, Handler::function(|_| IrqStatus::Handled));
        drop(name);
        assert_eq!(descriptor.name().as_str(), "loadable");
        drop(descriptor.unregister());
        assert_eq!(descriptor.name().as_str(), "loadable");

        descriptor.register("next", Handler::function(|_| IrqStatus::Handled));
        assert_eq!(descriptor.name().as_str(), "next");
    }

    #[ktest]
    fn long_names_are_truncated_on_a_character() {
        let long = "x".repeat(NAME_MAX + 10);
        assert_eq!(IrqName::new(&long).as_str().len(), NAME_MAX);

        // `é` takes 2 bytes: the last one would end at `NAME_MAX + 1`.
        let accented = alloc::format!("{}é", "x".repeat(NAME_MAX - 1));
        assert_eq!(IrqName::new(&accented).as_str(), "x".repeat(NAME_MAX - 1));
        assert_eq!(IrqName::new("ps2-keyboard").as_str(), "ps2-keyboard");
    }

    #[ktest]
    fn descriptor_has_a_single_handler() {
        let mut descriptor = IrqDescriptor::new();
        assert!(!descriptor.has_handler());
        descriptor.register("test", Handler::function(|_| IrqStatus::Handled));
        assert!(descriptor.has_handler());
        assert!(descriptor.unregister().is_some());
        assert!(!descriptor.has_handler());
        assert!(descriptor.unregister().is_none());
    }

    #[ktest(should_panic)]
    fn registering_a_second_handler_panics() {
        let mut descriptor = IrqDescriptor::new();
        descriptor.register("test", Handler::function(|_| IrqStatus::Handled));
        descriptor.register("test", Handler::function(|_| IrqStatus::Handled));
    }
}
