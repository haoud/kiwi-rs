//! Statistics of the interrupts: how many were received from each source, and
//! how long their handlers took. They are only used for debugging (the debug
//! console displays them).
//!
//! - The interrupts of the lines are counted by their descriptor (see
//!   [`IrqDescriptor::durations`]), for all the CPUs together, since a line can
//!   be routed to any CPU.
//! - The system interrupts, which have no line ([`SystemIrq`]), are counted by
//!   each CPU, which is the only writer of its counters.
//!
//! The handlers are timed with the cycle counter of the CPU (see
//! [`arch::time::timestamp`]), which costs a few dozen cycles per interrupt.
//! The spurious and the unexpected interrupts are only counted: they have no
//! handler to time.
//!
//! The timer interrupt is also used to measure the jitter of the timer: the
//! gap between the expected period of the timer and the time actually elapsed
//! since the previous tick. A large jitter means that the interrupts were
//! disabled for a long time, or that the host of a virtual machine did not
//! run the CPU.
//!
//! [`IrqDescriptor::durations`]: super::descriptor::IrqDescriptor::durations
use core::sync::atomic::{AtomicU64, Ordering};

use super::{
    Line,
    descriptor::{self, IrqName},
};
use crate::{
    arch,
    config::{MAX_CPUS, TIMER_HZ},
    library::stats::DurationStats,
};

/// An interrupt without line, counted by each CPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SystemIrq {
    /// The periodic timer of the CPU.
    Timer,

    /// A spurious interrupt, raised by the interrupt controller without any
    /// device asking for it.
    Spurious,

    /// An interrupt on a vector that the kernel does not expect.
    Unexpected,
}

impl SystemIrq {
    /// The number of system interrupts.
    const COUNT: usize = 3;

    /// All the system interrupts, in the order of their index.
    const ALL: [Self; Self::COUNT] = [Self::Timer, Self::Spurious, Self::Unexpected];

    /// Returns a short name of the interrupt, to display it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Timer => "timer",
            Self::Spurious => "spurious",
            Self::Unexpected => "unexpected",
        }
    }

    /// Returns the index of the interrupt in the counters of a CPU.
    const fn index(self) -> usize {
        self as usize
    }
}

/// The source of an interrupt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// An interrupt without line.
    System(SystemIrq),

    /// An interrupt of a line.
    Line(Line),
}

impl core::fmt::Display for Source {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::System(irq) => f.write_str(irq.name()),
            Self::Line(line) => write!(f, "line {}", line.number()),
        }
    }
}

/// The statistics of the system interrupts of a CPU.
struct CpuStats {
    sources: [DurationStats; SystemIrq::COUNT],

    /// The timestamp of the previous timer tick, or 0 before the first one.
    last_tick: AtomicU64,

    /// The largest jitter of the timer since the last call to
    /// [`take_tick_jitter`], in cycles.
    jitter: AtomicU64,
}

/// The statistics of the system interrupts of each CPU, indexed by CPU
/// identifier.
static CPUS: [CpuStats; MAX_CPUS] = [const {
    CpuStats {
        sources: [const { DurationStats::new() }; SystemIrq::COUNT],
        last_tick: AtomicU64::new(0),
        jitter: AtomicU64::new(0),
    }
}; MAX_CPUS];

/// Accounts a system interrupt handled by the current CPU, whose handler
/// started and ended at the given timestamps (the same one for an interrupt
/// without handler). This must be called by the interrupt handler, with the
/// interrupts disabled, so that the CPU is the only writer of its counters.
pub fn record(irq: SystemIrq, start: u64, end: u64) {
    let Some(cpu) = CPUS.get(usize::from(arch::smp::cpu_identifier())) else {
        return;
    };
    cpu.sources[irq.index()].record(end.saturating_sub(start));

    if irq == SystemIrq::Timer {
        let previous = cpu.last_tick.swap(start, Ordering::Relaxed);
        let period = arch::time::timestamp_frequency() / u64::from(TIMER_HZ.as_hertz());
        if previous != 0 && period != 0 {
            let jitter = start.saturating_sub(previous).abs_diff(period);
            cpu.jitter.fetch_max(jitter, Ordering::Relaxed);
        }
    }
}

/// A snapshot of the statistics of one source of interrupts. The durations
/// are in nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Snapshot {
    /// The CPU that counted the interrupts, or `None` for a line, whose
    /// interrupts are counted for all the CPUs together.
    pub cpu: Option<u8>,
    pub source: Source,

    /// The name of the handler of a line (see [`IrqName`]), empty for a
    /// system interrupt.
    pub name: IrqName,

    /// The number of interrupts received since the boot.
    pub count: u64,

    /// The total time spent in the handlers since the boot.
    pub total_ns: u64,

    /// The longest handler since the boot.
    pub max_ns: u64,
}

impl Snapshot {
    fn new(cpu: Option<u8>, source: Source, name: IrqName, stats: &DurationStats) -> Option<Self> {
        let count = stats.count();
        (count > 0).then(|| Self {
            cpu,
            source,
            name,
            count,
            total_ns: arch::time::cycles_to_nanos(stats.total()),
            max_ns: arch::time::cycles_to_nanos(stats.max()),
        })
    }
}

/// Returns the statistics of each source of interrupts that was received at
/// least once: the system interrupts of each CPU, sorted by CPU identifier,
/// then the lines, sorted by number.
///
/// The descriptor of each line is locked in turn, so this should only be used
/// for debugging.
pub fn snapshot() -> impl Iterator<Item = Snapshot> {
    let system = CPUS.iter().zip(0..=u8::MAX).flat_map(|(stats, cpu)| {
        SystemIrq::ALL.into_iter().filter_map(move |irq| {
            Snapshot::new(
                Some(cpu),
                Source::System(irq),
                IrqName::EMPTY,
                &stats.sources[irq.index()],
            )
        })
    });
    let lines = (0..).take(Line::MAX).filter_map(|number| {
        let line = Line::new(number);
        let descriptor = descriptor::get(line).lock();
        Snapshot::new(
            None,
            Source::Line(line),
            *descriptor.name(),
            descriptor.durations(),
        )
    });
    system.chain(lines)
}

/// Returns the longest handler of `source` since the previous call of this
/// function, in nanoseconds, and starts a new period. `cpu` is the CPU of a
/// system interrupt, and is ignored for a line.
///
/// This is meant to be used by a single monitor (the debug console): two
/// readers would split the periods between them.
#[must_use]
pub fn take_recent_max(cpu: Option<u8>, source: Source) -> u64 {
    let cycles = match source {
        Source::System(irq) => cpu
            .and_then(|cpu| CPUS.get(usize::from(cpu)))
            .map_or(0, |stats| stats.sources[irq.index()].take_recent_max()),
        Source::Line(line) => {
            if line.index().is_none() {
                return 0;
            }
            descriptor::get(line).lock().durations().take_recent_max()
        }
    };
    arch::time::cycles_to_nanos(cycles)
}

/// Returns the largest jitter of the timer of all the CPUs since the previous
/// call of this function, in nanoseconds, and starts a new period. Like
/// [`take_recent_max`], this is meant to be used by a single monitor.
#[must_use]
pub fn take_tick_jitter() -> u64 {
    let cycles = CPUS
        .iter()
        .map(|cpu| cpu.jitter.swap(0, Ordering::Relaxed))
        .max()
        .unwrap_or(0);
    arch::time::cycles_to_nanos(cycles)
}

#[cfg(test)]
mod tests {
    use alloc::{format, vec::Vec};

    use super::{Snapshot, Source, SystemIrq, snapshot};
    use crate::{
        arch::{
            irq::{self, Context, Handler, IrqStatus, Line},
            target::irq::InterruptFrame,
        },
        test::ktest,
    };

    /// A line that no device of the test machine uses.
    const UNUSED_LINE: Line = Line::new(5);

    #[ktest]
    fn sources_have_a_name() {
        let names = [
            Source::System(SystemIrq::Timer),
            Source::System(SystemIrq::Spurious),
            Source::System(SystemIrq::Unexpected),
            Source::Line(Line::new(1)),
        ]
        .map(|source| format!("{source}"));
        assert_eq!(names, ["timer", "spurious", "unexpected", "line 1"]);
    }

    #[ktest]
    fn timer_interrupts_are_counted_on_each_cpu() {
        // The timer ticks since the boot on every CPU that runs the tests.
        let snapshots: Vec<Snapshot> = snapshot().collect();
        let timer = snapshots
            .iter()
            .find(|irq| irq.source == Source::System(SystemIrq::Timer))
            .expect("no timer interrupt counted");
        assert!(timer.cpu.is_some());
        assert!(timer.count > 0);
        assert!(timer.max_ns > 0);
        assert!(timer.total_ns >= timer.max_ns);
    }

    #[ktest]
    fn lines_are_named_by_their_handler() {
        let frame = InterruptFrame::default();
        let context = Context::new(Some(UNUSED_LINE), &frame);
        let registration = irq::request(
            UNUSED_LINE,
            "stats-test",
            Handler::function(|_| IrqStatus::Handled),
        )
        .unwrap();
        irq::handle(UNUSED_LINE, &context);
        drop(registration);

        let line = snapshot()
            .find(|irq| irq.source == Source::Line(UNUSED_LINE))
            .expect("the interrupt of the line is not counted");
        assert_eq!(line.name.as_str(), "stats-test");
        assert_eq!(line.cpu, None);
        assert!(
            snapshot()
                .filter(|irq| irq.cpu.is_some())
                .all(|irq| irq.name.is_empty())
        );
    }

    #[ktest]
    fn lines_follow_the_system_interrupts() {
        let snapshots: Vec<Snapshot> = snapshot().collect();
        let first_line = snapshots
            .iter()
            .position(|irq| irq.cpu.is_none())
            .unwrap_or(snapshots.len());
        assert!(snapshots[..first_line].iter().all(|irq| irq.cpu.is_some()));
        assert!(
            snapshots[first_line..]
                .iter()
                .all(|irq| matches!(irq.source, Source::Line(_)))
        );
    }
}
