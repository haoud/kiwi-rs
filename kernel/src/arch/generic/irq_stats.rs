//! Statistics of the interrupts handled by each CPU: how many were received
//! from each source, and how long their handlers took.
//!
//! The handlers are timed with the cycle counter of the CPU (see
//! [`time::timestamp`]), which costs a few dozen cycles per interrupt. The
//! counters of a CPU are only written by that CPU, so they are updated with a
//! plain load and store; only the maximums, which can be reset by a reader,
//! need an atomic read-modify-write.
//!
//! The timer interrupt is also used to measure the jitter of the timer: the
//! gap between the expected period of the timer and the time actually elapsed
//! since the previous tick. A large jitter means that the interrupts were
//! disabled for a long time, or that the host of a virtual machine did not
//! run the CPU.
use core::sync::atomic::{AtomicU64, Ordering};

use crate::{
    arch::{smp, time},
    config::{MAX_CPUS, TIMER_HZ},
};

/// The source of an interrupt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// The periodic timer of the CPU.
    Timer,

    /// The keyboard.
    Keyboard,

    /// An interrupt that the kernel does not expect.
    Unknown,
}

impl Source {
    /// The number of sources.
    pub const COUNT: usize = 3;

    /// All the sources, in the order of their index.
    pub const ALL: [Self; Self::COUNT] = [Self::Timer, Self::Keyboard, Self::Unknown];

    /// Returns a short name of the source, to display it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Timer => "timer",
            Self::Keyboard => "keyboard",
            Self::Unknown => "unknown",
        }
    }

    /// Returns the index of the source in the counters of a CPU.
    const fn index(self) -> usize {
        self as usize
    }
}

/// The counters of one source of interrupts on one CPU.
struct Counters {
    /// The number of interrupts handled.
    count: AtomicU64,

    /// The total time spent in the handlers, in cycles.
    cycles: AtomicU64,

    /// The longest handler since the boot, in cycles.
    max: AtomicU64,

    /// The longest handler since the last call to [`take_recent_max`], in
    /// cycles.
    recent_max: AtomicU64,
}

impl Counters {
    const fn new() -> Self {
        Self {
            count: AtomicU64::new(0),
            cycles: AtomicU64::new(0),
            max: AtomicU64::new(0),
            recent_max: AtomicU64::new(0),
        }
    }
}

/// The statistics of the interrupts of a CPU.
struct CpuCounters {
    sources: [Counters; Source::COUNT],

    /// The timestamp of the previous timer tick, or 0 before the first one.
    last_tick: AtomicU64,

    /// The largest jitter of the timer since the last call to
    /// [`take_tick_jitter`], in cycles.
    jitter: AtomicU64,
}

/// The statistics of the interrupts of each CPU, indexed by CPU identifier.
static CPUS: [CpuCounters; MAX_CPUS] = [const {
    CpuCounters {
        sources: [const { Counters::new() }; Source::COUNT],
        last_tick: AtomicU64::new(0),
        jitter: AtomicU64::new(0),
    }
}; MAX_CPUS];

/// Adds `value` to a counter only written by the current CPU, without an
/// atomic read-modify-write.
fn add(counter: &AtomicU64, value: u64) {
    let sum = counter.load(Ordering::Relaxed).wrapping_add(value);
    counter.store(sum, Ordering::Relaxed);
}

/// Accounts an interrupt of the given source handled by the current CPU,
/// whose handler started and ended at the given timestamps. This must be
/// called with the interrupts disabled, by the interrupt handler.
pub fn record(source: Source, start: u64, end: u64) {
    let Some(cpu) = CPUS.get(usize::from(smp::cpu_identifier())) else {
        return;
    };
    let cycles = end.saturating_sub(start);
    let counters = &cpu.sources[source.index()];
    add(&counters.count, 1);
    add(&counters.cycles, cycles);
    counters.max.fetch_max(cycles, Ordering::Relaxed);
    counters.recent_max.fetch_max(cycles, Ordering::Relaxed);

    if source == Source::Timer {
        let previous = cpu.last_tick.swap(start, Ordering::Relaxed);
        let period = time::timestamp_frequency() / u64::from(TIMER_HZ.as_hertz());
        if previous != 0 && period != 0 {
            let jitter = start.saturating_sub(previous).abs_diff(period);
            cpu.jitter.fetch_max(jitter, Ordering::Relaxed);
        }
    }
}

/// A snapshot of the statistics of one source of interrupts on one CPU. The
/// durations are in nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Snapshot {
    /// The identifier of the CPU.
    pub cpu: u8,
    pub source: Source,

    /// The number of interrupts handled since the boot.
    pub count: u64,

    /// The total time spent in the handlers since the boot.
    pub total_ns: u64,

    /// The longest handler since the boot.
    pub max_ns: u64,
}

/// Returns the statistics of each source of interrupts on each CPU, for the
/// sources that interrupted the CPU at least once, sorted by CPU identifier.
pub fn snapshot() -> impl Iterator<Item = Snapshot> {
    CPUS.iter().enumerate().flat_map(|(cpu, counters)| {
        Source::ALL.into_iter().filter_map(move |source| {
            let counters = &counters.sources[source.index()];
            let count = counters.count.load(Ordering::Relaxed);
            (count > 0).then(|| Snapshot {
                cpu: u8::try_from(cpu).unwrap_or(u8::MAX),
                source,
                count,
                total_ns: time::cycles_to_nanos(counters.cycles.load(Ordering::Relaxed)),
                max_ns: time::cycles_to_nanos(counters.max.load(Ordering::Relaxed)),
            })
        })
    })
}

/// Returns the longest handler of the given source on the given CPU since the
/// previous call of this function, in nanoseconds, and starts a new period.
///
/// This is meant to be used by a single monitor (the debug console): two
/// readers would split the periods between them.
#[must_use]
pub fn take_recent_max(cpu: u8, source: Source) -> u64 {
    CPUS.get(usize::from(cpu)).map_or(0, |counters| {
        let cycles = counters.sources[source.index()]
            .recent_max
            .swap(0, Ordering::Relaxed);
        time::cycles_to_nanos(cycles)
    })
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
    time::cycles_to_nanos(cycles)
}
