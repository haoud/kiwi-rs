//! The kernel heap, through the standard allocation API only.
//!
//! The expectations come from the contract of `core::alloc::GlobalAlloc` (an
//! allocation is aligned, exclusive, keeps its content until it is freed, and
//! a null pointer reports a failure) and from what a kernel needs from its
//! heap: freed memory is reused, from any CPU and in interrupt handlers.
//! They do not depend on how the heap is implemented.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(kernel::test::runner)]
#![reexport_test_harness_main = "test_main"]
// The tests panic when they fail: there is nothing to document.
#![allow(clippy::missing_panics_doc)]

extern crate alloc;

use alloc::{
    alloc::{alloc, alloc_zeroed, dealloc, realloc},
    boxed::Box,
    sync::Arc,
    vec,
    vec::Vec,
};
use core::{
    alloc::Layout,
    hint::black_box,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use kernel::{
    arch::{addr::PAGE_SIZE, irq, smp},
    library::lock::spin::Spinlock,
    mm::{heap, page},
    scheduler,
    test::{ktest, wait},
    time::{duration::Duration, timer},
};

kernel::test_harness!();

const TIMEOUT: Duration = Duration::from_secs(20);

/// A block allocated directly with the allocation API, freed when dropped.
struct Block {
    pointer: *mut u8,
    layout: Layout,
}

// SAFETY: The block owns the memory it points to.
unsafe impl Send for Block {}

impl Block {
    fn try_new(size: usize, align: usize) -> Option<Self> {
        let layout = Layout::from_size_align(size, align).unwrap();
        // SAFETY: The layout has a non-zero size.
        let pointer = black_box(unsafe { alloc(layout) });
        (!pointer.is_null()).then(|| Self { pointer, layout })
    }

    fn new(size: usize, align: usize) -> Self {
        Self::try_new(size, align).expect("Out of memory")
    }

    /// The byte expected at an offset of a block filled with a seed.
    fn byte(seed: usize, offset: usize) -> u8 {
        u8::try_from((seed.wrapping_mul(31) + offset.wrapping_mul(7)) % 251).unwrap()
    }

    fn fill(&mut self, seed: usize) {
        for i in 0..self.layout.size() {
            // SAFETY: The offset is inside the block.
            unsafe { self.pointer.add(i).write_volatile(Self::byte(seed, i)) };
        }
    }

    fn check(&self, seed: usize, len: usize) {
        for i in 0..len {
            // SAFETY: The offset is inside the block.
            let byte = unsafe { self.pointer.add(i).read_volatile() };
            assert_eq!(byte, Self::byte(seed, i), "Block corrupted at offset {i}");
        }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: The block was allocated with this layout.
        unsafe { dealloc(self.pointer, self.layout) };
    }
}

/// The size of the physical memory, an upper bound of any heap statistic.
fn physical_memory() -> usize {
    page::metadata().statistics().total.to_bytes()
}

/// A simple pseudo-random generator.
fn random(seed: &mut u64) -> usize {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    usize::try_from(*seed >> 1).unwrap()
}

/// Runs `f` on a thread per CPU, and waits for all of them.
fn on_all_cpus(f: impl Fn(usize) + Send + Sync + 'static) {
    let f = Arc::new(f);
    let done = Arc::new(AtomicUsize::new(0));
    let threads = smp::cpu_count();
    for thread in 0..threads {
        let (f, done) = (Arc::clone(&f), Arc::clone(&done));
        scheduler::spawn(move || {
            f(thread);
            done.fetch_add(1, Ordering::SeqCst);
        });
    }
    assert!(
        wait::until(TIMEOUT, || done.load(Ordering::SeqCst) == threads),
        "The threads did not finish in time"
    );
}

#[ktest]
fn every_size_and_alignment_is_honoured() {
    let mut blocks = Vec::new();
    for shift in 0..=14 {
        for size in [
            1, 7, 8, 15, 16, 17, 63, 100, 1000, 2047, 2048, 2049, 4095, 4096, 4097, 9000,
        ] {
            let mut block = Block::new(size, 1 << shift);
            assert_eq!(
                block.pointer.addr() % (1 << shift),
                0,
                "{size} bytes not aligned on {}",
                1 << shift
            );
            block.fill(blocks.len());
            blocks.push(block);
        }
    }
    for (seed, block) in blocks.iter().enumerate() {
        block.check(seed, block.layout.size());
    }
}

#[ktest]
fn allocations_never_overlap() {
    let mut blocks: Vec<Block> = (1..3000usize)
        .step_by(13)
        .map(|size| Block::new(size, 1))
        .collect();
    blocks.sort_by_key(|block| block.pointer.addr());
    for pair in blocks.windows(2) {
        assert!(pair[0].pointer.addr() + pair[0].layout.size() <= pair[1].pointer.addr());
    }
}

#[ktest]
fn zeroed_allocations_are_zeroed_even_when_memory_is_reused() {
    for size in [1, 16, 100, 2048, 2049, 5000, 70_000] {
        for _ in 0..40 {
            let mut dirty = Block::new(size, 8);
            dirty.fill(3);
        }
        let layout = Layout::from_size_align(size, 8).unwrap();
        for _ in 0..40 {
            // SAFETY: The layout has a non-zero size.
            let pointer = unsafe { alloc_zeroed(layout) };
            assert!(!pointer.is_null());
            let mut block = Block { pointer, layout };
            for i in 0..size {
                // SAFETY: The offset is inside the block.
                assert_eq!(unsafe { block.pointer.add(i).read_volatile() }, 0);
            }
            block.fill(5);
        }
    }
}

#[ktest]
fn realloc_keeps_the_content_and_the_alignment() {
    let sizes = [
        1, 16, 17, 40, 64, 500, 2048, 2049, 4096, 4097, 30_000, 3000, 100, 8, 1,
    ];
    for align in [1, 8, 64, PAGE_SIZE] {
        let mut block = Block::new(24, align);
        block.fill(24);
        for size in sizes {
            let (old, seed) = (block.layout.size(), block.layout.size());
            // SAFETY: The block was allocated with this layout, and the new
            // size is neither zero nor too large.
            let pointer = unsafe { realloc(block.pointer, block.layout, size) };
            assert!(!pointer.is_null());
            assert_eq!(pointer.addr() % align, 0);
            block.pointer = pointer;
            block.layout = Layout::from_size_align(size, align).unwrap();
            block.check(seed, old.min(size));
            block.fill(size);
        }
    }
}

#[ktest]
fn failed_realloc_keeps_the_original_block() {
    for size in [32, 2048, 10_000] {
        let mut block = Block::new(size, 8);
        block.fill(9);
        // SAFETY: The block was allocated with this layout, and the new size
        // does not overflow `isize`.
        let pointer = black_box(unsafe { realloc(block.pointer, block.layout, 1 << 40) });
        assert!(pointer.is_null(), "1 TiB were allocated");
        block.check(9, size);
    }
}

#[ktest]
fn impossible_allocations_return_null() {
    let max = usize::try_from(isize::MAX).unwrap();
    for (size, align) in [
        (max, 1),
        (max - 4095, 4096),
        (1 << 40, 8),
        (8, 1 << 40),
        (1 << 46, 1 << 30),
    ] {
        assert!(
            Block::try_new(size, align).is_none(),
            "{size} bytes aligned on {align} were allocated"
        );
    }
}

#[ktest]
fn large_freed_memory_is_reused() {
    let total = 4 * physical_memory();
    let size = 4 << 20;
    for _ in 0..total / size {
        drop(Block::new(size, 8));
    }
}

// TODO: This test is not predictable, since the other CPUs may use the memory
// meanwhile: see `kernel::test`.
#[ktest]
fn small_freed_memory_is_reused() {
    // Allocate much more than the physical memory in total, but little at once.
    let mut after_first = 0;
    for round in 0..300 {
        let blocks: Vec<Block> = (0..1000).map(|i| Block::new(1 + i * 2, 8)).collect();
        drop(blocks);
        if round == 0 {
            after_first = heap::statistics().size;
        }
    }
    let after = heap::statistics().size;
    assert!(
        after <= after_first + (2 << 20),
        "The heap keeps growing: {after_first} bytes after a round, {after} after 300"
    );
}

#[ktest]
fn memory_freed_on_another_cpu_is_reused() {
    // A thread allocates, another frees: much more than the physical memory
    // goes from one to the other.
    const SIZE: usize = 1024;
    let queue: Arc<Spinlock<Vec<Block>>> = Arc::new(Spinlock::new(Vec::with_capacity(512)));
    let finished = Arc::new(AtomicBool::new(false));
    let consumed = Arc::new(AtomicUsize::new(0));
    let count = 2 * physical_memory() / SIZE;
    {
        let (queue, finished) = (Arc::clone(&queue), Arc::clone(&finished));
        scheduler::spawn(move || {
            let mut sent = 0;
            while sent < count {
                let block = Block::new(SIZE, 8);
                let mut pending = Some(block);
                while let Some(block) = pending.take() {
                    let mut queue = queue.lock();
                    if queue.len() < 512 {
                        queue.push(block);
                    } else {
                        pending = Some(block);
                    }
                }
                sent += 1;
            }
            finished.store(true, Ordering::SeqCst);
        });
    }
    {
        let (queue, consumed) = (Arc::clone(&queue), Arc::clone(&consumed));
        scheduler::spawn(move || {
            while consumed.load(Ordering::SeqCst) < count {
                let block = queue.lock().pop();
                if block.is_some() {
                    consumed.fetch_add(1, Ordering::SeqCst);
                }
            }
        });
    }
    assert!(
        wait::until(Duration::from_secs(40), || consumed.load(Ordering::SeqCst)
            == count),
        "{} blocks out of {count} went through",
        consumed.load(Ordering::SeqCst)
    );
    assert!(finished.load(Ordering::SeqCst));
}

// TODO: This test is not predictable, since the other CPUs may use the memory
// meanwhile: see `kernel::test`.
#[ktest]
fn statistics_follow_the_allocations() {
    let before = heap::statistics();
    let mut requested = 0;
    let blocks: Vec<Block> = (0..500)
        .map(|i| {
            requested += 1 + i * 10;
            Block::new(1 + i * 10, 8)
        })
        .collect();
    let during = heap::statistics();
    assert!(
        during.used >= before.used + requested,
        "{requested} bytes allocated, but the usage went from {} to {}",
        before.used,
        during.used
    );
    assert!(during.used <= during.size, "More memory used than held");
    drop(blocks);
    // The rest of the kernel may allocate a little meanwhile.
    let after = heap::statistics();
    assert!(
        after.used <= before.used + (64 << 10),
        "The usage went from {} to {} once everything is freed",
        before.used,
        after.used
    );
}

#[ktest]
fn statistics_stay_plausible_while_the_cpus_allocate() {
    // The statistics are a snapshot, but a snapshot is never larger than the
    // physical memory.
    static STOP: AtomicBool = AtomicBool::new(false);
    static RUNNING: AtomicUsize = AtomicUsize::new(0);
    static SHARED: Spinlock<Vec<Block>> = Spinlock::new(Vec::new());
    SHARED.lock().reserve(256);
    let threads = smp::cpu_count().max(2) - 1;
    for thread in 0..threads {
        RUNNING.fetch_add(1, Ordering::SeqCst);
        scheduler::spawn(move || {
            let mut seed = 0x1234_5678 + thread as u64;
            while !STOP.load(Ordering::SeqCst) {
                // Free objects allocated by the other CPUs.
                let block = Block::new(1 + random(&mut seed) % 2048, 8);
                let old = {
                    let mut shared = SHARED.lock();
                    let old = if shared.len() >= 128 {
                        shared.pop()
                    } else {
                        None
                    };
                    shared.push(block);
                    old
                };
                drop(old);
            }
            RUNNING.fetch_sub(1, Ordering::SeqCst);
        });
    }
    let limit = physical_memory();
    let mut worst = 0;
    wait::until(Duration::from_secs(3), || {
        worst = worst.max(heap::statistics().used);
        false
    });
    STOP.store(true, Ordering::SeqCst);
    assert!(wait::until(TIMEOUT, || RUNNING.load(Ordering::SeqCst) == 0));
    SHARED.lock().clear();
    assert!(
        worst <= limit,
        "{worst} bytes used, with {limit} bytes of physical memory"
    );
}

#[ktest]
fn concurrent_allocations_are_exclusive() {
    on_all_cpus(|thread| {
        let mut seed = 0xABCD_EF01 + ((thread as u64) << 32);
        let mut blocks: Vec<(usize, Block)> = Vec::new();
        for step in 0..4000 {
            let size = match random(&mut seed) % 10 {
                0 => 1 + random(&mut seed) % 20_000,
                _ => 1 + random(&mut seed) % 600,
            };
            let mut block = Block::new(size, 1 << (random(&mut seed) % 7));
            let id = thread * 100_000 + step;
            block.fill(id);
            blocks.push((id, block));
            if blocks.len() > 100 {
                let (id, block) = blocks.swap_remove(random(&mut seed) % 100);
                block.check(id, block.layout.size());
            }
        }
        for (id, block) in &blocks {
            block.check(*id, block.layout.size());
        }
    });
}

#[ktest]
fn interrupt_handlers_can_allocate() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    static KEPT: Spinlock<Vec<Box<[u8]>>> = Spinlock::new(Vec::new());
    KEPT.lock().reserve(64);
    for delay in 1..=200 {
        timer::schedule_in(Duration::from_millis(delay), |_| {
            let block = vec![0xC3u8; 1 + CALLS.load(Ordering::SeqCst) % 300].into_boxed_slice();
            let mut kept = KEPT.lock();
            let old = if kept.len() >= 32 {
                Some(kept.swap_remove(0))
            } else {
                None
            };
            kept.push(block);
            drop(kept);
            if let Some(old) = old {
                assert!(old.iter().all(|&b| b == 0xC3), "Block corrupted");
            }
            CALLS.fetch_add(1, Ordering::SeqCst);
        })
        .ignore();
    }
    // Meanwhile, allocate in threads on every CPU, interrupted by the timer.
    on_all_cpus(|thread| {
        let mut seed = 99 + thread as u64;
        while CALLS.load(Ordering::SeqCst) < 200 {
            let mut blocks: Vec<Block> = (0..40)
                .map(|_| Block::new(1 + random(&mut seed) % 300, 8))
                .collect();
            for (i, block) in blocks.iter_mut().enumerate() {
                block.fill(i);
            }
            for (i, block) in blocks.iter().enumerate() {
                block.check(i, block.layout.size());
            }
        }
    });
    KEPT.lock().clear();
}

#[ktest]
fn allocating_keeps_the_interrupt_state() {
    for size in [32, 2048, 8192] {
        drop(Block::new(size, 8));
        assert_eq!(irq::enabled(), irq::State::Enabled);
        irq::without(|| {
            drop(Block::new(size, 8));
            assert_eq!(irq::enabled(), irq::State::Disabled);
        });
        assert_eq!(irq::enabled(), irq::State::Enabled);
    }
}

// TODO: This test is not predictable, since the other CPUs may use the memory
// meanwhile: see `kernel::test`.
#[ktest]
fn terminated_threads_give_back_their_memory() {
    let spawn = |count: usize| {
        let done = Arc::new(AtomicUsize::new(0));
        for _ in 0..count {
            let done = Arc::clone(&done);
            scheduler::spawn(move || {
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        assert!(wait::until(TIMEOUT, || done.load(Ordering::SeqCst) == count));
        let tasks = scheduler::task_count();
        wait::until(Duration::from_secs(2), || {
            scheduler::task_count() < tasks.min(3)
        });
    };
    spawn(50);
    let before = heap::statistics().used;
    for _ in 0..10 {
        spawn(50);
    }
    let after = heap::statistics().used;
    assert!(
        after <= before + (1 << 20),
        "{before} bytes used before 500 threads, {after} after"
    );
}
