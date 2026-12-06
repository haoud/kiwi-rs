use core::{
    cell::Cell,
    sync::atomic::{AtomicU64, Ordering},
};

use macros::{init, per_cpu};

use crate::{
    arch::{
        irq::Context,
        x86_64::{
            self,
            apic::{self, local::Register},
            irq::Vector,
        },
    },
    config, scheduler,
    time::{self, TimerFrequency, duration::Duration},
};

/// The frequency of the Local APIC timer in Hz
#[per_cpu]
static FREQUENCY: Cell<u32> = Cell::new(0);

/// Calibrate the Local APIC timer.
///
/// This function will measure the frequency of the Local APIC timer by using
/// the PIT as a reference, and store it for [`schedule_periodic_timer`], which
/// computes the initial count of the timer from it.
///
/// # Safety
/// This function should only be called once per core during the initialization
/// of the kernel.
#[init]
pub unsafe fn calibrate() {
    // Perform a sleep of 50 milliseconds using the PIT, and measure the
    // number of ticks elapsed in the Local APIC timer during that time.
    // We must sleep for a sufficiently long time since Kiwi is mainly used
    // inside a VM, and the Local APIC timer frequency is very high and the
    // calibration can be greatly affected by the scheduling of the VM. By
    // sleeping for a long time, we can mitigate that effect.
    // The time-stamp counter is measured during the same sleep, to convert
    // the cycles it counts into durations.
    let sleep_token = x86_64::pit::prepare_sleep(50);
    apic::local::write_register(Register::DIVIDE_CONFIGURATION, 0b0011);
    apic::local::write_register(Register::INITIAL_COUNT, u32::MAX);
    let tsc_start = x86_64::time::timestamp();
    x86_64::pit::perform_sleep(sleep_token);
    let tsc_elapsed = x86_64::time::timestamp().wrapping_sub(tsc_start);

    let elapsed = u32::MAX - apic::local::read_register(Register::CURRENT_COUNT);
    let frequency = elapsed * 20;
    let granularity = 1_000_000_000 / frequency;

    log::debug!(
        "(CPU {}) Local APIC timer frequency: {} Hz (granularity: {} ns)",
        x86_64::smp::cpu_identifier(),
        frequency,
        granularity
    );

    FREQUENCY.local().set(frequency);

    // The first CPU calibrated is the bootstrap processor: its measure is
    // kept, assuming that all the CPUs share the same TSC frequency.
    _ = TSC_FREQUENCY.compare_exchange(0, tsc_elapsed * 20, Ordering::Relaxed, Ordering::Relaxed);
}

/// The frequency of the time-stamp counter in Hz, measured by [`calibrate`]
/// on the bootstrap processor.
static TSC_FREQUENCY: AtomicU64 = AtomicU64::new(0);

/// Returns the frequency of the time-stamp counter in Hz, or 0 if it has not
/// been measured yet.
#[must_use]
pub fn tsc_frequency() -> u64 {
    TSC_FREQUENCY.load(Ordering::Relaxed)
}

/// Set the Local APIC timer to periodic mode with the given frequency.
pub fn schedule_periodic_timer() {
    // SAFETY: Configuring the Local APIC timer in periodic mode with a valid
    // frequency should not cause any safety issues, as long as the APIC as
    // been properly initialized.
    unsafe {
        let counter = frequency_to_counter(config::TIMER_HZ);
        apic::local::write_register(Register::LVT_TIMER, u32::from(Vector::TIMER) | 0x20000);
        apic::local::write_register(Register::DIVIDE_CONFIGURATION, 0b0011);
        apic::local::write_register(Register::INITIAL_COUNT, counter);
    }
}

/// Get the duration elapsed since the last Local APIC timer tick.
///
/// FIXME: If this function is called after a timer tick IRQ has been triggered
/// but before the timer tick handler has been called, it will return the
/// duration elapsed since the last triggered timer tick, which is not up to
/// date with the current timer tick of the kernel.
/// Possible solutions to this issue include:
/// - Using the oneshot mode in order to avoid the internal counter of the Local
///   APIC timer to restart before the timer tick handler is called. This will
///   increase the overhead a little bit and may drift the timer frequency.
/// - Using a separate counter to track the elapsed time since the last timer
///   tick, for example by using the TSC if an invariant TSC is available.
#[must_use]
pub fn since_last_tick() -> Duration {
    let apic_frequency = u64::from(FREQUENCY.local().get());
    if apic_frequency == 0 {
        return Duration::from_nanos(0);
    }

    let initial = frequency_to_counter(config::TIMER_HZ);
    let elapsed = initial - read_current_count();
    let elapsed = (u64::from(elapsed) * 1_000_000_000) / apic_frequency;
    Duration::from_nanos(elapsed)
}

/// Convert a timer frequency in Hz to a initial counter value for the
/// Local APIC timer.
fn frequency_to_counter(frequency: TimerFrequency) -> u32 {
    FREQUENCY.local().get() / frequency.as_hertz()
}

/// Read the current count value of the Local APIC timer.
#[must_use]
fn read_current_count() -> u32 {
    // SAFETY: This function is only reading from the Local APIC timer's
    // current count register and should be safe to call at any time after
    // the Local APIC timer has been initialized.
    unsafe { apic::local::read_register(Register::CURRENT_COUNT) }
}

/// Handle a Local APIC timer interrupt.
///
/// Only the BSP increments the jiffies, but each CPU handles its own expired
/// timers, so that the callback of a timer is executed on the CPU that
/// registered it.
pub(in crate::arch::x86_64) fn handle_irq(context: &Context) {
    // The end of the interrupt is signaled first: the tests park the CPUs
    // below until the end of the test, woken up by the next ticks.
    context.acknowledge_irq();
    // The tests running alone park the other CPUs here, and may ask another
    // CPU to count the jiffies while the bootstrap processor is parked.
    #[cfg(any(test, feature = "testing"))]
    let keeps_time = match crate::test::exclusive::on_tick() {
        crate::test::exclusive::Tick::CountJiffies => true,
        crate::test::exclusive::Tick::Handle => false,
        crate::test::exclusive::Tick::Ignore => return,
    };
    #[cfg(not(any(test, feature = "testing")))]
    let keeps_time = crate::arch::smp::is_bsp();
    if keeps_time {
        time::jiffies::increment_jiffies();
    }
    scheduler::load::account_tick();
    time::timer::handle_expired_timers();
    #[cfg(any(test, feature = "testing"))]
    crate::test::check_timeout();
}
