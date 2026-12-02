use crate::{arch::x86_64, time::duration::Duration};

/// Setup a periodic local timer event to occur at the frequency given by
/// [`config::TIMER_HZ`]. This will configure the local timer to automatically
/// re-schedule itself after each timer event, allowing to have a periodic
/// timer event without having to manually schedule the next event in the
/// timer interrupt handler.
pub fn schedule_periodic_timer() {
    x86_64::apic::local::timer::schedule_periodic_timer();
}

/// Returns the duration since the last timer tick, which can be used to
/// estimate the time until the next timer tick. This is useful for
/// implementing functions like `Instant::now()` that need to provide a
/// high-resolution time measurement that is not limited to the granularity
/// of the timer ticks.
#[must_use]
pub fn since_last_tick() -> Duration {
    x86_64::apic::local::timer::since_last_tick()
}

/// Returns the current value of the time-stamp counter (TSC) of the current
/// CPU, in cycles. The TSC is not synchronized between the CPUs, so only two
/// values read on the same CPU can be compared.
#[must_use]
pub fn timestamp() -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: `rdtsc` only reads the time-stamp counter into `edx:eax`, and
    // the kernel does not restrict its use (CR4.TSD is clear).
    unsafe {
        core::arch::asm!("rdtsc", out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
    }
    (u64::from(high) << 32) | u64::from(low)
}

/// Returns the frequency of the time-stamp counter in Hz, measured while
/// calibrating the Local APIC timer of the bootstrap processor, or 0 if it has
/// not been measured yet.
#[must_use]
pub fn timestamp_frequency() -> u64 {
    x86_64::apic::local::timer::tsc_frequency()
}
