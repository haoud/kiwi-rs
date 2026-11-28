#![no_std]
#![cfg_attr(test, no_main)]
#![cfg_attr(test, feature(custom_test_frameworks))]
#![cfg_attr(test, test_runner(crate::test::runner))]
#![cfg_attr(test, reexport_test_harness_main = "test_main")]
#![warn(clippy::all)]
#![warn(clippy::pedantic)]
#![allow(unsafe_op_in_unsafe_fn)]
#![feature(unsafe_cell_access)]
#![feature(ptr_as_uninit)]
#![feature(step_trait)]

extern crate alloc;

// The unit tests refer to the kernel as `::kernel`, like the integration tests
// (see the `#[ktest]` attribute).
#[cfg(test)]
extern crate self as kernel;

use macros::init;

pub mod arch;
pub mod config;
#[cfg(feature = "debug-console")]
pub mod debug;
pub mod driver;
pub mod future;
pub mod library;
pub mod mm;
pub mod scheduler;
#[cfg(any(test, feature = "testing"))]
pub mod test;
pub mod time;
pub mod video;

pub use arch::target::lang::panic;

unsafe extern "Rust" {
    /// The function executed by the bootstrap processor once the kernel is
    /// initialized. It is provided by the binary linked with the kernel
    /// with the [`entry_point!`] macro, which allows several binaries (the
    /// kernel itself, or a kernel running tests) to share the same boot
    /// sequence.
    safe fn __kiwi_entry() -> !;
}

/// Defines the function executed by the bootstrap processor once the kernel is
/// initialized. It is called with all the subsystems set up, the interrupts
/// enabled and the application processors running the scheduler.
///
/// This macro must be used exactly once by the binary linked with the kernel:
/// forgetting it results in a link error.
#[macro_export]
macro_rules! entry_point {
    ($path:path) => {
        #[unsafe(no_mangle)]
        fn __kiwi_entry() -> ! {
            let entry: fn() -> ! = $path;
            entry()
        }
    };
}

/// The main entry point of the kernel, common to all architectures. This
/// function is responsible for initializing the kernel subsystems and then
/// running the entry point of the binary (see [`entry_point!`]).
///
/// # Safety
/// This function must only be called once by the architecture-specific entry
/// point after the kernel has been loaded into memory.
#[init]
pub unsafe fn main() -> ! {
    mm::page::setup();
    mm::buddy::setup();
    mm::heap::setup();

    time::timer::setup();
    scheduler::setup();

    arch::time::schedule_periodic_timer();
    arch::irq::enable();
    arch::smp::ap_run();

    driver::setup();
    log::info!("Boot completed !");
    __kiwi_entry();
}

/// The entry point of the unit tests, in its own module since the function
/// defined by the macro has the same name as the declaration above.
#[cfg(test)]
mod unit_tests_entry {
    crate::entry_point!(super::unit_tests);
}

/// Runs the unit tests of the kernel (`cargo test --lib`).
#[cfg(test)]
fn unit_tests() -> ! {
    test::start(test_main)
}

#[cfg(test)]
#[panic_handler]
fn test_panic(info: &core::panic::PanicInfo) -> ! {
    test::panic(info)
}
