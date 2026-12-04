//! Helpers to wait for something to happen in a test.
use crate::time::{duration::Duration, instant::Instant};

/// Busy-waits until the condition is true, or until the timeout expires.
/// Returns true if the condition became true. The timeout is measured with the
/// kernel clock, so the interrupts must be enabled.
///
/// The timeout only detects a condition that never becomes true: it is
/// multiplied by the factor of `ktest.time_scale` (see [`super::scaled`]).
pub fn until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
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
pub fn for_duration(duration: Duration) {
    let start = Instant::now();
    while Instant::now().duration_since(start) < duration {
        core::hint::spin_loop();
    }
}
