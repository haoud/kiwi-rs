use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::{
    self,
    x86_64::{
        apic::local::{self, IpiDestination, IpiPriority},
        irq::Vector,
        trap::Exception,
    },
};

/// Set by the first CPU that panics. The other CPUs check it when they receive
/// a non-maskable interrupt, to know that they must stop.
static PANICKING: AtomicBool = AtomicBool::new(false);

/// Returns true if a CPU has started to panic.
#[must_use]
pub fn panicking() -> bool {
    PANICKING.load(Ordering::Acquire)
}

/// Reports a kernel panic on the log, stops the other CPUs and freezes the
/// current CPU. This is meant to be called by the panic handler of the binary
/// linked with the kernel.
///
/// Only the first panic is reported: a CPU that panics while another one (or
/// itself) is already panicking freezes immediately, so that the first report,
/// usually the most useful one, is not mixed with the consequences of the
/// first panic.
///
/// The other CPUs are stopped with a non-maskable interrupt after the report
/// is logged: if a CPU was stopped while it held the lock of the log, the
/// report could never be written.
pub fn panic(info: &core::panic::PanicInfo) -> ! {
    if PANICKING.swap(true, Ordering::AcqRel) {
        arch::cpu::freeze();
    }

    // If the APs are not ready, this means that the kernel panicked early
    // during boot. Therefore, we can't get the current CPU identifier because
    // per-CPU variables are not yet initialized. However, we can assume that
    // the current CPU is the bootstrap processor (BSP), which often has an
    // identifier of 0.
    let cpu_id = arch::smp::cpu_identifier();

    let message = info.message();
    if let Some(location) = info.location() {
        log::error!("[CPU {}] {} at {}", cpu_id, message, location);
    } else {
        log::error!("[CPU {}] {}", cpu_id, message);
    }

    // The other CPUs can only be stopped once they are started and their
    // local APIC is set up.
    if arch::smp::ap_ready() {
        // The vector is ignored by the CPU for an NMI, but must still be given.
        local::send_ipi(
            IpiDestination::Others,
            IpiPriority::NMI,
            Vector::new(Exception::NonMaskableInterrupt.vector()),
        );
    }

    arch::cpu::freeze();
}
