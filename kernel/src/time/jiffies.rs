use core::{
    ops::{Add, AddAssign, Sub, SubAssign},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{config, time::duration::Duration};

/// A number of a timer ticks. Ticks are the basic unit of time measurement in
/// the kernel, and their duration is fixed by the timer frequency configured
/// in `config::TIMER_HZ`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tick(u64);

impl Tick {
    /// The duration of a single tick, which is determined by the timer
    /// frequency configured in `config::TIMER_HZ`.
    pub const DURATION: Duration = config::TIMER_HZ.as_duration();

    /// A `Tick` with a value of zero, representing the starting point for
    /// measuring time in ticks.
    pub const ZERO: Self = Self(0);

    /// Get the tick value as a `u64`.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl From<Duration> for Tick {
    /// Converts a `Duration` to a `Tick` by dividing the duration by the
    /// duration of a single tick, rounding up to the nearest tick if the
    /// duration is not an exact multiple of the tick duration.
    fn from(duration: Duration) -> Self {
        Self(duration.as_nanos().div_ceil(Tick::DURATION.as_nanos()))
    }
}

impl From<Tick> for Duration {
    /// Converts a `Tick` to a `Duration` by multiplying the tick value by the
    /// duration of a single tick.
    fn from(tick: Tick) -> Self {
        Self::from_nanos(tick.as_u64() * Tick::DURATION.as_nanos())
    }
}

impl From<Tick> for u64 {
    /// Converts a `Tick` to a `u64` by returning the tick value as a `u64`.
    fn from(tick: Tick) -> Self {
        tick.as_u64()
    }
}

impl Add<u64> for Tick {
    type Output = Self;

    fn add(self, rhs: u64) -> Self::Output {
        Self(self.0 + rhs)
    }
}

impl Sub<u64> for Tick {
    type Output = Self;

    fn sub(self, rhs: u64) -> Self::Output {
        Self(self.0 - rhs)
    }
}

impl AddAssign<u64> for Tick {
    fn add_assign(&mut self, rhs: u64) {
        self.0 += rhs;
    }
}

impl SubAssign<u64> for Tick {
    fn sub_assign(&mut self, rhs: u64) {
        self.0 -= rhs;
    }
}

/// The number of jiffies since the system booted. This is incremented by the
/// timer interrupt handler at each timer tick, and can be used to measure the
/// time elapsed since the system booted or since a specific event. Only the
/// BSP should increment it at each timer tick.
///
/// A relaxed ordering is enough: the counter does not protect any other data,
/// and the accesses to a single atomic variable are always seen in the same
/// order by all the CPUs, so the counter never goes backwards.
static JIFFIES: AtomicU64 = AtomicU64::new(0);

/// Increment the number of jiffies by one tick. This should be called by the
/// timer interrupt handler at each timer tick to keep track of the time
/// elapsed since the system booted. Only once core should call this function
/// per timer tick.
pub fn increment_jiffies() {
    JIFFIES.fetch_add(1, Ordering::Relaxed);
}

/// Returns the number of jiffies since the system booted.
#[must_use]
pub fn jiffies() -> Tick {
    Tick(JIFFIES.load(Ordering::Relaxed))
}

/// Tests of the tick counter. A tick lasts `1 / TIMER_HZ` seconds: converting
/// a duration to ticks rounds up (a delay is never shortened), converting
/// ticks to a duration is exact. The counter is incremented by the timer
/// interrupt of the bootstrap processor.
#[cfg(test)]
mod tests {
    use super::{Tick, jiffies};
    use crate::{
        config,
        test::{ktest, wait},
        time::duration::Duration,
    };

    /// Returns `n` ticks after zero.
    fn ticks(n: u64) -> Tick {
        Tick::ZERO + n
    }

    #[ktest]
    fn tick_lasts_one_period_of_the_timer() {
        assert_eq!(Tick::DURATION, config::TIMER_HZ.as_duration());
        assert_eq!(
            Tick::DURATION.as_nanos(),
            1_000_000_000 / u64::from(config::TIMER_HZ.as_hertz())
        );
    }

    #[ktest]
    fn ticks_to_duration_is_exact() {
        assert_eq!(Duration::from(Tick::ZERO), Duration::ZERO);
        assert_eq!(Duration::from(ticks(1)), Tick::DURATION);
        assert_eq!(Duration::from(ticks(250)), Tick::DURATION * 250);
    }

    #[ktest]
    fn duration_to_ticks_rounds_up() {
        let tick = Tick::DURATION;
        assert_eq!(Tick::from(Duration::ZERO), Tick::ZERO);
        assert_eq!(Tick::from(Duration::from_nanos(1)), ticks(1));
        assert_eq!(Tick::from(tick), ticks(1));
        assert_eq!(Tick::from(tick + Duration::from_nanos(1)), ticks(2));
        assert_eq!(Tick::from(tick * 10 - Duration::from_nanos(1)), ticks(10));
        assert_eq!(Tick::from(tick * 10), ticks(10));
    }

    #[ktest]
    fn tick_arithmetic() {
        let mut tick = ticks(5);
        assert_eq!((tick + 3).as_u64(), 8);
        assert_eq!((tick - 3).as_u64(), 2);
        tick += 10;
        assert_eq!(u64::from(tick), 15);
        tick -= 15;
        assert_eq!(tick, Tick::ZERO);
        assert!(ticks(1) > Tick::ZERO);
    }

    #[ktest]
    fn counter_advances_with_the_timer() {
        let start = jiffies();
        assert!(
            wait::until(Duration::from_secs(2), || jiffies() >= start + 10),
            "The tick counter does not advance"
        );
    }
}
