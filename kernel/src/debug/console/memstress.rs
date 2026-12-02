//! The `memstress` command: threads that allocate and free random blocks of
//! the kernel heap for a while, filling each block with a pattern and checking
//! it before freeing the block, to detect corruptions of the heap (two blocks
//! overlapping, a block modified while it is free...) and memory leaks.
use core::{alloc::Layout, fmt::Write, ptr::NonNull};

use alloc::{format, vec::Vec};
use console::{
    command::{self, Context, Error},
    format::{Bytes, Count},
    theme,
};

use crate::{
    arch,
    library::lock::spin::Spinlock,
    mm::heap,
    scheduler,
    time::{duration::Duration, instant::Instant},
};

/// The maximum number of threads of a run.
const MAX_THREADS: usize = 64;

/// The maximum duration of a run, in seconds.
const MAX_SECONDS: u64 = 300;

/// The maximum size of a block, in bytes. Blocks larger than the largest size
/// class of the heap are served by the buddy allocator, so both paths are
/// tested with the default size.
const MAX_BLOCK_SIZE: usize = 1024 * 1024;

/// The default maximum size of a block, in bytes.
const DEFAULT_BLOCK_SIZE: usize = 8192;

/// The number of blocks each thread keeps allocated at most.
const SLOTS: usize = 128;

/// The number of operations between two reads of the clock.
const BATCH: usize = 64;

/// The results of the current or the last run.
#[derive(Debug, Clone, Copy, Default)]
struct Report {
    /// The number of threads still running.
    running: usize,

    /// The number of threads of the run.
    threads: usize,
    seconds: u64,
    max_size: usize,

    /// The number of blocks allocated and freed.
    allocations: u64,
    frees: u64,

    /// The number of bytes allocated.
    bytes: u64,

    /// The number of allocations that failed because the heap was out of
    /// memory.
    failures: u64,

    /// The number of blocks whose pattern was modified while they were
    /// allocated, and the address of the first one.
    corruptions: u64,
    first_corruption: Option<usize>,

    /// The memory allocated in the heap before the run and after it.
    used_before: usize,
    used_after: usize,
}

/// The results of the current or the last run, or `None` before the first.
static REPORT: Spinlock<Option<Report>> = Spinlock::new(None);

/// The results of a thread, merged into [`REPORT`] when it ends.
#[derive(Debug, Clone, Copy, Default)]
struct ThreadReport {
    allocations: u64,
    frees: u64,
    bytes: u64,
    failures: u64,
    corruptions: u64,
    first_corruption: Option<usize>,
}

/// A fast pseudo-random number generator (xorshift64*), good enough to vary
/// the sizes and the order of the allocations.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Returns a number in `0..bound`, with `bound` not zero.
    fn below(&mut self, bound: usize) -> usize {
        // The remainder is lower than `bound`, so it fits in a `usize`.
        #[allow(clippy::cast_possible_truncation)]
        let value = (self.next() % bound as u64) as usize;
        value
    }
}

/// A block allocated by a thread, with the seed of its pattern.
struct Block {
    ptr: NonNull<u8>,
    layout: Layout,
    seed: u8,
}

impl Block {
    /// Returns the expected byte at the given offset of the block.
    fn pattern(&self, offset: usize) -> u8 {
        // Only the low bits of the offset matter for the pattern.
        #[allow(clippy::cast_possible_truncation)]
        let offset = offset as u8;
        self.seed.wrapping_add(offset.wrapping_mul(31))
    }

    /// Allocates a block with the given layout and fills it with its pattern.
    /// Returns `None` if the heap is out of memory.
    fn allocate(layout: Layout, seed: u8) -> Option<Self> {
        // SAFETY: The layout has a non-zero size.
        let ptr = NonNull::new(unsafe { alloc::alloc::alloc(layout) })?;
        let block = Self { ptr, layout, seed };
        for offset in 0..layout.size() {
            // SAFETY: The block has just been allocated with this size.
            unsafe { ptr.add(offset).write_volatile(block.pattern(offset)) };
        }
        Some(block)
    }

    /// Checks the pattern of the block and frees it. Returns false if the
    /// pattern was modified.
    fn check_and_free(self) -> bool {
        let intact = (0..self.layout.size()).all(|offset| {
            // SAFETY: The block is allocated with this size until it is freed
            // below.
            unsafe { self.ptr.add(offset).read_volatile() == self.pattern(offset) }
        });
        // SAFETY: The block was allocated with this layout, and is no longer
        // used.
        unsafe { alloc::alloc::dealloc(self.ptr.as_ptr(), self.layout) };
        intact
    }
}

/// Starts a run, or displays the results of the current or the last run.
pub fn memstress(ctx: &mut Context<'_>, args: &[&str]) -> Result<(), Error> {
    let (seconds, threads, max_size) = match args {
        ["status"] => {
            status(ctx);
            return Ok(());
        }
        [] => (5, 4, DEFAULT_BLOCK_SIZE),
        [seconds] => (command::parse(seconds)?, 4, DEFAULT_BLOCK_SIZE),
        [seconds, threads] => (
            command::parse(seconds)?,
            command::parse(threads)?,
            DEFAULT_BLOCK_SIZE,
        ),
        [seconds, threads, size] => (
            command::parse(seconds)?,
            command::parse(threads)?,
            command::parse(size)?,
        ),
        _ => return Err(Error::Usage),
    };
    if !(1..=MAX_SECONDS).contains(&seconds) {
        return Err(Error::Failed(format!(
            "The duration must be between 1 and {MAX_SECONDS} seconds"
        )));
    }
    if !(1..=MAX_THREADS).contains(&threads) {
        return Err(Error::Failed(format!(
            "The number of threads must be between 1 and {MAX_THREADS}"
        )));
    }
    if !(1..=MAX_BLOCK_SIZE).contains(&max_size) {
        return Err(Error::Failed(format!(
            "The size of the blocks must be between 1 and {MAX_BLOCK_SIZE} bytes"
        )));
    }

    {
        let mut report = REPORT.lock();
        if report.is_some_and(|report| report.running > 0) {
            return Err(Error::Failed(
                "A run is already in progress: see `memstress status`".into(),
            ));
        }
        *report = Some(Report {
            running: threads,
            threads,
            seconds,
            max_size,
            used_before: heap::statistics().used,
            ..Report::default()
        });
    }

    let deadline = Instant::now() + Duration::from_secs(seconds);
    for index in 0..threads {
        let seed = arch::time::timestamp() ^ (index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        scheduler::spawn(move || {
            let result = run(deadline, max_size, seed);
            finish(&result);
        });
    }
    _ = writeln!(
        ctx.out,
        "Started {threads} thread(s) for {seconds} second(s), with blocks of 1 to {max_size} \
         bytes. Type `memstress status` to see the results."
    );
    Ok(())
}

/// Allocates and frees random blocks until the deadline, then frees all the
/// blocks left.
fn run(deadline: Instant, max_size: usize, seed: u64) -> ThreadReport {
    let mut rng = Rng::new(seed);
    let mut report = ThreadReport::default();
    let mut slots: Vec<Option<Block>> = (0..SLOTS).map(|_| None).collect();

    let check = |block: Block, report: &mut ThreadReport| {
        let address = block.ptr.addr().get();
        report.frees += 1;
        if !block.check_and_free() {
            report.corruptions += 1;
            report.first_corruption.get_or_insert(address);
            log::error!("memstress: the block at {address:#x} was corrupted");
        }
    };

    while Instant::now() < deadline {
        for _ in 0..BATCH {
            let slot = &mut slots[rng.below(SLOTS)];
            if let Some(block) = slot.take() {
                check(block, &mut report);
                continue;
            }

            let size = 1 + rng.below(max_size);
            let align = 1 << rng.below(5);
            let Ok(layout) = Layout::from_size_align(size, align) else {
                continue;
            };
            // Only the low bits of the random number are used as the seed.
            #[allow(clippy::cast_possible_truncation)]
            let pattern = rng.next() as u8;
            match Block::allocate(layout, pattern) {
                Some(block) => {
                    report.allocations += 1;
                    report.bytes += size as u64;
                    *slot = Some(block);
                }
                None => report.failures += 1,
            }
        }
    }

    for block in slots.into_iter().flatten() {
        check(block, &mut report);
    }
    report
}

/// Merges the results of a thread into the report of the run. The last thread
/// to end measures the memory left allocated in the heap and logs the results.
fn finish(result: &ThreadReport) {
    let mut guard = REPORT.lock();
    let Some(report) = guard.as_mut() else {
        return;
    };
    report.allocations += result.allocations;
    report.frees += result.frees;
    report.bytes += result.bytes;
    report.failures += result.failures;
    report.corruptions += result.corruptions;
    if report.first_corruption.is_none() {
        report.first_corruption = result.first_corruption;
    }
    report.running -= 1;
    if report.running == 0 {
        report.used_after = heap::statistics().used;
        log::info!(
            "memstress: {} allocation(s), {} corruption(s), {} failure(s)",
            report.allocations,
            report.corruptions,
            report.failures
        );
    }
}

/// Displays the results of the current or the last run.
fn status(ctx: &mut Context<'_>) {
    let Some(report) = *REPORT.lock() else {
        _ = writeln!(
            ctx.out,
            "No run yet: type `memstress [seconds]` to start one."
        );
        return;
    };

    if report.running > 0 {
        ctx.out.write_colored(
            theme::WARNING,
            format_args!(
                "Running: {} of {} thread(s) not finished yet\n",
                report.running, report.threads
            ),
        );
    } else {
        _ = writeln!(
            ctx.out,
            "Last run: {} thread(s) for {} second(s), blocks of 1 to {} bytes",
            report.threads, report.seconds, report.max_size
        );
    }
    _ = writeln!(
        ctx.out,
        "{} allocation(s) ({}), {} free(s) of finished threads",
        Count(report.allocations),
        Bytes(report.bytes),
        Count(report.frees)
    );

    if report.failures > 0 {
        ctx.out.write_colored(
            theme::WARNING,
            format_args!("{} allocation(s) failed: out of memory\n", report.failures),
        );
    }
    if let Some(address) = report.first_corruption {
        ctx.out.write_colored(
            theme::ERROR,
            format_args!(
                "{} corrupted block(s), the first one at {address:#x}\n",
                report.corruptions
            ),
        );
    } else if report.running == 0 {
        ctx.out
            .write_colored(theme::SUCCESS, format_args!("No corruption detected\n"));
    }

    if report.running == 0 {
        // The other users of the heap keep allocating during the run, so a
        // small difference is expected: only a large one hints at a leak.
        let difference = report.used_after.cast_signed() - report.used_before.cast_signed();
        _ = writeln!(
            ctx.out,
            "Heap allocated before the run: {}, after: {} ({difference:+} bytes)",
            Bytes(report.used_before as u64),
            Bytes(report.used_after as u64)
        );
    }
}
