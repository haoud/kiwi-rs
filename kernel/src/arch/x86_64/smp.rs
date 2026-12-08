use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
};

use macros::per_cpu;

use crate::{
    arch::{self, x86_64},
    config::MAX_CPUS,
};

/// Request the bootloader to provide information about the system's CPUs, and
/// to start them up. This will make our life way easier since we just have to
/// provide a function pointer to the entry point of the CPU, and the AP will
/// just start executing code from there.
static LIMINE_SMP_REQUEST: limine::request::MpRequest = limine::request::MpRequest::new();

/// The number of CPUs available in the system. This is used to determine how
/// many CPUs can be used by the kernel. This is initially set to 1, since the
/// BSP is always available, and will be incremented by the APs when they
/// start up.
/// Unresponsive APs will not increment this counter and will not be used by the
/// kernel.
static CPU_AVAILABLE: AtomicUsize = AtomicUsize::new(1);

/// Whether the APs have started up and are initialized.
static AP_READY: AtomicBool = AtomicBool::new(false);

/// The identifier of the bootstrap processor (BSP). It is written once by the
/// BSP during the initialization of the kernel, before the other CPUs start.
static BSP_ID: AtomicU8 = AtomicU8::new(0);

/// The identifier of the current CPU.
#[per_cpu]
static CPU_ID: Cell<u8> = Cell::new(0);

/// Setup the SMP environment.
///
/// # Panics
/// Panics if the bootloader does not provide SMP support.
pub fn setup() {
    let smp_response = LIMINE_SMP_REQUEST
        .get_response()
        .expect("No SMP support provided by the bootloader");
    let cpu_count = smp_response.cpus().len();
    let cpu_id = smp_response
        .bsp_lapic_id()
        .try_into()
        .expect("BSP LAPIC ID is too large to fit into an u8");
    BSP_ID.store(cpu_id, Ordering::Relaxed);

    // Some assertions to ensure that the bootloader provided valid information
    // about the CPUs in the system, and that the kernel is correctly
    // configured to fit the number of CPUs in the system into an u8.
    assert!(cpu_count > 0, "No CPU detected");
    assert!(
        u8::try_from(MAX_CPUS).is_ok(),
        "x86_64 architecture only supports up to 255 CPUs"
    );
    assert!(
        cpu_count <= MAX_CPUS,
        "Too many CPUs detected: {cpu_count} (max: {MAX_CPUS})",
    );

    // Start the auxiliary processors by writing the entry point to the
    // APs' goto address. The APs will start executing code from this
    // address immediately after this change.
    //
    // An AP sets up its per-CPU area before taking any lock, so the areas of
    // all the APs are allocated (under a lock) before they start.
    let aps = smp_response
        .cpus()
        .iter()
        .filter(|cpu| cpu.lapic_id != smp_response.bsp_lapic_id());
    let areas = arch::percpu::allocate(cpu_count - 1);
    aps.zip(areas).for_each(|(cpu, percpu)| {
        cpu.extra.store(percpu as u64, Ordering::Relaxed);
        cpu.goto_address.write(x86_64::ap_start);
    });

    // Wait for the auxiliary processors to start up. We need to wait for them
    // to start up because during the initialization of the kernel, IPIs can be
    // sent to the APs, and if they haven't be initialized yet, this may cause
    // the APs to crash.
    // TODO: Add a timeout here to avoid waiting indefinitely if an AP
    // fails to start up.
    while CPU_AVAILABLE.load(Ordering::Relaxed) < cpu_count {
        core::hint::spin_loop();
    }

    CPU_ID.local().set(cpu_id);
}

/// Setup the auxiliary processor.
pub fn ap_setup(cpu_id: u8) {
    CPU_ID.local().set(cpu_id);
}

/// Allow the APs to start running and handling interrupts.
pub fn ap_run() {
    AP_READY.store(true, Ordering::Release);
}

/// Mark the current AP as available. This function should be called by the APs
/// after they have completed their initialization to indicate that they have
/// correctly started up and are available for use by the kernel.
pub fn ap_set_available() {
    CPU_AVAILABLE.fetch_add(1, Ordering::AcqRel);
}

/// Check if the APs have started up and are initialized.
#[must_use]
pub fn ap_ready() -> bool {
    AP_READY.load(Ordering::Acquire)
}

/// Get the number of CPUs available in the system. This includes the BSP and
/// the APs that have started up and are initialized.
#[must_use]
pub fn cpu_count() -> usize {
    CPU_AVAILABLE.load(Ordering::Relaxed)
}

/// Get the identifier of the current CPU. Each CPU has a unique identifier
/// that can be used to differentiate them.
#[must_use]
pub fn cpu_identifier() -> u8 {
    if AP_READY.load(Ordering::Acquire) {
        CPU_ID.local().get()
    } else {
        0
    }
}

/// Check if the current CPU is the bootstrap processor (BSP).
#[must_use]
pub fn is_bsp() -> bool {
    cpu_identifier() == BSP_ID.load(Ordering::Relaxed)
}
