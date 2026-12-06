use core::ops::{Add, AddAssign, Sub, SubAssign};

use crate::time::{self, duration::Duration};

/// A measurement of a monotonically nondecreasing clock.
///
/// The `Instant` type represents a specific point in time, and is used to
/// measure durations and intervals. Internally, it is represented as a
/// `Duration` since the kernel's boot time, which is a convenient way to
/// represent a point in time that can be compared and manipulated using the
/// `Duration` type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instant(Duration);

impl Instant {
    /// Returns the current kernel tick count as an `Instant`. This is a simple
    /// wrapper around the `time::jiffies::jiffies()` function that converts
    /// the tick count into an `Instant`.
    ///
    /// The main inconvenience of using the jiffies count as the internal
    /// representation of an `Instant` is that it has a relatively low
    /// resolution depending on the timer frequency, which can lead to
    /// inaccuracies when measuring durations that are shorter than the timer
    /// tick period. However, this allows to have a simple and very efficient
    /// implementation of the `Instant` that should be very fast.
    #[must_use]
    pub fn now() -> Instant {
        Self(Duration::from(time::jiffies::jiffies()))
    }

    /// Returns the duration that has elapsed since this `Instant`. This is a
    /// simple wrapper around the `Instant::now()` function that calculates the
    /// difference between the current time and this `Instant` to get the
    /// elapsed duration.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        Instant::now() - *self
    }

    /// Returns the duration between this `Instant` and an earlier `Instant`.
    /// If the earlier `Instant` is actually later than this `Instant`, then
    /// the returned `Duration` saturates at zero instead of underflowing or
    /// panicking.
    #[must_use]
    pub fn duration_since(&self, earlier: Instant) -> Duration {
        if *self >= earlier {
            *self - earlier
        } else {
            Duration::ZERO
        }
    }
}

impl Add<Duration> for Instant {
    type Output = Self;

    fn add(self, rhs: Duration) -> Self::Output {
        Self(self.0 + rhs)
    }
}

impl Sub<Instant> for Instant {
    type Output = Duration;

    fn sub(self, rhs: Instant) -> Self::Output {
        self.0 - rhs.0
    }
}

impl Sub<Duration> for Instant {
    type Output = Self;

    fn sub(self, rhs: Duration) -> Self::Output {
        Self(self.0 - rhs)
    }
}

impl AddAssign<Duration> for Instant {
    fn add_assign(&mut self, rhs: Duration) {
        self.0 += rhs;
    }
}

impl SubAssign<Duration> for Instant {
    fn sub_assign(&mut self, rhs: Duration) {
        self.0 -= rhs;
    }
}

/// Tests of [`Instant`], which follows the usual semantics of a monotonic
/// clock (like `std::time::Instant`).
#[cfg(test)]
mod tests {
    use super::Instant;
    use crate::{
        test::ktest,
        time::{duration::Duration, jiffies},
    };

    #[ktest]
    fn now_follows_the_tick_counter() {
        let (ticks, now) = (jiffies::jiffies(), Instant::now());
        let (later_ticks, later) = (jiffies::jiffies(), Instant::now());
        // The counter may have changed between the two readings.
        assert!(
            later - now
                <= Duration::from(later_ticks) - Duration::from(ticks) + jiffies::Tick::DURATION
        );
    }

    #[ktest]
    fn clock_is_monotonic() {
        let mut previous = Instant::now();
        for _ in 0..100_000 {
            let now = Instant::now();
            assert!(now >= previous, "The clock went backwards");
            previous = now;
        }
    }

    #[ktest]
    fn instant_arithmetic() {
        let start = Instant::now();
        let later = start + Duration::from_millis(30);
        assert!(later > start);
        assert_eq!(later - start, Duration::from_millis(30));
        assert_eq!(later - Duration::from_millis(30), start);

        let mut moving = start;
        moving += Duration::from_millis(5);
        assert_eq!(moving - start, Duration::from_millis(5));
        moving -= Duration::from_millis(5);
        assert_eq!(moving, start);
    }

    #[ktest]
    fn duration_since_an_earlier_instant() {
        let start = Instant::now();
        let later = start + Duration::from_secs(1);
        assert_eq!(later.duration_since(start), Duration::from_secs(1));
        assert_eq!(start.duration_since(start), Duration::ZERO);
    }

    #[ktest]
    fn duration_since_a_later_instant_saturates_to_zero() {
        let start = Instant::now();
        assert_eq!(
            start.duration_since(start + Duration::from_secs(1)),
            Duration::ZERO
        );
    }

    #[ktest]
    fn elapsed_time_grows() {
        let start = Instant::now();
        crate::test::wait::for_duration(Duration::from_millis(20));
        assert!(start.elapsed() >= Duration::from_millis(20));
    }
}
