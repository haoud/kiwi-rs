use crate::arch;

/// Reports a kernel panic on the log and freezes the current CPU. This is
/// meant to be called by the panic handler of the binary linked with the
/// kernel.
pub fn panic(info: &core::panic::PanicInfo) -> ! {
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

    arch::cpu::freeze();
}
