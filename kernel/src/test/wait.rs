//! Helpers to wait for something to happen in a test.
use crate::{
    arch::irq,
    time::{duration::Duration, instant::Instant},
};

/// Busy-waits until the condition is true, or until the timeout expires.
/// Returns true if the condition became true. The timeout is measured with the
/// kernel clock, so the interrupts must be enabled.
///
/// The timeout only detects a condition that never becomes true: it is
/// multiplied by the factor of `ktest.time_scale` (see [`super::scaled`]).
///
/// # Panics
/// Panics if the interrupts are disabled (see [`assert_clock_runs`]).
pub fn until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    assert_clock_runs();
    let timeout = super::scaled(timeout);
    let start = Instant::now();
    loop {
        if condition() {
            return true;
        }
        if Instant::now().duration_since(start) > timeout {
            return condition();
        }
        core::hint::spin_loop();
    }
}

/// Busy-waits for the given duration, measured with the kernel clock.
///
/// Since this function uses the kernel clock, interrupts must be enabled
/// for it to work correctly, otherwise it will busy-wait forever.
///
/// # Panics
/// Panics if the interrupts are disabled (see [`assert_clock_runs`]).
pub fn for_duration(duration: Duration) {
    assert_clock_runs();
    let start = Instant::now();
    while Instant::now().duration_since(start) < duration {
        core::hint::spin_loop();
    }
}

/// Panics if the interrupts are disabled on the current CPU. The kernel clock
/// is driven by the timer interrupts: while a test runs alone, the other CPUs
/// are parked and this CPU is the only one to count the time, so a wait with
/// the interrupts disabled (e.g. in a timer callback, run in the timer
/// interrupt) would never end, and the test would hang without any output
/// instead of failing.
///
/// # Panics
/// Panics if the interrupts are disabled.
fn assert_clock_runs() {
    assert!(
        irq::enabled(),
        "Waiting on the kernel clock with the interrupts disabled: it would never end"
    );
}

/// Tests of the wait helpers.
#[cfg(test)]
mod tests {
    use super::{for_duration, until};
    use crate::{arch::irq, test::ktest, time::duration::Duration};

    #[ktest(should_panic(expected = "interrupts disabled"))]
    fn waiting_for_a_duration_with_the_interrupts_disabled_panics() {
        irq::without(|| for_duration(Duration::from_millis(1)));
    }

    #[ktest(should_panic(expected = "interrupts disabled"))]
    fn waiting_for_a_condition_with_the_interrupts_disabled_panics() {
        irq::without(|| until(Duration::from_millis(1), || false));
    }
}
