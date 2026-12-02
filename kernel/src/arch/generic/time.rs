use crate::time::duration::Duration;

/// Setup a periodic local timer event to occur at the frequency given by
/// [`config::TIMER_HZ`]. This will configure the local timer to automatically
/// re-schedule itself after each timer event, allowing to have a periodic
/// timer event without having to manually schedule the next event in the
/// timer interrupt handler.
pub fn schedule_periodic_timer() {
    crate::arch::target::time::schedule_periodic_timer();
}

/// Returns the duration since the last timer tick, which can be used to
/// estimate the time until the next timer tick. This is useful for
/// implementing functions like `Instant::now()` that need to provide a
/// high-resolution time measurement that is not limited to the granularity
/// of the timer ticks.
///
/// This function assumes that the timer is configured in periodic mode with
/// a frequency of [`config::TIMER_HZ`].
#[must_use]
pub fn since_last_tick() -> Duration {
    crate::arch::target::time::since_last_tick()
}

/// Returns a timestamp of the current CPU in cycles of a fast, high-resolution
/// counter, to measure short durations. The counters of the CPUs are not
/// synchronized, so only two timestamps taken on the same CPU can be compared.
#[must_use]
pub fn timestamp() -> u64 {
    crate::arch::target::time::timestamp()
}

/// Returns the frequency of the counter of [`timestamp`] in Hz, or 0 if it is
/// unknown (e.g. before the timer is calibrated).
#[must_use]
pub fn timestamp_frequency() -> u64 {
    crate::arch::target::time::timestamp_frequency()
}

/// Converts a number of cycles of [`timestamp`] into nanoseconds. Returns 0 if
/// the frequency of the counter is unknown.
#[must_use]
pub fn cycles_to_nanos(cycles: u64) -> u64 {
    let frequency = timestamp_frequency();
    if frequency == 0 {
        return 0;
    }
    let nanos = u128::from(cycles) * 1_000_000_000 / u128::from(frequency);
    u64::try_from(nanos).unwrap_or(u64::MAX)
}
