//! The kernel heap, used by the `alloc` crate (`Box`, `Vec`, `Arc`...).
//!
//! Allocations of at most [`class::MAX_SIZE`] bytes are rounded up to a size
//! class (a power of two) and served by the cache of the current CPU, backed
//! by the shared free lists of the size classes (see `cache.rs` and
//! `class.rs`). Larger allocations, like the kernel stacks, are served
//! directly by the buddy allocator, which aligns a block on its own size.
//!
//! The heap has no fixed size: it takes pages from the buddy allocator when it
//! needs them. Pages taken by the size classes are kept by the heap and reused
//! for later allocations of the same class, while the blocks of the large
//! allocations are given back to the buddy allocator when they are freed.
//!
//! The heap must not be used by a CPU before its per-CPU area is initialized:
//! until then, the kernel only uses the boot allocator (`arch::boot`).
use core::{
    alloc::{GlobalAlloc, Layout},
    ptr::NonNull,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
};

pub use class::SizeClass;

use crate::{
    arch::{
        self,
        addr::{Kernel, Virtual},
    },
    mm::{buddy, page},
};

mod cache;
mod class;

/// How an allocation is served, depending on its layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// By a size class, through the cache of the current CPU.
    Small(SizeClass),

    /// Directly by the buddy allocator, with a block of the given order.
    Large(buddy::Order),
}

impl Kind {
    /// Returns how an allocation with the given layout is served, or `None`
    /// if it is larger than the largest block of the buddy allocator.
    fn of(layout: Layout) -> Option<Self> {
        if let Some(class) = SizeClass::from_layout(layout) {
            return Some(Self::Small(class));
        }

        // A block of the buddy allocator is aligned on its own size, so a
        // block at least as large as the alignment is aligned enough.
        let bytes = layout.size().max(layout.align());
        buddy::Order::try_nearest(page::Count::from_bytes(bytes)).map(Self::Large)
    }
}

/// The allocator of the kernel heap.
pub struct Heap;

/// SAFETY: The returned memory blocks are large enough and aligned as
/// requested by the layout (see `SizeClass::from_layout` and `Kind::of`), and
/// stay allocated until they are freed with the same layout.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let object = match Kind::of(layout) {
            // SAFETY: The kernel does not allocate memory on a CPU before its
            // per-CPU area is initialized.
            Some(Kind::Small(class)) => unsafe { cache::allocate(class) },
            Some(Kind::Large(order)) => allocate_block(order),
            None => None,
        };
        object.map_or(core::ptr::null_mut(), NonNull::as_ptr)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The pointer was returned by `alloc` with the same layout,
        // so it is not null and `Kind::of` succeeded for this layout.
        let (object, kind) = unsafe {
            (
                NonNull::new_unchecked(ptr),
                Kind::of(layout).unwrap_unchecked(),
            )
        };

        match kind {
            // SAFETY: The per-CPU area of this CPU is initialized (see above),
            // and the object was allocated from this class and is no longer
            // used.
            Kind::Small(class) => unsafe { cache::free(class, object) },
            Kind::Large(order) => free_block(object, order),
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: The caller guarantees that the new size, rounded up to the
        // alignment, does not overflow `isize`.
        let new_layout = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };

        // The memory reserved for the allocation is already large enough.
        if Kind::of(layout) == Kind::of(new_layout) {
            return ptr;
        }

        // SAFETY: The new layout has a non-zero size (guaranteed by the
        // caller), and both blocks are valid for the copied bytes.
        unsafe {
            let new = self.alloc(new_layout);
            if !new.is_null() {
                core::ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
            new
        }
    }
}

/// Allocates a block of the given order from the buddy allocator, and returns
/// its address in the HHDM.
fn allocate_block(order: buddy::Order) -> Option<NonNull<u8>> {
    let physical = buddy::allocate(order, buddy::AllocationFlags::KERNEL)?;
    let address = arch::page::translate(physical).expect("heap block outside of the HHDM");
    LARGE.fetch_add(order.size(), Ordering::Relaxed);
    LARGE_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    NonNull::new(address.as_mut_ptr())
}

/// Gives back a block of the given order allocated with [`allocate_block`] to
/// the buddy allocator.
fn free_block(block: NonNull<u8>, order: buddy::Order) {
    let physical = arch::page::from_hhdm(Virtual::<Kernel>::new(block.addr().get()))
        .expect("heap block outside of the HHDM");
    LARGE.fetch_sub(order.size(), Ordering::Relaxed);
    LARGE_FREES.fetch_add(1, Ordering::Relaxed);
    buddy::free(physical);
}

/// The global allocator for the kernel.
#[global_allocator]
static ALLOCATOR: Heap = Heap;

/// The number of bytes taken from the buddy allocator by the large
/// allocations.
static LARGE: AtomicUsize = AtomicUsize::new(0);

/// The number of large allocations since the boot. Since they are served by
/// the buddy allocator, which takes a lock, a shared atomic counter is cheap
/// enough.
static LARGE_ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

/// The number of large allocations freed since the boot.
static LARGE_FREES: AtomicU64 = AtomicU64::new(0);

/// The usage of the kernel heap, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HeapStatistics {
    /// The number of bytes taken by the heap from the buddy allocator.
    pub size: usize,

    /// The number of bytes currently allocated, including the rounding of
    /// each allocation to the size of its class or of its buddy block.
    pub used: usize,

    /// The number of allocations since the boot.
    pub allocations: u64,

    /// The number of allocations freed since the boot.
    pub frees: u64,
}

/// The usage of a size class of the kernel heap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClassStatistics {
    pub class: SizeClass,

    /// The number of objects currently allocated.
    pub allocated: usize,

    /// The number of free objects in the shared free list of the class. The
    /// free objects kept in the caches of the CPUs are not counted.
    pub free: usize,
}

/// Returns the usage of the kernel heap. Since the counters are read while
/// the other CPUs keep allocating, the result is only a snapshot.
#[must_use]
pub fn statistics() -> HeapStatistics {
    let large = LARGE.load(Ordering::Relaxed);
    let caches = cache::statistics();
    HeapStatistics {
        size: class::reserved() + large,
        used: caches.usage().wrapping_add(large),
        allocations: caches
            .allocations
            .wrapping_add(LARGE_ALLOCATIONS.load(Ordering::Relaxed)),
        frees: caches
            .frees
            .wrapping_add(LARGE_FREES.load(Ordering::Relaxed)),
    }
}

/// Returns the usage of each size class, from the smallest to the largest.
/// This walks the free lists of all the classes with their lock held, so it
/// should only be used for debugging.
#[must_use]
pub fn class_statistics() -> [ClassStatistics; class::COUNT] {
    let objects = cache::statistics().objects;
    SizeClass::ALL.map(|class| ClassStatistics {
        class,
        allocated: objects[class.index()],
        free: class::free_objects(class),
    })
}

/// Returns the number of large allocations currently served by the buddy
/// allocator, and the number of bytes they take.
#[must_use]
pub fn large_statistics() -> (u64, usize) {
    let count = LARGE_ALLOCATIONS
        .load(Ordering::Relaxed)
        .wrapping_sub(LARGE_FREES.load(Ordering::Relaxed));
    (count, LARGE.load(Ordering::Relaxed))
}

/// Tests of the kernel heap, which must follow the contract of
/// `core::alloc::GlobalAlloc`: allocations are usable, aligned as requested,
/// given back when freed, and an allocation that cannot be satisfied returns a
/// null pointer.
#[cfg(test)]
mod tests {
    use alloc::{boxed::Box, sync::Arc, vec::Vec};
    use core::{
        alloc::Layout,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use crate::{
        arch::addr::PAGE_SIZE,
        library::lock::spin::Spinlock,
        mm::buddy,
        test::{ktest, wait},
        time::duration::Duration,
    };

    #[ktest]
    fn allocations_and_frees_are_counted() {
        let before = super::statistics();
        let boxes: Vec<Box<u64>> = (0..10).map(Box::new).collect();
        // The vector and its 10 boxes, and maybe other allocations of the
        // other CPUs.
        assert!(super::statistics().allocations >= before.allocations + 11);
        drop(boxes);
        assert!(super::statistics().frees >= before.frees + 11);
    }

    #[ktest]
    fn live_objects_are_counted_by_class() {
        // The largest class, which the other CPUs barely use.
        let class = super::SizeClass::from_layout(Layout::new::<[u8; 2048]>()).unwrap();
        let allocated = || super::class_statistics()[class.index()].allocated;
        let before = allocated();
        let boxes: Vec<Box<[u8; 2048]>> = (0..10).map(|_| Box::new([0; 2048])).collect();
        assert_eq!(allocated(), before + 10);
        drop(boxes);
        assert_eq!(allocated(), before);
    }

    #[ktest]
    fn large_allocations_are_counted() {
        let (count, bytes) = super::large_statistics();
        // Built directly on the heap: a kernel stack is too small for it.
        let large = alloc::vec![0u8; 1 << 20].into_boxed_slice();
        let (during_count, during_bytes) = super::large_statistics();
        assert_eq!(during_count, count + 1);
        assert!(during_bytes >= bytes + (1 << 20));
        drop(large);
        assert_eq!(super::large_statistics(), (count, bytes));
    }

    #[ktest]
    fn heap_allocations_are_usable() {
        let before = super::statistics();
        {
            let mut numbers: Vec<u64> = (0..10_000).collect();
            for n in &mut numbers {
                *n *= 3;
            }
            assert_eq!(numbers.iter().sum::<u64>(), 3 * 9_999 * 10_000 / 2);

            // Built directly on the heap: a kernel stack is too small for it.
            let large = alloc::vec![0x5Au8; 1 << 20].into_boxed_slice();
            assert!(large.iter().all(|&b| b == 0x5A));
            assert!(super::statistics().used >= before.used + (1 << 20));
        }
        assert_eq!(super::statistics().used, before.used, "Heap memory leaked");
    }

    #[ktest]
    fn heap_allocations_honour_the_alignment() {
        for align in [1, 8, 16, 64, 256, PAGE_SIZE] {
            let layout = Layout::from_size_align(24, align).unwrap();
            // SAFETY: The layout has a non-zero size.
            let pointer = unsafe { alloc::alloc::alloc(layout) };
            assert!(!pointer.is_null());
            assert_eq!(
                pointer.addr() % align,
                0,
                "Alignment of {align} bytes not honoured"
            );
            // SAFETY: The pointer was allocated with the same layout.
            unsafe { alloc::alloc::dealloc(pointer, layout) };
        }
    }

    #[ktest]
    fn heap_reports_exhaustion_with_a_null_pointer() {
        // Larger than the largest block of the buddy allocator.
        let size = 2 * buddy::Order::MAX.size();
        let layout = Layout::from_size_align(size, 8).unwrap();
        // The pointer escapes through `black_box`, otherwise the compiler is
        // allowed to remove the allocation and to assume that it succeeded.
        // SAFETY: The layout has a non-zero size.
        let pointer = core::hint::black_box(unsafe { alloc::alloc::alloc(layout) });
        if !pointer.is_null() {
            // SAFETY: The pointer was allocated with the same layout.
            unsafe { alloc::alloc::dealloc(pointer, layout) };
            panic!("An allocation larger than the largest buddy block succeeded");
        }
    }

    #[ktest(fresh_boot)]
    fn heap_grows_until_the_memory_is_exhausted() {
        // Take all the largest blocks of the buddy allocator, then give them
        // back: the heap is not limited to a fixed size.
        let layout = Layout::from_size_align(buddy::Order::MAX.size(), PAGE_SIZE).unwrap();
        let mut blocks = Vec::with_capacity(256);
        let before = super::statistics();
        loop {
            // SAFETY: The layout has a non-zero size.
            let pointer = core::hint::black_box(unsafe { alloc::alloc::alloc(layout) });
            if pointer.is_null() || blocks.len() == blocks.capacity() {
                if !pointer.is_null() {
                    // SAFETY: The pointer was allocated with the same layout.
                    unsafe { alloc::alloc::dealloc(pointer, layout) };
                }
                break;
            }
            blocks.push(pointer);
        }
        assert!(blocks.len() > 1, "The heap could not grow past one block");
        for pointer in blocks {
            // SAFETY: The pointer was allocated with the same layout.
            unsafe { alloc::alloc::dealloc(pointer, layout) };
        }
        let after = super::statistics();
        assert_eq!(after.size, before.size, "Large blocks leaked");
    }

    #[ktest]
    fn small_allocations_are_disjoint() {
        let mut objects: Vec<(usize, Box<[u8]>)> = Vec::new();
        for (i, size) in (1..=2048).step_by(7).enumerate() {
            let byte = u8::try_from(i % 251).unwrap();
            let object = alloc::vec![byte; size].into_boxed_slice();
            objects.push((i, object));
        }
        // An overlap between two objects would have overwritten some bytes.
        for (i, object) in &objects {
            let byte = u8::try_from(i % 251).unwrap();
            assert!(object.iter().all(|&b| b == byte), "Objects overlap");
        }
    }

    #[ktest]
    fn realloc_keeps_the_content() {
        let mut vector: Vec<u8> = Vec::with_capacity(40);
        vector.extend(0..40);
        for additional in [1, 24, 200, 3000, 20_000] {
            vector.reserve_exact(additional);
            assert!(vector.iter().copied().eq(0..40));
        }
        vector.shrink_to_fit();
        assert!(vector.iter().copied().eq(0..40));
    }

    #[ktest(smp)]
    fn objects_can_be_freed_by_another_cpu() {
        const THREADS: usize = 8;
        const OBJECTS: usize = 2000;
        let handed: Arc<Spinlock<Vec<Box<[u8]>>>> = Arc::new(Spinlock::new(Vec::new()));
        let done = Arc::new(AtomicUsize::new(0));

        // The threads allocate objects on any CPU, and free half of those
        // allocated by the other threads.
        for thread in 0..THREADS {
            let (handed, done) = (Arc::clone(&handed), Arc::clone(&done));
            crate::scheduler::spawn(move || {
                for i in 0..OBJECTS {
                    let size = 1 + (i * 37 + thread * 11) % 3000;
                    let object =
                        alloc::vec![u8::try_from(thread + 1).unwrap(); size].into_boxed_slice();
                    let previous = {
                        let mut handed = handed.lock();
                        handed.push(object);
                        if i % 2 == 0 { handed.pop() } else { None }
                    };
                    if let Some(previous) = previous {
                        let byte = previous[0];
                        assert!(previous.iter().all(|&b| b == byte), "Object corrupted");
                    }
                }
                done.fetch_add(1, Ordering::SeqCst);
            });
        }

        let finished = wait::until(Duration::from_secs(10), || {
            done.load(Ordering::SeqCst) == THREADS
        });
        assert!(finished, "The threads did not finish in time");
        for object in handed.lock().drain(..) {
            let byte = object[0];
            assert!(object.iter().all(|&b| b == byte), "Object corrupted");
        }
    }
}
