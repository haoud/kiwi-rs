//! Runs a test alone on the machine: the other CPUs are parked in their timer
//! interrupt while the test runs, so that they do not change the global state
//! of the kernel (free pages, usage of the heap...) behind its back.
//!
//! A CPU parks in its timer interrupt handler: it was therefore not holding
//! a spinlock (which disables the interrupts while it is held), and the CPU
//! running the test never waits for it. It then halts until the end of the
//! test, waking up at each tick only to check whether the test has ended:
//! the following ticks do nothing else. The CPU running the test thread never
//! parks, and one CPU always stays awake: it runs the test thread and the
//! threads that the test spawns.
//!
//! The jiffies are normally counted by the bootstrap processor: while it is
//! parked, one of the CPUs still awake counts them instead.
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};

use crate::arch::{irq, smp};

/// Whether the other CPUs must park.
static REQUESTED: AtomicBool = AtomicBool::new(false);

/// The number of CPUs parked.
static PARKED: AtomicUsize = AtomicUsize::new(0);

/// The CPUs parked, one bit per CPU identifier.
static PARKED_CPUS: AtomicU64 = AtomicU64::new(0);

/// The identifier of the task running the test, which must not be parked.
static TEST_TASK: AtomicUsize = AtomicUsize::new(usize::MAX);

/// The CPU that counts the jiffies: [`BSP`], [`UNCLAIMED`] or the identifier
/// of a CPU.
static TIMEKEEPER: AtomicU16 = AtomicU16::new(BSP);

/// The bootstrap processor counts the jiffies, as usual.
const BSP: u16 = u16::MAX;

/// The bootstrap processor is parked: the next CPU that ticks counts them.
const UNCLAIMED: u16 = u16::MAX - 1;

/// Parks all the CPUs except one, which runs the calling thread, and returns
/// once they are parked.
pub fn begin() {
    let cpus = smp::cpu_count();
    if cpus <= 1 {
        return;
    }
    TEST_TASK.store(
        crate::scheduler::current_task_id().unwrap_or(usize::MAX),
        Ordering::SeqCst,
    );
    REQUESTED.store(true, Ordering::SeqCst);
    while PARKED.load(Ordering::SeqCst) < cpus - 1 {
        core::hint::spin_loop();
    }
}

/// Wakes up the parked CPUs, and returns once they have all left their
/// parking loop.
pub fn end() {
    REQUESTED.store(false, Ordering::SeqCst);
    while PARKED.load(Ordering::SeqCst) != 0 {
        core::hint::spin_loop();
    }
    TEST_TASK.store(usize::MAX, Ordering::SeqCst);
}

/// What the timer interrupt handler must do after [`on_tick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    /// Handle the tick as usual, and count the jiffies.
    CountJiffies,

    /// Handle the tick as usual, without counting the jiffies.
    Handle,

    /// Do nothing else: the CPU is parked, and this tick only woke it up to
    /// check whether the test has ended.
    Ignore,
}

/// Called by each CPU at each tick of its timer, with the interrupts disabled:
/// parks the CPU if requested, then tells how to handle the tick.
pub fn on_tick() -> Tick {
    if PARKED_CPUS.load(Ordering::SeqCst) & cpu_bit() != 0 {
        return Tick::Ignore;
    }
    park_if_requested();
    let cpu = u16::from(smp::cpu_identifier());
    let counts = match TIMEKEEPER.load(Ordering::SeqCst) {
        BSP => smp::is_bsp(),
        UNCLAIMED => TIMEKEEPER
            .compare_exchange(UNCLAIMED, cpu, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok(),
        keeper => keeper == cpu,
    };
    if counts {
        Tick::CountJiffies
    } else {
        Tick::Handle
    }
}

/// The bit of the current CPU in [`PARKED_CPUS`].
fn cpu_bit() -> u64 {
    1 << smp::cpu_identifier()
}

/// Parks the current CPU until the end of the test, unless it runs the test
/// thread or it is the last CPU awake.
fn park_if_requested() {
    if !REQUESTED.load(Ordering::SeqCst) {
        return;
    }
    let test = TEST_TASK.load(Ordering::SeqCst);
    if crate::scheduler::current_task_id() == Some(test) {
        return;
    }

    // Reserve a place among the parked CPUs: one CPU must stay awake.
    let cpus = smp::cpu_count();
    let mut parked = PARKED.load(Ordering::SeqCst);
    loop {
        if parked + 1 >= cpus {
            return;
        }
        match PARKED.compare_exchange(parked, parked + 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(current) => parked = current,
        }
    }

    // Hand the counting of the jiffies to a CPU that stays awake.
    let cpu = u16::from(smp::cpu_identifier());
    if smp::is_bsp() {
        TIMEKEEPER.store(UNCLAIMED, Ordering::SeqCst);
    } else {
        let _ = TIMEKEEPER.compare_exchange(cpu, UNCLAIMED, Ordering::SeqCst, Ordering::SeqCst);
    }

    // Halt until the end of the test. The ticks received meanwhile only wake
    // up the CPU (see `on_tick`).
    let parked_on = smp::cpu_identifier();
    PARKED_CPUS.fetch_or(cpu_bit(), Ordering::SeqCst);
    while REQUESTED.load(Ordering::SeqCst) {
        // SAFETY: The interrupts are enabled only to wake up the CPU: they are
        // nested in the trap of this tick, so they resume this loop, and a
        // tick does nothing else (see `on_tick`).
        unsafe { irq::enable() };
        irq::wait();
        irq::disable();
    }
    // Moved to another CPU, the loop would clear the bit of the wrong one.
    assert_eq!(
        smp::cpu_identifier(),
        parked_on,
        "A CPU left its parking loop on another CPU"
    );
    PARKED_CPUS.fetch_and(!cpu_bit(), Ordering::SeqCst);

    if smp::is_bsp() {
        TIMEKEEPER.store(BSP, Ordering::SeqCst);
    }
    PARKED.fetch_sub(1, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use alloc::sync::Arc;
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use crate::{
        arch::smp,
        scheduler,
        test::{ktest, wait},
        time::duration::Duration,
    };

    #[ktest(smp)]
    fn cpus_park_and_wake_up_while_threads_run_on_them() {
        // A CPU parks in the timer interrupt of the thread it runs: its
        // following ticks must resume its parking loop, not return to the
        // scheduler.
        let cpus = smp::cpu_count();
        let stop = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicUsize::new(0));
        for _ in 0..cpus {
            let (stop, running) = (Arc::clone(&stop), Arc::clone(&running));
            scheduler::spawn(move || {
                running.fetch_add(1, Ordering::SeqCst);
                while !stop.load(Ordering::SeqCst) {
                    core::hint::spin_loop();
                }
                running.fetch_sub(1, Ordering::SeqCst);
            });
        }
        assert!(wait::until(Duration::from_secs(10), || running
            .load(Ordering::SeqCst)
            == cpus));
        for _ in 0..20 {
            super::begin();
            let _ = wait::until(Duration::from_millis(20), || false);
            super::end();
        }
        stop.store(true, Ordering::SeqCst);
        assert!(wait::until(Duration::from_secs(10), || running
            .load(Ordering::SeqCst)
            == 0));
    }
}
