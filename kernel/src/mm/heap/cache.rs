//! Per-CPU caches of free objects, in front of the shared free lists of the
//! size classes.
//!
//! Each CPU keeps, for each size class, a small stack of free objects. Most
//! allocations and deallocations only push or pop an object on the stack of
//! the current CPU, with the interrupts disabled: no lock is taken and no
//! atomic instruction is needed. The shared free list of the class is only
//! locked when the stack is empty (to take [`BATCH`] objects from it) or full
//! (to give [`BATCH`] objects back to it).
//!
//! An object can be freed on another CPU than the one that allocated it: it
//! simply goes to the cache of the CPU that frees it. Since the kernel does
//! not support NUMA, all the CPUs can reuse any object equally well.
use core::{
    cell::{Cell, UnsafeCell},
    ptr::NonNull,
    sync::atomic::{AtomicPtr, AtomicUsize, Ordering},
};

use arrayvec::ArrayVec;
use macros::per_cpu;

use crate::{arch::irq, config::MAX_CPUS};

use super::class::{self, SizeClass};

/// The maximum number of free objects kept by a CPU for each size class. A CPU
/// keeps at most `CAPACITY * (16 + 32 + ... + 2048)` bytes, about 128 KiB.
pub const CAPACITY: usize = 32;

/// The number of objects exchanged with the shared free list of a class when
/// the cache of a CPU is empty or full.
pub const BATCH: usize = CAPACITY / 2;

/// The cached free objects of a single CPU, with one stack per size class.
pub struct CpuCache {
    stacks: UnsafeCell<[ArrayVec<NonNull<u8>, CAPACITY>; class::COUNT]>,

    /// The number of bytes allocated minus the number of bytes freed through
    /// this cache. It wraps around when the CPU frees more than it allocated:
    /// only the sum of the counters of all the CPUs is meaningful. It is only
    /// written by its CPU, without atomic instruction, and read by the others.
    usage: AtomicUsize,

    /// True once the cache has been added to [`CACHES`].
    registered: Cell<bool>,
}

impl CpuCache {
    /// Creates an empty cache.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            stacks: UnsafeCell::new([const { ArrayVec::new_const() }; class::COUNT]),
            usage: AtomicUsize::new(0),
            registered: Cell::new(false),
        }
    }

    /// Adds `bytes` to the usage counter of this cache. Only the CPU owning
    /// the cache can call it, so a load and a store are enough.
    fn account(&self, bytes: usize, allocated: bool) {
        let usage = self.usage.load(Ordering::Relaxed);
        let usage = if allocated {
            usage.wrapping_add(bytes)
        } else {
            usage.wrapping_sub(bytes)
        };
        self.usage.store(usage, Ordering::Relaxed);
    }
}

impl Default for CpuCache {
    fn default() -> Self {
        Self::new()
    }
}

/// The cache of each CPU.
#[per_cpu]
static CACHE: CpuCache = CpuCache::new();

/// The caches of all the CPUs that used the heap, to read their usage
/// counters.
static CACHES: [AtomicPtr<CpuCache>; MAX_CPUS] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];

/// The number of caches added to [`CACHES`].
static CACHE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Returns the number of bytes allocated through the caches of all the CPUs.
pub fn usage() -> usize {
    CACHES
        .iter()
        .take(CACHE_COUNT.load(Ordering::Acquire).min(MAX_CPUS))
        .map(|cache| cache.load(Ordering::Acquire))
        .filter(|cache| !cache.is_null())
        .fold(0, |sum, cache| {
            // SAFETY: The registered caches are per-CPU variables, which live
            // forever. Only their atomic counter is read.
            sum.wrapping_add(unsafe { (*cache).usage.load(Ordering::Relaxed) })
        })
}

/// Runs `f` with an exclusive access to the stack of the given class in the
/// cache of the current CPU, and with the cache itself.
///
/// # Safety
/// The per-CPU area of the current CPU must be initialized, and `f` must not
/// allocate or free memory on the kernel heap.
unsafe fn with_stack<R>(
    class: SizeClass,
    f: impl FnOnce(&CpuCache, &mut ArrayVec<NonNull<u8>, CAPACITY>) -> R,
) -> R {
    // The interrupts are disabled before getting the address of the cache:
    // the thread can neither be interrupted by code using the same cache, nor
    // be preempted and resumed on another CPU while it uses this cache.
    irq::without(|| {
        // SAFETY: The per-CPU area is initialized (guaranteed by the caller),
        // and the cache of a CPU is only used by that CPU.
        let cache = unsafe { &*CACHE.local_unchecked() };
        if !cache.registered.get() {
            // There is at most one cache per CPU, and at most `MAX_CPUS` CPUs.
            let index = CACHE_COUNT.fetch_add(1, Ordering::AcqRel);
            if let Some(slot) = CACHES.get(index) {
                slot.store(core::ptr::from_ref(cache).cast_mut(), Ordering::Release);
            }
            cache.registered.set(true);
        }

        // SAFETY: The interrupts are disabled and `f` cannot reenter the
        // allocator: this is the only reference to the stacks of the cache
        // until the end of this closure.
        let stacks = unsafe { &mut *cache.stacks.get() };
        f(cache, &mut stacks[class.index()])
    })
}

/// Allocates an object of the given class from the cache of the current CPU,
/// refilled from the shared free list of the class if it is empty. Returns
/// `None` if the system is out of memory.
///
/// # Safety
/// The per-CPU area of the current CPU must be initialized.
pub unsafe fn allocate(class: SizeClass) -> Option<NonNull<u8>> {
    // SAFETY: `class::take` does not use the kernel heap.
    unsafe {
        with_stack(class, |cache, stack| {
            if stack.is_empty() {
                class::take(class, BATCH, |object| stack.push(object));
            }
            let object = stack.pop()?;
            cache.account(class.size(), true);
            Some(object)
        })
    }
}

/// Frees an object of the given class into the cache of the current CPU. If
/// the cache is full, half of it is given back to the shared free list of the
/// class first.
///
/// # Safety
/// The per-CPU area of the current CPU must be initialized. The object must
/// have been allocated from the same class and must no longer be used.
pub unsafe fn free(class: SizeClass, object: NonNull<u8>) {
    // SAFETY: `class::give` does not use the kernel heap.
    unsafe {
        with_stack(class, |cache, stack| {
            if stack.is_full() {
                // SAFETY: The objects of the cache are free objects of this
                // class, as required by `class::give`.
                class::give(class, stack.drain(BATCH..));
            }
            stack.push(object);
            cache.account(class.size(), false);
        });
    }
}
