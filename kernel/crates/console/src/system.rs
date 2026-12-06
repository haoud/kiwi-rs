//! The information about the system displayed by the console.
use alloc::{collections::VecDeque, string::String, vec::Vec};
use core::time::Duration;

use crate::format;

/// The usage of the physical memory, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct MemoryUsage {
    /// The size of the memory usable by the system.
    pub total: u64,

    /// The memory that is not free, whether it is used by the kernel or not.
    pub used: u64,

    /// The part of the used memory that is used by the kernel, including its
    /// heap.
    pub kernel: u64,
}

impl MemoryUsage {
    /// Returns the number of bytes that are not used.
    #[must_use]
    pub fn free(&self) -> u64 {
        self.total.saturating_sub(self.used)
    }

    /// Returns the ratio of used memory, in per mille.
    #[must_use]
    pub fn permille(&self) -> u32 {
        format::permille(self.used, self.total)
    }

    /// Returns the share of the memory used by the kernel, in per mille.
    #[must_use]
    pub fn kernel_permille(&self) -> u32 {
        format::permille(self.kernel, self.total)
    }
}

/// The cumulated time spent by a CPU running code and being idle since the
/// boot of the system. The unit is chosen by the system (ticks, nanoseconds,
/// cycles...) since only the ratio between the two values matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CpuTimes {
    pub id: u32,

    /// The time spent by the CPU running code.
    pub busy: u64,

    /// The time spent by the CPU waiting for something to do.
    pub idle: u64,
}

/// A source of interrupts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IrqSource {
    /// A source with a short name (e.g. `timer`).
    Named(&'static str),

    /// An interrupt line of the platform, with its number and the name of its
    /// handler, empty if it has none.
    Line { number: u32, name: String },
}

impl Default for IrqSource {
    fn default() -> Self {
        Self::Named("")
    }
}

impl IrqSource {
    /// Returns the name of the source, to display it: the name of a named
    /// source or of the handler of a line, or `-` for a line without name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Named(name) => name,
            Self::Line { name, .. } if name.is_empty() => "-",
            Self::Line { name, .. } => name,
        }
    }

    /// Returns the number of the line of the source, or `None` if it is not
    /// a line.
    #[must_use]
    pub const fn line(&self) -> Option<u32> {
        match self {
            Self::Named(_) => None,
            Self::Line { number, .. } => Some(*number),
        }
    }
}

/// The counters of one source of interrupts, cumulated since the boot of the
/// system.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct IrqCounters {
    /// The CPU that counted the interrupts, or `None` if they are counted for
    /// all the CPUs together (e.g. the interrupts of a line, which can be
    /// routed to any CPU).
    pub cpu: Option<u32>,

    /// The source of the interrupts.
    pub source: IrqSource,

    /// The number of interrupts handled.
    pub count: u64,

    /// The total time spent in the handlers of these interrupts, in
    /// nanoseconds.
    pub time_ns: u64,

    /// The longest handler since the previous sample, in nanoseconds.
    pub recent_max_ns: u64,
}

/// The usage of the kernel heap, with its counters cumulated since the boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct HeapCounters {
    /// The memory taken by the heap from the system, in bytes.
    pub size: u64,

    /// The memory currently allocated, in bytes.
    pub used: u64,

    /// The number of allocations since the boot.
    pub allocations: u64,

    /// The number of allocations freed since the boot.
    pub frees: u64,
}

/// A provider of information about the system. This is the only way for the
/// console to know what happens in the system, which allows it to run in any
/// environment able to provide this information (a kernel, a userspace
/// program using system calls...).
pub trait System {
    /// Returns the name and the version of the system.
    fn version(&self) -> &str;

    /// Returns the time elapsed since the boot of the system.
    fn uptime(&self) -> Duration;

    /// Returns the usage of the physical memory.
    fn physical_memory(&self) -> MemoryUsage;

    /// Appends the cumulated times of each online CPU to `out`.
    fn cpu_times(&self, out: &mut Vec<CpuTimes>);

    /// Returns the number of threads that currently exist in the system.
    fn thread_count(&self) -> usize;

    /// Appends the counters of each source of interrupts to `out`.
    /// The maximums are reset at each call: the system must be sampled by a
    /// single monitor. A system that does not count its interrupts appends
    /// nothing.
    fn interrupts(&self, out: &mut Vec<IrqCounters>) {
        _ = out;
    }

    /// Returns the largest jitter of the periodic timer since the previous
    /// call, in nanoseconds: the gap between the expected period of the timer
    /// and the time elapsed between two ticks. Returns `None` if the system
    /// does not measure it.
    fn timer_jitter(&self) -> Option<u64> {
        None
    }

    /// Returns the usage of the kernel heap, or `None` if the system does not
    /// have a kernel heap.
    fn heap(&self) -> Option<HeapCounters> {
        None
    }
}

/// The interrupts of one source during the last sampling period, all CPUs
/// together.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct IrqRate {
    /// The source of the interrupts.
    pub source: IrqSource,

    /// The number of interrupts per second.
    pub per_second: u64,

    /// The average duration of the handlers, in nanoseconds.
    pub average_ns: u64,

    /// The longest handler, in nanoseconds.
    pub max_ns: u64,
}

/// The activity of the kernel heap during the last sampling period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct HeapActivity {
    /// The memory taken by the heap from the system, in bytes.
    pub size: u64,

    /// The memory currently allocated, in bytes.
    pub used: u64,

    /// The number of allocations per second.
    pub allocations_per_second: u64,

    /// The number of frees per second.
    pub frees_per_second: u64,

    /// The number of allocations not freed yet.
    pub live: u64,
}

/// The load of a CPU during the last sampling period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CpuLoad {
    pub id: u32,

    /// The ratio of time spent running code, in per mille.
    pub permille: u32,
}

/// The number of samples kept in the history of the statistics.
pub const HISTORY_LENGTH: usize = 128;

/// A snapshot of the state of the system, taken by [`Monitor::refresh`].
#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub uptime: Duration,
    pub memory: MemoryUsage,
    pub threads: usize,

    /// The load of each CPU during the last sampling period, sorted by CPU
    /// identifier.
    pub cpus: Vec<CpuLoad>,

    /// The average load of the CPUs at the last samples, in per mille, from
    /// the oldest to the newest.
    pub load_history: VecDeque<u64>,

    /// The usage of the physical memory at the last samples, in per mille,
    /// from the oldest to the newest.
    pub memory_history: VecDeque<u64>,

    /// The interrupts of each source during the last sampling period, in the
    /// order given by the system. Empty if the system does not count its
    /// interrupts.
    pub interrupts: Vec<IrqRate>,

    /// The number of interrupts per second of all the sources at the last
    /// samples, from the oldest to the newest.
    pub irq_history: VecDeque<u64>,

    /// The largest jitter of the timer during the last sampling period, in
    /// nanoseconds, if the system measures it.
    pub timer_jitter_ns: Option<u64>,

    /// The activity of the kernel heap during the last sampling period, if the
    /// system has a kernel heap.
    pub heap: Option<HeapActivity>,

    /// The number of allocations per second of the kernel heap at the last
    /// samples, from the oldest to the newest.
    pub allocation_history: VecDeque<u64>,
}

impl Stats {
    /// Returns the average load of all CPUs, in per mille.
    #[must_use]
    pub fn total_load(&self) -> u32 {
        let count = u32::try_from(self.cpus.len()).unwrap_or(u32::MAX);
        if count == 0 {
            return 0;
        }
        self.cpus.iter().map(|cpu| cpu.permille).sum::<u32>() / count
    }

    /// Returns the number of interrupts per second of all the sources.
    #[must_use]
    pub fn total_interrupts(&self) -> u64 {
        self.interrupts.iter().map(|irq| irq.per_second).sum()
    }
}

/// Periodically samples the system to compute statistics that depend on time,
/// such as the load of each CPU during the last period.
#[derive(Debug, Clone, Default)]
pub struct Monitor {
    /// The times of the CPUs at the previous refresh.
    previous: Vec<CpuTimes>,

    /// The times of the CPUs at the last refresh. The load of a CPU is the
    /// ratio of busy time between the previous and the last refresh.
    current: Vec<CpuTimes>,

    /// The interrupt counters at the previous and the last refresh, like the
    /// times of the CPUs.
    previous_irqs: Vec<IrqCounters>,
    current_irqs: Vec<IrqCounters>,

    /// The counters of the heap at the last refresh.
    heap: Option<HeapCounters>,
    stats: Stats,
}

impl Monitor {
    /// Creates a new monitor. The CPU loads of the first refresh are averaged
    /// since the boot of the system.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the statistics computed during the last refresh.
    #[must_use]
    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// Samples the system and updates the statistics.
    pub fn refresh(&mut self, system: &dyn System) {
        // Reuse the vector of the times sampled two refreshes ago for the new
        // sample, to avoid allocating a new vector at each refresh.
        core::mem::swap(&mut self.previous, &mut self.current);
        self.current.clear();
        system.cpu_times(&mut self.current);

        // Compute the load of each CPU from the time it consumed since the
        // previous refresh. A CPU that was not sampled before (e.g. the first
        // refresh) is compared with zero, so its load is averaged since boot.
        self.stats.cpus.clear();
        for now in &self.current {
            let before = self
                .previous
                .iter()
                .find(|cpu| cpu.id == now.id)
                .copied()
                .unwrap_or(CpuTimes {
                    id: now.id,
                    busy: 0,
                    idle: 0,
                });
            let busy = now.busy.saturating_sub(before.busy);
            let idle = now.idle.saturating_sub(before.idle);
            self.stats.cpus.push(CpuLoad {
                id: now.id,
                permille: format::permille(busy, busy + idle),
            });
        }

        let elapsed = system.uptime().saturating_sub(self.stats.uptime);
        self.refresh_interrupts(system, elapsed);
        self.refresh_heap(system, elapsed);

        self.stats.uptime = system.uptime();
        self.stats.memory = system.physical_memory();
        self.stats.threads = system.thread_count();

        let (load, memory) = (self.stats.total_load(), self.stats.memory.permille());
        push_sample(&mut self.stats.load_history, u64::from(load));
        push_sample(&mut self.stats.memory_history, u64::from(memory));
    }

    /// Computes the rate and the durations of the interrupts of each source
    /// from the counters sampled since the previous refresh, `elapsed` ago.
    fn refresh_interrupts(&mut self, system: &dyn System, elapsed: Duration) {
        core::mem::swap(&mut self.previous_irqs, &mut self.current_irqs);
        self.current_irqs.clear();
        system.interrupts(&mut self.current_irqs);
        self.stats.timer_jitter_ns = system.timer_jitter();

        // Sum the counters of all the CPUs for each source, keeping the
        // sources in the order of their first appearance.
        self.stats.interrupts.clear();
        for now in &self.current_irqs {
            let (count_before, time_before) = self
                .previous_irqs
                .iter()
                .find(|irq| irq.cpu == now.cpu && irq.source == now.source)
                .map_or((0, 0), |irq| (irq.count, irq.time_ns));
            let count = now.count.saturating_sub(count_before);
            let time = now.time_ns.saturating_sub(time_before);

            let index = self
                .stats
                .interrupts
                .iter()
                .position(|rate| rate.source == now.source)
                .unwrap_or_else(|| {
                    self.stats.interrupts.push(IrqRate {
                        source: now.source.clone(),
                        ..IrqRate::default()
                    });
                    self.stats.interrupts.len() - 1
                });
            let rate = &mut self.stats.interrupts[index];
            // The count and the total time are accumulated in the fields of
            // the rate, and converted below.
            rate.per_second += count;
            rate.average_ns += time;
            rate.max_ns = rate.max_ns.max(now.recent_max_ns);
        }
        for rate in &mut self.stats.interrupts {
            let count = rate.per_second;
            rate.average_ns = rate.average_ns.checked_div(count).unwrap_or(0);
            rate.per_second = per_second(count, elapsed);
        }

        if !self.current_irqs.is_empty() {
            let total = self.stats.total_interrupts();
            push_sample(&mut self.stats.irq_history, total);
        }
    }

    /// Computes the activity of the heap from its counters sampled since the
    /// previous refresh, `elapsed` ago.
    fn refresh_heap(&mut self, system: &dyn System, elapsed: Duration) {
        let Some(now) = system.heap() else {
            self.stats.heap = None;
            return;
        };
        let before = self.heap.replace(now).unwrap_or_default();
        let allocations = now.allocations.saturating_sub(before.allocations);
        let frees = now.frees.saturating_sub(before.frees);
        let activity = HeapActivity {
            size: now.size,
            used: now.used,
            allocations_per_second: per_second(allocations, elapsed),
            frees_per_second: per_second(frees, elapsed),
            live: now.allocations.saturating_sub(now.frees),
        };
        self.stats.heap = Some(activity);
        push_sample(
            &mut self.stats.allocation_history,
            activity.allocations_per_second,
        );
    }
}

/// Returns the rate per second of `count` events that occurred during
/// `elapsed`, or `count` itself if no time elapsed (the first sample).
fn per_second(count: u64, elapsed: Duration) -> u64 {
    let nanos = elapsed.as_nanos();
    if nanos == 0 {
        return count;
    }
    u64::try_from(u128::from(count) * 1_000_000_000 / nanos).unwrap_or(u64::MAX)
}

/// Appends a sample to a history, forgetting the oldest sample if the history
/// is full.
fn push_sample(history: &mut VecDeque<u64>, sample: u64) {
    if history.len() == HISTORY_LENGTH {
        history.pop_front();
    }
    history.push_back(sample);
}

/// Tests of the memory statistics. The shares are in per mille of the usable
/// memory.
#[cfg(test)]
mod tests {
    use super::MemoryUsage;

    #[test]
    fn shares_are_relative_to_the_total() {
        let usage = MemoryUsage {
            total: 1000,
            used: 500,
            kernel: 125,
        };
        assert_eq!(usage.permille(), 500);
        assert_eq!(usage.kernel_permille(), 125);
        assert_eq!(usage.free(), 500);
    }

    #[test]
    fn shares_of_an_empty_memory_are_zero() {
        let usage = MemoryUsage::default();
        assert_eq!(usage.permille(), 0);
        assert_eq!(usage.kernel_permille(), 0);
    }

    #[test]
    fn the_kernel_never_uses_more_than_the_used_memory() {
        // The statistics are sampled while the memory changes.
        let usage = MemoryUsage {
            total: 1000,
            used: 100,
            kernel: 100,
        };
        assert!(usage.kernel_permille() <= usage.permille());
    }
}

/// Tests of the rates computed by the monitor from the counters of the
/// system.
///
/// Expected behaviors: the interrupts of a source are summed over all the
/// CPUs, their rate is computed from the time elapsed between two refreshes,
/// the average duration is the time spent in the handlers divided by their
/// number during the period, and the longest handler is the largest of the
/// CPUs. The heap rates are computed in the same way, and a system without
/// these counters gives empty statistics.
#[cfg(test)]
mod monitor_tests {
    use alloc::{string::String, vec::Vec};
    use core::{cell::RefCell, time::Duration};

    use super::{CpuTimes, HeapCounters, IrqCounters, IrqSource, MemoryUsage, Monitor, System};

    /// The timer, counted by each CPU.
    const TIMER: IrqSource = IrqSource::Named("timer");

    /// The line of the keyboard, counted for all the CPUs together.
    fn keyboard_line() -> IrqSource {
        IrqSource::Line {
            number: 1,
            name: "ps2-keyboard".into(),
        }
    }

    /// A system whose counters are set by the tests.
    #[derive(Default)]
    struct FakeSystem {
        uptime: Duration,
        irqs: Vec<IrqCounters>,
        heap: Option<HeapCounters>,
    }

    impl System for RefCell<FakeSystem> {
        fn version(&self) -> &'static str {
            "fake"
        }
        fn uptime(&self) -> Duration {
            self.borrow().uptime
        }
        fn physical_memory(&self) -> MemoryUsage {
            MemoryUsage::default()
        }
        fn cpu_times(&self, _: &mut Vec<CpuTimes>) {}
        fn thread_count(&self) -> usize {
            0
        }
        fn interrupts(&self, out: &mut Vec<IrqCounters>) {
            out.extend_from_slice(&self.borrow().irqs);
        }
        fn heap(&self) -> Option<HeapCounters> {
            self.borrow().heap
        }
    }

    fn irq(cpu: Option<u32>, source: IrqSource, count: u64, time_ns: u64, max: u64) -> IrqCounters {
        IrqCounters {
            cpu,
            source,
            count,
            time_ns,
            recent_max_ns: max,
        }
    }

    #[test]
    fn interrupts_are_summed_over_the_cpus() {
        let system = RefCell::new(FakeSystem::default());
        let mut monitor = Monitor::new();
        system.borrow_mut().uptime = Duration::from_secs(10);
        system.borrow_mut().irqs = alloc::vec![
            irq(Some(0), TIMER, 10_000, 0, 0),
            irq(Some(1), TIMER, 10_000, 0, 0),
            irq(None, keyboard_line(), 5, 0, 0),
        ];
        monitor.refresh(&system);

        // Half a second later: 500 ticks on each CPU and 2 key presses.
        system.borrow_mut().uptime = Duration::from_millis(10_500);
        system.borrow_mut().irqs = alloc::vec![
            irq(Some(0), TIMER, 10_500, 1_000_000, 3_000),
            irq(Some(1), TIMER, 10_500, 2_000_000, 9_000),
            irq(None, keyboard_line(), 7, 40_000, 25_000),
        ];
        monitor.refresh(&system);

        let stats = monitor.stats();
        assert_eq!(stats.interrupts.len(), 2);
        let timer = &stats.interrupts[0];
        assert_eq!(timer.source, TIMER);
        assert_eq!(timer.per_second, 2_000);
        assert_eq!(timer.average_ns, 3_000_000 / 1_000);
        assert_eq!(timer.max_ns, 9_000);
        let keyboard = &stats.interrupts[1];
        assert_eq!(keyboard.source, keyboard_line());
        assert_eq!(keyboard.per_second, 4);
        assert_eq!(keyboard.average_ns, 20_000);
        assert_eq!(stats.total_interrupts(), 2_004);
        assert_eq!(stats.irq_history.back(), Some(&2_004));
    }

    #[test]
    fn a_quiet_source_has_no_duration() {
        let system = RefCell::new(FakeSystem::default());
        let mut monitor = Monitor::new();
        system.borrow_mut().uptime = Duration::from_secs(1);
        system.borrow_mut().irqs = alloc::vec![irq(None, keyboard_line(), 3, 300, 0)];
        monitor.refresh(&system);
        system.borrow_mut().uptime = Duration::from_secs(2);
        monitor.refresh(&system);

        let keyboard = &monitor.stats().interrupts[0];
        assert_eq!(keyboard.per_second, 0);
        assert_eq!(keyboard.average_ns, 0);
    }

    #[test]
    fn sources_have_a_name_and_maybe_a_line() {
        assert_eq!((TIMER.name(), TIMER.line()), ("timer", None));
        let keyboard = keyboard_line();
        assert_eq!(
            (keyboard.name(), keyboard.line()),
            ("ps2-keyboard", Some(1))
        );
        let unnamed = IrqSource::Line {
            number: 7,
            name: String::new(),
        };
        assert_eq!((unnamed.name(), unnamed.line()), ("-", Some(7)));
    }

    #[test]
    fn heap_rates_are_computed_between_two_refreshes() {
        let system = RefCell::new(FakeSystem::default());
        let mut monitor = Monitor::new();
        let counters = |allocations, frees| HeapCounters {
            size: 4096,
            used: 1024,
            allocations,
            frees,
        };
        system.borrow_mut().uptime = Duration::from_secs(1);
        system.borrow_mut().heap = Some(counters(1_000, 900));
        monitor.refresh(&system);
        system.borrow_mut().uptime = Duration::from_millis(1_250);
        system.borrow_mut().heap = Some(counters(1_500, 1_300));
        monitor.refresh(&system);

        let heap = monitor.stats().heap.unwrap();
        assert_eq!(heap.allocations_per_second, 2_000);
        assert_eq!(heap.frees_per_second, 1_600);
        assert_eq!(heap.live, 200);
        assert_eq!((heap.size, heap.used), (4096, 1024));
    }

    #[test]
    fn a_system_without_counters_has_empty_statistics() {
        let system = RefCell::new(FakeSystem::default());
        let mut monitor = Monitor::new();
        monitor.refresh(&system);
        monitor.refresh(&system);
        let stats = monitor.stats();
        assert!(stats.interrupts.is_empty() && stats.irq_history.is_empty());
        assert!(stats.heap.is_none() && stats.timer_jitter_ns.is_none());
    }
}
