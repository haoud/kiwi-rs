use crate::time::duration::Duration;

pub mod duration;
pub mod instant;
pub mod jiffies;
pub mod timer;

/// A timer frequency, in Hz.
///
/// This newtype is used to represent the frequency of a timer with a sanity
/// check on the value, to ensure that it is within the acceptable range for
/// the hardware timer and that it is not too low or too high.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerFrequency(u32);

impl TimerFrequency {
    pub const MAX: Self = Self(10_000);
    pub const MIN: Self = Self(1);

    /// Creates a new `TimerFrequency` with the given frequency in Hz.
    ///
    /// # Panics
    /// Panics if the given frequency is less than 1 Hz or greater than
    /// 10,000 Hz, which should be a reasonable range for most hardware
    /// timers and is flexible enough for all use cases in the kernel.
    #[must_use]
    pub const fn new(frequency: u32) -> Self {
        if frequency < Self::MIN.0 {
            panic!("Timer frequency cannot be zero");
        } else if frequency > Self::MAX.0 {
            panic!("Timer frequency is too high");
        } else {
            Self(frequency)
        }
    }

    /// Creates a new `TimerFrequency` from the given duration, by computing the
    /// frequency as the inverse of the duration.
    ///
    /// # Panics
    /// Panics if the given duration is less than 100 microseconds or greater than
    /// 1 second, which should be a reasonable range for most hardware timers and
    /// is flexible enough for all use cases in the kernel.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub const fn from_duration(duration: Duration) -> Self {
        if duration.as_nanos() < Self::MAX.as_duration().as_nanos() {
            panic!("Timer tick duration is too short");
        } else if duration.as_nanos() > Self::MIN.as_duration().as_nanos() {
            panic!("Timer tick duration is too long");
        } else {
            Self::new((1_000_000_000 / duration.as_nanos()) as u32)
        }
    }

    /// Converts this `TimerFrequency` to a `Duration` to represent the
    /// duration of a timer tick.
    #[must_use]
    pub const fn as_duration(&self) -> Duration {
        Duration::from_nanos(1_000_000_000 / self.0 as u64)
    }

    /// Returns the frequency in Hz of this `TimerFrequency`.
    #[must_use]
    pub const fn as_hertz(&self) -> u32 {
        self.0
    }
}

/// Tests of [`TimerFrequency`]: a timer frequency in Hz, between 1 Hz and 10 kHz.
///
/// The period of a frequency `f` is `1 / f` seconds, and conversely: the
/// expected values are computed from this definition. The valid periods are
/// therefore the ones between 100 µs (10 kHz) and 1 s (1 Hz).
#[cfg(test)]
mod tests {
    use super::{Duration, TimerFrequency};
    use crate::config;
    use crate::test::ktest;

    #[ktest]
    fn period_is_the_inverse_of_the_frequency() {
        assert_eq!(TimerFrequency::new(1).as_duration(), Duration::from_secs(1));
        assert_eq!(
            TimerFrequency::new(1_000).as_duration(),
            Duration::from_millis(1)
        );
        assert_eq!(
            TimerFrequency::new(10_000).as_duration(),
            Duration::from_micros(100)
        );
        assert_eq!(
            TimerFrequency::new(250).as_duration(),
            Duration::from_millis(4)
        );
    }

    #[ktest]
    fn hertz_are_preserved() {
        for hz in [1, 100, 250, 1_000, 10_000] {
            assert_eq!(TimerFrequency::new(hz).as_hertz(), hz);
        }
    }

    #[ktest]
    fn bounds_are_one_hertz_and_ten_kilohertz() {
        assert_eq!(TimerFrequency::MIN.as_hertz(), 1);
        assert_eq!(TimerFrequency::MAX.as_hertz(), 10_000);
        assert!(TimerFrequency::MIN < TimerFrequency::MAX);
    }

    #[ktest(should_panic)]
    fn zero_hertz_is_rejected() {
        let _ = TimerFrequency::new(0);
    }

    #[ktest(should_panic)]
    fn frequency_above_ten_kilohertz_is_rejected() {
        let _ = TimerFrequency::new(10_001);
    }

    #[ktest]
    fn frequency_from_a_period_within_the_range() {
        assert_eq!(
            TimerFrequency::from_duration(Duration::from_millis(1)).as_hertz(),
            1_000
        );
        assert_eq!(
            TimerFrequency::from_duration(Duration::from_millis(4)).as_hertz(),
            250
        );
    }

    #[ktest]
    fn frequency_from_the_extreme_periods() {
        assert_eq!(
            TimerFrequency::from_duration(Duration::from_secs(1)),
            TimerFrequency::MIN
        );
        assert_eq!(
            TimerFrequency::from_duration(Duration::from_micros(100)),
            TimerFrequency::MAX
        );
    }

    #[ktest]
    fn period_and_frequency_round_trip() {
        for hz in [1, 2, 10, 100, 250, 500, 1_000, 2_000, 5_000, 10_000] {
            let frequency = TimerFrequency::new(hz);
            assert_eq!(
                TimerFrequency::from_duration(frequency.as_duration()),
                frequency
            );
        }
    }

    #[ktest(should_panic)]
    fn period_shorter_than_100_microseconds_is_rejected() {
        let _ = TimerFrequency::from_duration(Duration::from_micros(99));
    }

    #[ktest(should_panic)]
    fn period_longer_than_one_second_is_rejected() {
        let _ = TimerFrequency::from_duration(Duration::from_millis(1_001));
    }

    #[ktest]
    fn configured_frequency_is_valid() {
        assert!(config::TIMER_HZ >= TimerFrequency::MIN && config::TIMER_HZ <= TimerFrequency::MAX);
    }
}
