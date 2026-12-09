//! The handling of the CPU exceptions.
//!
//! - A fault in a kernel thread that runs with the interrupts enabled kills
//!   only that thread: the kernel continues.
//! - A fault that occurs while the interrupts are disabled (a spinlock may be
//!   held) makes the kernel panic.
//! - A breakpoint (`int3`) is logged and the code resumes.
//! - A double fault is handled on its own stack (IST), even when the current
//!   stack is unusable, and makes the kernel panic instead of resetting the
//!   machine with a triple fault.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(kernel::test::runner)]
#![reexport_test_harness_main = "test_main"]
// The tests panic when they fail: there is nothing to document.
#![allow(clippy::missing_panics_doc)]

extern crate alloc;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use kernel::{
    arch::irq,
    scheduler::{self, preempt},
    test::{ktest, wait},
    time::duration::Duration,
};

kernel::test_harness!();

const TIMEOUT: Duration = Duration::from_millis(500);

/// A canonical kernel address beyond the direct mapping of the physical
/// memory and below the kernel image, which is not mapped.
const UNMAPPED: usize = 0xFFFF_C000_0000_0000;

/// Spawns a thread that runs `fault` and checks that the thread is killed:
/// it disappears from the scheduler, the code after the fault never runs, and
/// the kernel (this test) continues.
fn assert_thread_is_killed(fault: fn()) {
    let tasks = scheduler::task_count();
    let started = Arc::new(AtomicBool::new(false));
    let resumed = Arc::new(AtomicBool::new(false));
    {
        let started = Arc::clone(&started);
        let resumed = Arc::clone(&resumed);
        scheduler::spawn(move || {
            started.store(true, Ordering::SeqCst);
            fault();
            resumed.store(true, Ordering::SeqCst);
        });
    }

    assert!(wait::until(TIMEOUT, || started.load(Ordering::SeqCst)
        && scheduler::task_count() == tasks));
    assert!(!resumed.load(Ordering::SeqCst));
}

#[ktest]
fn invalid_opcode_in_a_thread_kills_the_thread() {
    assert_thread_is_killed(|| {
        // SAFETY: The instruction only raises an exception.
        unsafe { core::arch::asm!("ud2") };
    });
}

#[ktest]
fn page_fault_in_a_thread_kills_the_thread() {
    assert_thread_is_killed(|| {
        let address = UNMAPPED as *const u64;
        // SAFETY: The read raises a page fault, which is what is tested.
        let _ = unsafe { address.read_volatile() };
    });
}

#[ktest]
fn threads_keep_running_after_a_thread_is_killed() {
    assert_thread_is_killed(|| {
        // SAFETY: The instruction only raises an exception.
        unsafe { core::arch::asm!("ud2") };
    });

    let done = Arc::new(AtomicBool::new(false));
    {
        let done = Arc::clone(&done);
        scheduler::spawn(move || done.store(true, Ordering::SeqCst));
    }
    assert!(wait::until(TIMEOUT, || done.load(Ordering::SeqCst)));
}

#[ktest(should_panic(expected = "Invalid opcode (#UD)"))]
fn fault_with_interrupts_disabled_panics() {
    irq::without(|| {
        // SAFETY: The instruction only raises an exception.
        unsafe { core::arch::asm!("ud2") };
    });
}

#[ktest(should_panic(expected = "Page fault (#PF)"))]
fn page_fault_with_interrupts_disabled_panics() {
    irq::without(|| {
        let address = UNMAPPED as *const u64;
        // SAFETY: The read raises a page fault, which is what is tested.
        let _ = unsafe { address.read_volatile() };
    });
}

/// The trap would resume a thread with the preemption disabled at the faulting
/// instruction, forever: the kernel panics instead of killing it.
#[ktest(should_panic(expected = "Invalid opcode (#UD)"))]
fn fault_with_preemption_disabled_panics() {
    assert!(irq::enabled());
    preempt::without(|| {
        // SAFETY: The instruction only raises an exception.
        unsafe { core::arch::asm!("ud2") };
    });
}

#[ktest]
fn breakpoint_resumes_the_code() {
    let tasks = scheduler::task_count();
    // SAFETY: A breakpoint only raises an exception, after which the code
    // resumes at the next instruction.
    unsafe { core::arch::asm!("int3") };
    // The test thread is still alive and running.
    assert_eq!(scheduler::task_count(), tasks);
}

#[ktest(should_panic(expected = "Double fault (#DF)"))]
fn double_fault_is_handled_on_its_own_stack() {
    // With an unmapped stack, the CPU cannot push the frame of the invalid
    // opcode exception, which causes a page fault, whose frame cannot be
    // pushed either: this is a double fault. Without a dedicated stack, the
    // double fault could not be delivered either, and the machine would reset
    // (triple fault).
    //
    // SAFETY: The code never returns: the double fault makes the kernel panic.
    unsafe {
        core::arch::asm!(
            "mov rsp, {stack}",
            "ud2",
            stack = in(reg) UNMAPPED,
            options(noreturn)
        );
    }
}
