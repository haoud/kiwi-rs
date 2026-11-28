#![no_std]
#![no_main]

kernel::entry_point!(run);

/// Runs the kernel once it is initialized: starts the debug console if it is
/// enabled, then lets the bootstrap processor run the scheduler like the
/// other processors.
fn run() -> ! {
    #[cfg(feature = "debug-console")]
    kernel::debug::console::start();
    kernel::scheduler::run();
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    kernel::panic(info)
}
