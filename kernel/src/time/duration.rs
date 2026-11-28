use core::{
    iter::Sum,
    ops::{Add, AddAssign, Div, DivAssign, Mul, MulAssign, Sub, SubAssign},
};

/// A duration of time, represented as a number of nanoseconds. This is a
/// simple wrapper that is more convenient to work with than a raw number of
/// nanoseconds, and is more efficient than the `core::time::Duration` type
/// since it only needs to store a single u64 value.
///
/// Storing a nanosecond duration as a single u64 value allows us to represent
/// durations up to approximately 584 years, which should enough for all use
/// cases in the kernel, while still being efficient to store and manipulate.
///
/// # Overflow behavior
/// The `Duration` type does not perform any overflow checks on its operations,
/// so it is the caller's responsibility to ensure that the durations being
/// added or subtracted do not overflow the maximum representable duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Duration {
    nanos: u64,
}

impl Duration {
    /// A `Duration` that represents zero time.
    pub const ZERO: Self = Self { nanos: 0 };

    /// Returns a `Duration` that represents zero time.
    #[must_use]
    pub const fn none() -> Self {
        Self { nanos: 0 }
    }

    /// Creates a new `Duration` from the given number of nanoseconds.
    #[must_use]
    pub const fn from_nanos(nanos: u64) -> Self {
        Self { nanos }
    }

    /// Creates a new `Duration` from the given number of microseconds.
    #[must_use]
    pub const fn from_micros(micros: u64) -> Self {
        Self {
            nanos: micros * 1_000,
        }
    }

    /// Creates a new `Duration` from the given number of milliseconds.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self {
            nanos: millis * 1_000_000,
        }
    }

    /// Creates a new `Duration` from the given number of seconds.
    #[must_use]
    pub const fn from_secs(secs: u64) -> Self {
        Self {
            nanos: secs * 1_000_000_000,
        }
    }

    /// Returns the total number of nanoseconds represented by this `Duration`.
    #[must_use]
    pub const fn as_nanos(&self) -> u64 {
        self.nanos
    }

    /// Returns the total number of microseconds represented by this
    /// `Duration`, rounding down to the nearest microsecond.
    #[must_use]
    pub const fn as_micros(&self) -> u64 {
        self.nanos / 1_000
    }

    /// Returns the total number of milliseconds represented by this
    /// `Duration`, rounding down to the nearest millisecond.
    #[must_use]
    pub const fn as_millis(&self) -> u64 {
        self.nanos / 1_000_000
    }

    /// Returns the total number of seconds represented by this `Duration`,
    /// rounding down to the nearest second.
    #[must_use]
    pub const fn as_secs(&self) -> u64 {
        self.nanos / 1_000_000_000
    }
}

impl Add for Duration {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self {
            nanos: self.nanos + rhs.nanos,
        }
    }
}

impl Sub for Duration {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        Self {
            nanos: self.nanos - rhs.nanos,
        }
    }
}

impl Mul<u32> for Duration {
    type Output = Self;

    fn mul(self, rhs: u32) -> Self::Output {
        Self {
            nanos: self.nanos * u64::from(rhs),
        }
    }
}

impl Div<u32> for Duration {
    type Output = Self;

    fn div(self, rhs: u32) -> Self::Output {
        Self {
            nanos: self.nanos / u64::from(rhs),
        }
    }
}

impl AddAssign for Duration {
    fn add_assign(&mut self, rhs: Self) {
        self.nanos += rhs.nanos;
    }
}

impl SubAssign for Duration {
    fn sub_assign(&mut self, rhs: Self) {
        self.nanos -= rhs.nanos;
    }
}

impl MulAssign<u32> for Duration {
    fn mul_assign(&mut self, rhs: u32) {
        self.nanos *= u64::from(rhs);
    }
}

impl DivAssign<u32> for Duration {
    fn div_assign(&mut self, rhs: u32) {
        self.nanos /= u64::from(rhs);
    }
}

impl Sum for Duration {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::from_nanos(0), |acc, x| acc + x)
    }
}

/// Tests of [`Duration`]: a duration stored as a number of nanoseconds.
///
/// Expected values follow the SI prefixes (1 s = 10^3 ms = 10^6 µs = 10^9 ns)
/// and the documented truncating conversions, like `core::time::Duration`.
#[cfg(test)]
mod tests {
    use super::Duration;

    #[test_case]
    fn constructors_use_si_units() {
        assert_eq!(Duration::from_secs(3).as_nanos(), 3_000_000_000);
        assert_eq!(Duration::from_millis(3).as_nanos(), 3_000_000);
        assert_eq!(Duration::from_micros(3).as_nanos(), 3_000);
        assert_eq!(Duration::from_nanos(3).as_nanos(), 3);
    }

    #[test_case]
    fn conversions_round_down() {
        let duration = Duration::from_nanos(1_999_999_999);
        assert_eq!(duration.as_secs(), 1);
        assert_eq!(duration.as_millis(), 1_999);
        assert_eq!(duration.as_micros(), 1_999_999);
        assert_eq!(Duration::from_nanos(999).as_micros(), 0);
    }

    #[test_case]
    fn conversions_agree_with_core_duration() {
        for nanos in [0, 1, 999, 1_000, 123_456_789, 86_400_000_000_123, u64::MAX] {
            let ours = Duration::from_nanos(nanos);
            let core = core::time::Duration::from_nanos(nanos);
            assert_eq!(u128::from(ours.as_micros()), core.as_micros());
            assert_eq!(u128::from(ours.as_millis()), core.as_millis());
            assert_eq!(ours.as_secs(), core.as_secs());
        }
    }

    #[test_case]
    fn zero_is_the_empty_duration() {
        assert_eq!(Duration::ZERO, Duration::none());
        assert_eq!(Duration::ZERO.as_nanos(), 0);
        assert_eq!(Duration::ZERO, Duration::from_secs(0));
    }

    #[test_case]
    fn equal_durations_built_with_different_units_are_equal() {
        assert_eq!(Duration::from_secs(2), Duration::from_millis(2_000));
        assert_eq!(Duration::from_millis(2), Duration::from_micros(2_000));
        assert_eq!(Duration::from_micros(2), Duration::from_nanos(2_000));
    }

    #[test_case]
    fn durations_are_ordered_by_length() {
        assert!(Duration::from_nanos(1) > Duration::ZERO);
        assert!(Duration::from_millis(1) < Duration::from_micros(1_001));
        assert!(Duration::from_secs(1) > Duration::from_millis(999));
    }

    #[test_case]
    fn arithmetic_operators() {
        let a = Duration::from_millis(1_500);
        let b = Duration::from_millis(500);
        assert_eq!(a + b, Duration::from_secs(2));
        assert_eq!(a - b, Duration::from_secs(1));
        assert_eq!(b * 3, a);
        assert_eq!(a / 3, b);
        assert_eq!(Duration::from_nanos(10) / 3, Duration::from_nanos(3));
    }

    #[test_case]
    fn compound_assignment_operators() {
        let mut duration = Duration::from_secs(1);
        duration += Duration::from_millis(500);
        assert_eq!(duration, Duration::from_millis(1_500));
        duration -= Duration::from_millis(250);
        assert_eq!(duration, Duration::from_millis(1_250));
        duration *= 4;
        assert_eq!(duration, Duration::from_secs(5));
        duration /= 5;
        assert_eq!(duration, Duration::from_secs(1));
    }

    #[test_case]
    fn sum_of_durations() {
        let total: Duration = (1..=4).map(Duration::from_secs).sum();
        assert_eq!(total, Duration::from_secs(10));
        let empty: Duration = core::iter::empty().sum();
        assert_eq!(empty, Duration::ZERO);
    }

    #[test_case]
    fn constructors_are_usable_in_constants() {
        const TIMEOUT: Duration = Duration::from_millis(50);
        assert_eq!(TIMEOUT.as_micros(), 50_000);
    }
}
