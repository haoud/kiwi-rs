//! The state of the machine once the kernel has booted, as seen by a kernel
//! thread.
//!
//! The stack alignment follows the System V ABI for `x86_64` (§3.2.2): the
//! stack pointer is 16-byte aligned before each `call`, so a local variable
//! aligned on 16 bytes is always at an address multiple of 16.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(kernel::test::runner)]
#![reexport_test_harness_main = "test_main"]
// The tests panic when they fail: there is nothing to document.
#![allow(clippy::missing_panics_doc)]

use core::sync::atomic::{AtomicUsize, Ordering};

use kernel::{
    arch::{
        irq::{self, State},
        smp,
    },
    config,
    test::wait,
    time::{duration::Duration, timer},
};

kernel::test_harness!();

#[test_case]
fn application_processors_are_ready() {
    assert!(smp::ap_ready(), "The APs are not ready after the boot");
}

#[test_case]
fn cpu_count_is_within_the_supported_range() {
    let count = smp::cpu_count();
    assert!(count >= 1, "No processor is available");
    assert!(
        count <= config::MAX_CPUS,
        "{count} processors, more than MAX_CPUS"
    );
}

#[test_case]
fn cpu_identifier_is_consistent() {
    // While interrupts are disabled, the thread cannot migrate: the identifier
    // of the processor cannot change.
    irq::without(|| {
        let id = smp::cpu_identifier();
        assert!(usize::from(id) < config::MAX_CPUS);
        assert_eq!(smp::cpu_identifier(), id);
    });
}

#[test_case]
fn interrupts_are_enabled_in_kernel_threads() {
    assert_eq!(irq::enabled(), State::Enabled);
}

#[test_case]
fn irq_guard_disables_and_restores_interrupts() {
    {
        let _outer = irq::IrqGuard::new();
        assert_eq!(irq::enabled(), State::Disabled);
        {
            let _inner = irq::IrqGuard::new();
            assert_eq!(irq::enabled(), State::Disabled);
        }
        // Dropping a nested guard must not enable the interrupts again.
        assert_eq!(irq::enabled(), State::Disabled);
    }
    assert_eq!(irq::enabled(), State::Enabled);
}

/// A value that must be aligned on 16 bytes, like `u128` on `x86_64`.
#[repr(align(16))]
struct Aligned(#[allow(dead_code)] u128);

/// Returns the misalignment of a 16-byte aligned local variable, which is 0 if
/// the stack is aligned as required by the ABI.
#[inline(never)]
fn local_misalignment() -> usize {
    let local = Aligned(1);
    core::hint::black_box(&raw const local).addr() % 16
}

#[test_case]
fn thread_stack_is_aligned() {
    assert_eq!(
        local_misalignment(),
        0,
        "Misaligned stack in a kernel thread"
    );
}

#[test_case]
fn interrupt_handler_stack_is_aligned() {
    // A timer callback runs in the timer interrupt handler.
    static MISALIGNMENT: AtomicUsize = AtomicUsize::new(usize::MAX);
    timer::schedule_in(Duration::from_millis(2), |_| {
        MISALIGNMENT.store(local_misalignment(), Ordering::SeqCst);
    })
    .ignore();
    assert!(wait::until(Duration::from_secs(2), || {
        MISALIGNMENT.load(Ordering::SeqCst) != usize::MAX
    }));
    assert_eq!(
        MISALIGNMENT.load(Ordering::SeqCst),
        0,
        "Misaligned stack in an interrupt handler"
    );
}
