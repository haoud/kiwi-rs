//! A limit on the number of reports of an event: its first occurrences are
//! reported, up to a limit, and the last one says that the next ones will not
//! be reported anymore.
//!
//! It limits the logs of an event that may repeat very often, such as an
//! interrupt that no handler claims: writing a log line on the serial port
//! costs far more than handling the event, so logging each occurrence of a
//! flood of events could freeze the CPU that receives them.
//!
//! ```ignore
//! static SPURIOUS: ReportLimit = ReportLimit::new(1000);
//!
//! if let Some(report) = SPURIOUS.record() {
//!     // "Spurious interrupt (#1)", ..., "Spurious interrupt (#999)", then
//!     // "Spurious interrupt (#1000, the next ones are not logged anymore)",
//!     // then nothing.
//!     log::warn!("Spurious interrupt ({report})");
//! }
//! ```
use core::{
    fmt,
    sync::atomic::{AtomicU64, Ordering},
};

/// An occurrence of an event that should be reported, returned by
/// [`ReportLimit::record`]. It is displayed as the number of the occurrence
/// (e.g. `#3`), and the last one reported also says that the next ones will
/// not be (e.g. `#1000, the next ones are not logged anymore`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Report {
    count: u64,
    last: bool,
}

impl Report {
    /// Returns the number of the occurrence, from 1.
    #[must_use]
    pub const fn count(self) -> u64 {
        self.count
    }

    /// Returns whether this is the last occurrence reported: the next ones
    /// will not be.
    #[must_use]
    pub const fn is_last(self) -> bool {
        self.last
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.count)?;
        if self.last {
            f.write_str(", the next ones are not logged anymore")?;
        }
        Ok(())
    }
}

/// A counter of the occurrences of an event, which reports the first
/// `limit` ones only. It can be shared by several CPUs.
#[derive(Debug)]
pub struct ReportLimit {
    count: AtomicU64,
    limit: u64,
}

impl ReportLimit {
    /// Creates a counter that reports the first `limit` occurrences of an
    /// event.
    ///
    /// # Panics
    /// Panics if `limit` is zero.
    #[must_use]
    pub const fn new(limit: u64) -> Self {
        assert!(limit > 0, "the limit of the reports cannot be zero");
        Self {
            count: AtomicU64::new(0),
            limit,
        }
    }

    /// Records an occurrence of the event. Returns a [`Report`] if this
    /// occurrence should be reported (one of the first `limit` ones), and
    /// `None` otherwise.
    #[must_use]
    pub fn record(&self) -> Option<Report> {
        let count = self.count.fetch_add(1, Ordering::Relaxed) + 1;
        (count <= self.limit).then_some(Report {
            count,
            last: count == self.limit,
        })
    }

    /// Returns the number of occurrences recorded so far, reported or not.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    /// Forgets the occurrences recorded so far: the next ones are reported
    /// again, up to the limit.
    pub fn reset(&self) {
        self.count.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec::Vec};

    use crate::test::ktest;

    use super::{Report, ReportLimit};

    #[ktest]
    fn only_the_first_occurrences_are_reported() {
        let limit = ReportLimit::new(3);
        let reported: Vec<u64> = (0..10)
            .filter_map(|_| limit.record())
            .map(Report::count)
            .collect();
        assert_eq!(reported, [1, 2, 3]);
        assert_eq!(limit.count(), 10);
    }

    #[ktest]
    fn last_report_says_that_the_next_ones_are_not_reported() {
        let limit = ReportLimit::new(3);
        let reports: Vec<_> = (0..5)
            .filter_map(|_| limit.record())
            .map(|report| report.to_string())
            .collect();
        assert_eq!(
            reports,
            ["#1", "#2", "#3, the next ones are not logged anymore"]
        );
    }

    #[ktest]
    fn reset_limit_reports_again() {
        let limit = ReportLimit::new(1);
        assert!(limit.record().is_some_and(Report::is_last));
        assert_eq!(limit.record(), None);
        limit.reset();
        assert_eq!(limit.count(), 0);
        assert_eq!(limit.record().map(Report::count), Some(1));
    }

    #[ktest(should_panic)]
    fn limit_cannot_be_zero() {
        let _ = ReportLimit::new(core::hint::black_box(0));
    }
}
