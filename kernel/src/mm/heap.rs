use core::{
    alloc::{GlobalAlloc, Layout},
    ops::Deref,
    ptr::NonNull,
};

use linked_list_allocator::Heap;
use macros::init;

use crate::{arch, library::lock::spin::Spinlock, mm::buddy};

/// A wrapper around the linked list allocator that provides a spinlock for
/// thread safety.
pub struct LockedHeap(Spinlock<Heap>);

impl LockedHeap {
    /// Creates a new empty `LockedHeap`.
    #[must_use]
    pub const fn empty() -> LockedHeap {
        LockedHeap(Spinlock::new(Heap::empty()))
    }
}

impl Deref for LockedHeap {
    type Target = Spinlock<Heap>;

    fn deref(&self) -> &Spinlock<Heap> {
        &self.0
    }
}

/// SAFETY: All safety requirements of the `GlobalAlloc` trait are upheld by
/// the `LockedHeap` implementation.
unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.0
            .lock()
            .allocate_first_fit(layout)
            .ok()
            .map_or(core::ptr::null_mut(), core::ptr::NonNull::as_ptr)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.0
            .lock()
            .deallocate(NonNull::new_unchecked(ptr), layout);
    }
}

/// The global allocator for the kernel.
#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap::empty();

/// The heap has a fixed size of 16 MiB, which is enough for testing purposes
/// until we implement a better memory allocator (slub).
const HEAP_ORDER: buddy::Order = buddy::Order::new(12);

/// # Safety
/// This function should only be called once and only during the kernel
/// initialization process.
///
/// # Panics
/// Panics if the heap cannot be allocated from the buddy allocator. This can
/// happen on a system with very little memory since the heap is allocated as a
/// single contiguous block of memory of a fixed size.
#[init]
pub unsafe fn setup() {
    let physical = buddy::allocate(HEAP_ORDER, buddy::AllocationFlags::KERNEL)
        .expect("failed to allocate kernel heap");
    let heap = arch::page::translate(physical).unwrap();

    ALLOCATOR
        .lock()
        .init(heap.as_mut_ptr::<u8>(), HEAP_ORDER.size());
}

/// The usage of the kernel heap, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HeapStatistics {
    /// The size of the heap.
    pub size: usize,

    /// The number of bytes currently allocated.
    pub used: usize,
}

/// Returns the usage of the kernel heap.
#[must_use]
pub fn statistics() -> HeapStatistics {
    let heap = ALLOCATOR.lock();
    HeapStatistics {
        size: heap.size(),
        used: heap.used(),
    }
}

/// Tests of the kernel heap, which must follow the contract of
/// `core::alloc::GlobalAlloc`: allocations are usable, aligned as requested,
/// given back when freed, and an allocation that cannot be satisfied returns a
/// null pointer.
#[cfg(test)]
mod tests {
    use crate::test::ktest;
    use alloc::vec::Vec;
    use core::alloc::Layout;

    use crate::arch::addr::PAGE_SIZE;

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
        let size = super::statistics().size * 2;
        let layout = Layout::from_size_align(size, 8).unwrap();
        // The pointer escapes through `black_box`, otherwise the compiler is
        // allowed to remove the allocation and to assume that it succeeded.
        // SAFETY: The layout has a non-zero size.
        let pointer = core::hint::black_box(unsafe { alloc::alloc::alloc(layout) });
        if !pointer.is_null() {
            // SAFETY: The pointer was allocated with the same layout.
            unsafe { alloc::alloc::dealloc(pointer, layout) };
            panic!("An allocation larger than the heap succeeded");
        }
    }
}
