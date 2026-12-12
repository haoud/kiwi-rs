//! The interrupts on `x86_64`: enabling and disabling them on the current CPU,
//! the vectors ([`vector`]), the interrupt controller ([`chip`]) and the
//! dispatch of the interrupts ([`dispatch`]). The handlers of the lines are
//! kept by the arch-neutral code ([`crate::arch::irq`]), which calls the
//! functions of this module. See `docs/interrupts.md`.
use crate::{
    arch::{
        self,
        irq::{
            self, Context,
            stats::{self, SystemIrq},
        },
        x86_64::{
            self, apic,
            cpu::{Privilege, rflags},
            trap::TrapExit,
        },
    },
    library::report::ReportLimit,
};

pub mod chip;
pub mod vector;

pub use chip::{activate_line, check_line, deactivate_line};
pub use vector::Vector;
/// The saved state of the code interrupted by an interrupt, re-exported here
/// so that the arch-neutral code can name it through `arch::target::irq`.
pub use x86_64::cpu::InterruptFrame;

/// Wait for the next IRQ by halting the CPU until an interrupt is received.
///
/// If interrupts are disabled, this function will halt indefinitely until a
/// non-maskable interrupt (NMI) is received.
pub fn wait() {
    x86_64::opcode::hlt();
}

/// Enable IRQs.
///
/// # Safety
/// This function is unsafe because enabling interrupts can lead to memory
/// unsafety if the interrupts are not properly handled.
pub unsafe fn enable() {
    x86_64::opcode::sti();
}

/// Disable IRQs.
pub fn disable() {
    // SAFETY: Disabling interrupts shouldn't not cause any memory unsafety
    // (on the contrary, it usually helps to avoid them!) or any unexpected
    // side effects.
    unsafe {
        x86_64::opcode::cli();
    }
}

/// Check if IRQs are enabled on the current core.
#[must_use]
pub fn enabled() -> bool {
    x86_64::cpu::rflags::read().contains(rflags::Flags::IF)
}

/// Signals the end of the current interrupt to the local APIC.
pub fn end_of_interrupt() {
    apic::local::signal_eoi();
}

/// Returns the address of the instruction interrupted by an interrupt (the
/// next one to run when the interrupted code resumes).
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub const fn instruction_pointer(frame: &InterruptFrame) -> usize {
    frame.rip.0 as usize
}

/// Returns whether the code interrupted by an interrupt ran in user mode.
#[must_use]
pub const fn from_user(frame: &InterruptFrame) -> bool {
    frame.cs.0 & 0b11 == Privilege::User as u64
}

/// The number of spurious interrupts, and of unexpected interrupts, logged by
/// [`dispatch`]: they may come in floods, so the next ones are not logged.
///
/// TODO: Count them per vector instead of for all the vectors together, like
/// the unclaimed interrupts of a line: a single vector that floods the log
/// should not silence the others.
const UNEXPECTED_LOG_LIMIT: u64 = 1000;

/// The spurious interrupts (local APIC and legacy PIC).
static SPURIOUS: ReportLimit = ReportLimit::new(UNEXPECTED_LOG_LIMIT);

/// The interrupts on a vector of the devices without line, or on a system
/// vector without handler.
static UNEXPECTED: ReportLimit = ReportLimit::new(UNEXPECTED_LOG_LIMIT);

/// Dispatches the interrupt `vector`, which is not an exception:
///
/// - The timer is called directly, like the system interrupts of Linux.
/// - The yield of a thread ([`Vector::YIELD`]) only returns to the scheduler.
///   It is a software interrupt: there is no end of interrupt to signal, and it
///   is not counted in the statistics.
/// - The spurious interrupts (local APIC and legacy PIC) are ignored, without
///   signaling the end of the interrupt.
/// - The interrupts of the devices are given to the handler of their line
///   ([`irq::handle`]), then the end of the interrupt is signaled if the
///   handler did not do it. It is signaled after the handler so that a
///   level-triggered interrupt is not raised again before its device was
///   serviced.
///
/// Only the first spurious and unexpected interrupts are logged (see
/// [`UNEXPECTED_LOG_LIMIT`]). The interrupts without line are counted in the
/// statistics of the CPU, and the timer is timed (see [`stats`]).
///
/// The line of a vector is read, then the lock of the vectors is released
/// before the handler is called. If the line is disabled meanwhile, the
/// interrupt finds the line without handler and is only logged; if the line
/// was even requested again, its new handler is called once for nothing,
/// which a handler must tolerate (it returns [`irq::IrqStatus::NotHandled`]).
#[must_use]
pub fn dispatch(vector: Vector, frame: &InterruptFrame) -> TrapExit {
    if vector == Vector::YIELD {
        return TrapExit::Scheduler;
    }

    let number = vector.as_u8();
    let context = if vector == Vector::TIMER {
        let context = Context::new(None, frame);
        let start = arch::time::timestamp();
        apic::local::timer::handle_irq(&context);
        stats::record(SystemIrq::Timer, start, arch::time::timestamp());
        context
    } else if Vector::LEGACY_PIC.contains(&number) || vector == Vector::SPURIOUS {
        record_untimed(SystemIrq::Spurious);
        if let Some(report) = SPURIOUS.record() {
            log::warn!("Spurious interrupt on vector {vector} ({report})");
        }
        return TrapExit::Resume;
    } else if Vector::DEVICES.contains(&number) {
        let line = chip::line_of(vector);
        let context = Context::new(line, frame);
        if let Some(line) = line {
            irq::handle(line, &context);
        } else {
            record_untimed(SystemIrq::Unexpected);
            if let Some(report) = UNEXPECTED.record() {
                log::warn!("Unexpected interrupt on vector {vector} ({report})");
            }
        }
        context
    } else {
        record_untimed(SystemIrq::Unexpected);
        if let Some(report) = UNEXPECTED.record() {
            log::warn!("Unexpected system interrupt on vector {vector} ({report})");
        }
        Context::new(None, frame)
    };

    // Does nothing if a handler already signaled the end of the interrupt.
    context.acknowledge_irq();
    TrapExit::Scheduler
}

/// Counts an interrupt without handler in the statistics of the CPU.
fn record_untimed(irq: SystemIrq) {
    let now = arch::time::timestamp();
    stats::record(irq, now, now);
}
