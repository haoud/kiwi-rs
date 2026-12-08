use core::sync::atomic::Ordering;

use macros::init;

use crate::{arch, main, scheduler};

pub mod addr;
pub mod apic;
pub mod boot;
pub mod cpu;
pub mod framebuffer;
pub mod gdt;
pub mod io;
pub mod irq;
pub mod lang;
pub mod logging;
pub mod msr;
pub mod opcode;
pub mod page;
pub mod percpu;
pub mod pic;
pub mod pit;
pub mod smp;
pub mod thread;
pub mod time;
pub mod trap;
pub mod tss;

/// The entry point of the kernel.
///
/// # Safety
/// This function does rely on nothing and must initialize the kernel. Of course
/// this is highly unsafe ! This function will rely on black magic to properly
/// initialize the kernel and setup an environment more developer-friendly.
#[init]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn start() -> ! {
    // The per-CPU variables must be set up first: every lock and interrupt
    // guard depends on them and cannot be used until they are initialized,
    // including the logging and boot memory allocator locks.
    // SAFETY: This is the first action of the bootstrap processor, which
    // runs this function once before doing anything else.
    unsafe { arch::percpu::setup() };
    arch::log::setup();
    arch::boot::setup();
    gdt::setup();
    tss::setup();
    trap::setup();
    pic::setup();
    apic::setup();

    apic::io::setup();
    apic::local::setup();
    apic::local::timer::calibrate();

    smp::setup();
    main();
}

/// The entry point of the application processors (APs).
///
/// This is a bit different from the `start` function as it will be called by
/// the APs after they have been started by the BSP. This function will be
/// responsible for initializing the APs, but will not do much else as the BSP
/// will be responsible for doing the heavy lifting of initializing the kernel
/// and setting up the environment.
///
/// # Safety
/// This function should only be called by the APs after they have been started
/// by the BSP and should not be called by any other code. In short: don't use
/// this function.
#[init]
unsafe extern "C" fn ap_start(cpu: &limine::mp::Cpu) -> ! {
    // The per-CPU area was allocated by the bootstrap processor: it must be
    // set up first, before taking any lock (including the one of the log),
    // since every lock and interrupt guard uses the per-CPU variables.
    // SAFETY: `smp::setup` stored the area allocated for this CPU in its
    // `extra` field before starting it, only this CPU uses it, and this is
    // its first action.
    unsafe {
        arch::percpu::setup_at(cpu.extra.load(Ordering::Relaxed) as *mut u8);
    }

    log::debug!("CPU {} is starting...", cpu.id);
    let cpu_id = cpu
        .id
        .try_into()
        .expect("CPU ID is too large to fit into a u8");

    smp::ap_setup(cpu_id);
    gdt::setup();
    tss::setup();
    trap::setup();

    apic::local::setup();
    apic::local::timer::calibrate();

    log::debug!("CPU {cpu_id} has completed its setup !");
    smp::ap_set_available();

    // Enable interrupts and wait for them to arrive
    arch::irq::enable();
    while !smp::ap_ready() {
        core::hint::spin_loop();
    }

    arch::time::schedule_periodic_timer();
    scheduler::run();
}
