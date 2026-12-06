//! Statistics of repeated short operations: how many ran, how long they took
//! in total, and the longest one.
//!
//! The counters are meant to be updated by a single writer at a time (the CPU
//! that owns them, or the holder of a lock), so they are updated with a plain
//! load and store instead of an atomic read-modify-write, which is much more
//! expensive. Only the maximums use an atomic read-modify-write, because a
//! reader can reset the recent maximum while the writer updates it. Two
//! concurrent writers would only lose some counts.
use core::sync::atomic::{AtomicU64, Ordering};

/// The statistics of the durations of an operation, in any unit (the caller
/// chooses it, e.g. cycles of the time-stamp counter).
#[derive(Debug)]
pub struct DurationStats {
    count: AtomicU64,
    total: AtomicU64,
    max: AtomicU64,
    recent_max: AtomicU64,
}

impl DurationStats {
    /// Creates statistics without any operation.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            count: AtomicU64::new(0),
            total: AtomicU64::new(0),
            max: AtomicU64::new(0),
            recent_max: AtomicU64::new(0),
        }
    }

    /// Accounts an operation that took `duration`. There must be a single
    /// writer at a time: concurrent calls would lose some counts.
    pub fn record(&self, duration: u64) {
        add(&self.count, 1);
        add(&self.total, duration);
        self.max.fetch_max(duration, Ordering::Relaxed);
        self.recent_max.fetch_max(duration, Ordering::Relaxed);
    }

    /// Returns the number of operations accounted.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    /// Returns the sum of the durations of the operations, wrapping around on
    /// overflow.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    /// Returns the longest operation.
    #[must_use]
    pub fn max(&self) -> u64 {
        self.max.load(Ordering::Relaxed)
    }

    /// Returns the longest operation since the previous call of this
    /// function, and starts a new period.
    ///
    /// This is meant to be used by a single reader: two readers would split
    /// the periods between them.
    #[must_use]
    pub fn take_recent_max(&self) -> u64 {
        self.recent_max.swap(0, Ordering::Relaxed)
    }
}

impl Default for DurationStats {
    fn default() -> Self {
        Self::new()
    }
}

/// Adds `value` to a counter that has a single writer, without an atomic
/// read-modify-write.
fn add(counter: &AtomicU64, value: u64) {
    let sum = counter.load(Ordering::Relaxed).wrapping_add(value);
    counter.store(sum, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::DurationStats;
    use crate::test::ktest;

    #[ktest]
    fn new_statistics_are_empty() {
        let stats = DurationStats::new();
        assert_eq!(stats.count(), 0);
        assert_eq!(stats.total(), 0);
        assert_eq!(stats.max(), 0);
        assert_eq!(stats.take_recent_max(), 0);
    }

    #[ktest]
    fn operations_are_accounted() {
        let stats = DurationStats::new();
        for duration in [5, 20, 10] {
            stats.record(duration);
        }
        assert_eq!(stats.count(), 3);
        assert_eq!(stats.total(), 35);
        assert_eq!(stats.max(), 20);
    }

    #[ktest]
    fn taking_the_recent_max_starts_a_new_period() {
        let stats = DurationStats::new();
        stats.record(20);
        assert_eq!(stats.take_recent_max(), 20);
        assert_eq!(stats.take_recent_max(), 0);

        // The maximum since the creation is kept.
        stats.record(5);
        assert_eq!(stats.take_recent_max(), 5);
        assert_eq!(stats.max(), 20);
    }

    #[ktest]
    fn total_wraps_around() {
        let stats = DurationStats::new();
        stats.record(u64::MAX);
        stats.record(2);
        assert_eq!(stats.total(), 1);
        assert_eq!(stats.max(), u64::MAX);
    }
}
