//! CPU exceptions that the kernel cannot recover from must stop it with a
//! panic. An invalid opcode (#UD, vector 6) and a page fault (#PF, vector 14)
//! are faults (Intel SDM vol. 3A, §6.15): returning from the handler would
//! execute the faulting instruction again, forever. The kernel has no demand
//! paging yet, so a page fault cannot be handled either.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(kernel::test::runner)]
#![reexport_test_harness_main = "test_main"]
// The tests panic when they fail: there is nothing to document.
#![allow(clippy::missing_panics_doc)]

use kernel::test::ktest;

kernel::test_harness!();

#[ktest(should_panic)]
fn invalid_opcode_panics() {
    // SAFETY: The instruction only raises an exception.
    unsafe { core::arch::asm!("ud2") };
}

#[ktest(should_panic)]
fn access_to_an_unmapped_address_panics() {
    // A canonical kernel address beyond the direct mapping of the physical
    // memory and below the kernel image, which is not mapped.
    let address = 0xFFFF_C000_0000_0000usize as *const u64;
    // SAFETY: The read raises a page fault, which is what is tested.
    let _ = unsafe { address.read_volatile() };
}
