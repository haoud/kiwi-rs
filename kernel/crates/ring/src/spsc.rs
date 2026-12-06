//! A lock-free ring buffer with a single producer and a single consumer: see
//! [`Spsc`].
use core::{
    cell::{Cell, UnsafeCell},
    fmt,
    marker::PhantomData,
    mem::MaybeUninit,
    ops::Deref,
    ptr,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[cfg(feature = "alloc")]
use alloc::boxed::Box;

use crate::{
    ring::{copy_in, copy_out},
    storage::{self, Array, Slot, Storage},
};

/// A lock-free ring buffer with an inline storage of `N` elements.
pub type ArraySpsc<T, const N: usize> = Spsc<T, Array<T, N>>;

/// A lock-free ring buffer whose storage is allocated on the heap.
#[cfg(feature = "alloc")]
pub type HeapSpsc<T> = Spsc<T, Box<[Slot<T>]>>;

/// A lock-free first-in, first-out queue of bounded capacity, with a single
/// producer and a single consumer, which can run at the same time on different
/// processors.
///
/// Neither side takes a lock nor waits for the other: this makes it suitable
/// to pass data from an interrupt handler to a task (or the other way around)
/// without disabling the interrupts. Pushing into a full queue or popping from
/// an empty one fails immediately.
///
/// Each side is used through a handle, obtained with [`producer`](Self::producer)
/// or [`consumer`](Self::consumer). There is at most one handle of each side at
/// a time: asking for a handle while the other one exists fails, so the queue
/// can be shared freely (e.g. in a `static`). A handle can be kept for a long
/// time, or obtained again for each operation, which only costs an atomic
/// swap.
///
/// The capacity is always a power of two, so that indices are computed with a
/// mask instead of a division.
pub struct Spsc<T, S: Storage<T>> {
    /// The state of the producer: its `index` is the free-running index of the
    /// slot where the next element is pushed.
    producer: CachePadded<Side>,

    /// The state of the consumer: its `index` is the free-running index of the
    /// oldest element.
    consumer: CachePadded<Side>,

    storage: S,
    _marker: PhantomData<T>,
}

// SAFETY: The elements are moved from the producer to the consumer, which may
// be on different threads, so the elements must be `Send`. They are never
// accessed by both sides at the same time: the producer only writes into the
// free slots, and the consumer only reads the slots it was given by the
// producer, the indices published with release/acquire orderings ensuring that
// each side sees the writes of the other. The other fields are atomics, except
// the cached indices which are only accessed by the holder of their side.
unsafe impl<T: Send, S: Storage<T>> Sync for Spsc<T, S> {}

/// The state of one side of a [`Spsc`].
struct Side {
    /// The index owned by this side. It is only written by the holder of the
    /// handle of this side, and read by the other side.
    index: AtomicUsize,

    /// The last value read from the index of the other side. It avoids reading
    /// the index of the other side (and thus moving its cache line) at each
    /// operation. It is only accessed by the holder of the handle of this
    /// side.
    cached: UnsafeCell<usize>,

    /// Whether a handle of this side exists.
    claimed: AtomicBool,
}

impl Side {
    const fn new() -> Self {
        Self {
            index: AtomicUsize::new(0),
            cached: UnsafeCell::new(0),
            claimed: AtomicBool::new(false),
        }
    }

    /// Takes the handle of this side. Returns false if it is already taken.
    /// The acquire ordering makes the previous holder's changes visible.
    #[inline]
    fn claim(&self) -> bool {
        !self.claimed.swap(true, Ordering::Acquire)
    }

    /// Releases the handle of this side, publishing the changes of the holder
    /// to the next one.
    #[inline]
    fn release(&self) {
        self.claimed.store(false, Ordering::Release);
    }
}

/// Aligns a value on its own cache lines, so that the two sides of a [`Spsc`]
/// do not slow each other down by writing into the same cache line. 128 bytes
/// are used instead of 64: x86 processors prefetch cache lines by pairs, and
/// some ARM processors have 128-byte cache lines.
#[repr(align(128))]
struct CachePadded<T>(T);

impl<T> Deref for CachePadded<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T, const N: usize> Spsc<T, Array<T, N>> {
    /// Creates an empty queue of capacity `N`, without allocating memory.
    ///
    /// # Panics
    ///
    /// Fails to compile if `N` is not a power of two.
    #[must_use]
    pub const fn new() -> Self {
        Self::from_storage(Array::new())
    }
}

impl<T, const N: usize> Default for Spsc<T, Array<T, N>> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "alloc")]
impl<T> Spsc<T, Box<[Slot<T>]>> {
    /// Creates an empty queue whose storage of `capacity` elements is
    /// allocated on the heap.
    ///
    /// # Panics
    ///
    /// Panics if `capacity` is not a power of two.
    #[must_use]
    #[track_caller]
    pub fn with_capacity(capacity: usize) -> Self {
        Self::from_storage(storage::heap(capacity))
    }
}

impl<'a, T> Spsc<T, &'a mut [Slot<T>]> {
    /// Creates an empty queue that stores its elements in `buffer`. The
    /// elements still in the queue are dropped with it.
    ///
    /// # Panics
    ///
    /// Panics if the length of `buffer` is not a power of two.
    #[must_use]
    #[track_caller]
    pub fn from_slice(buffer: &'a mut [MaybeUninit<T>]) -> Self {
        Self::from_storage(storage::borrowed(buffer))
    }
}

impl<T, S: Storage<T>> Spsc<T, S> {
    /// Creates an empty queue from a storage whose length is a power of two.
    const fn from_storage(storage: S) -> Self {
        Self {
            producer: CachePadded(Side::new()),
            consumer: CachePadded(Side::new()),
            storage,
            _marker: PhantomData,
        }
    }

    /// Returns the handle of the producer, or `None` if it already exists.
    #[inline]
    pub fn producer(&self) -> Option<Producer<'_, T, S>> {
        // The handle must only be built if the claim succeeded: dropping a
        // handle releases its side, even if another handle holds it.
        self.producer.claim().then(|| Producer {
            queue: self,
            _not_sync: PhantomData,
        })
    }

    /// Returns the handle of the consumer, or `None` if it already exists.
    #[inline]
    pub fn consumer(&self) -> Option<Consumer<'_, T, S>> {
        // The handle must only be built if the claim succeeded: dropping a
        // handle releases its side, even if another handle holds it.
        self.consumer.claim().then(|| Consumer {
            queue: self,
            _not_sync: PhantomData,
        })
    }

    /// Returns the maximum number of elements of the queue.
    #[inline]
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.storage.slots().len()
    }

    /// Returns the number of elements in the queue. Since both sides may be
    /// running, the result may be outdated as soon as it is returned.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        // The consumer index is read first: the producer index read after it
        // is greater or equal, so the difference cannot underflow. It can
        // exceed the capacity if the consumer moved in between.
        let head = self.consumer.index.load(Ordering::Acquire);
        let tail = self.producer.index.load(Ordering::Acquire);
        tail.wrapping_sub(head).min(self.capacity())
    }

    /// Returns true if the queue contains no element. Since both sides may be
    /// running, the result may be outdated as soon as it is returned.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns a pointer to the slot of the free-running index `index`.
    #[inline]
    fn slot(&self, index: usize) -> *mut T {
        // SAFETY: The index is masked, so it is within the storage.
        unsafe { storage::base(&self.storage).add(index & (self.capacity() - 1)) }
    }

    /// Splits the `len` slots starting at the free-running index `start` into
    /// the two contiguous parts of the storage they occupy.
    #[inline]
    fn parts(&self, start: usize, len: usize) -> (*mut [T], *mut [T]) {
        let base = storage::base(&self.storage);
        let (offset, first, second) = storage::split(self.capacity(), start, len);
        (
            // SAFETY: `split` returns parts within the storage.
            ptr::slice_from_raw_parts_mut(unsafe { base.add(offset) }, first),
            ptr::slice_from_raw_parts_mut(base, second),
        )
    }
}

impl<T, S: Storage<T>> Drop for Spsc<T, S> {
    fn drop(&mut self) {
        let head = *self.consumer.0.index.get_mut();
        let tail = *self.producer.0.index.get_mut();
        let (first, second) = self.parts(head, tail.wrapping_sub(head));
        // SAFETY: No handle exists since the queue is borrowed mutably, and the
        // parts contain the elements pushed and not popped.
        unsafe {
            ptr::drop_in_place(first);
            ptr::drop_in_place(second);
        }
    }
}

impl<T, S: Storage<T>> fmt::Debug for Spsc<T, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Spsc")
            .field("len", &self.len())
            .field("capacity", &self.capacity())
            .finish_non_exhaustive()
    }
}

/// The handle of the producer of a [`Spsc`], which pushes elements into it.
/// Created by [`Spsc::producer`], and released when dropped.
pub struct Producer<'a, T, S: Storage<T>> {
    queue: &'a Spsc<T, S>,

    /// The handle can be sent to another thread, but not shared: its methods
    /// use the cached index of its side without synchronization.
    _not_sync: PhantomData<Cell<()>>,
}

impl<T, S: Storage<T>> Producer<'_, T, S> {
    /// Returns the number of free slots, reading the index of the consumer
    /// only if the cached one says there are fewer than `wanted` free slots.
    #[inline]
    fn free(&self, tail: usize, wanted: usize) -> usize {
        let capacity = self.queue.capacity();
        // SAFETY: Only the holder of the producer handle accesses the cached
        // index of the producer, and this handle cannot be shared.
        let cached_head = unsafe { &mut *self.queue.producer.cached.get() };
        let mut free = capacity - tail.wrapping_sub(*cached_head);
        if free < wanted {
            // The acquire ordering ensures that the consumer has finished
            // reading the slots it released before they are written.
            *cached_head = self.queue.consumer.index.load(Ordering::Acquire);
            free = capacity - tail.wrapping_sub(*cached_head);
        }
        free
    }

    /// Appends an element at the end of the queue. If the queue is full, the
    /// element is given back in the error.
    ///
    /// # Errors
    ///
    /// Returns `Err(value)` if the queue is full.
    #[inline]
    pub fn push(&mut self, value: T) -> Result<(), T> {
        let tail = self.queue.producer.index.load(Ordering::Relaxed);
        if self.free(tail, 1) == 0 {
            return Err(value);
        }
        // SAFETY: The slot of `tail` is free, and only the producer writes into
        // free slots.
        unsafe { self.queue.slot(tail).write(value) };
        // The release ordering publishes the element to the consumer.
        self.queue
            .producer
            .index
            .store(tail.wrapping_add(1), Ordering::Release);
        Ok(())
    }

    /// Returns the maximum number of elements of the queue.
    #[inline]
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.queue.capacity()
    }

    /// Returns true if the queue is full. The consumer may pop elements at any
    /// time, so the queue may no longer be full when this function returns.
    #[inline]
    #[must_use]
    pub fn is_full(&self) -> bool {
        let tail = self.queue.producer.index.load(Ordering::Relaxed);
        self.free(tail, 1) == 0
    }
}

impl<T: Copy, S: Storage<T>> Producer<'_, T, S> {
    /// Appends as many elements of `values` as there are free slots, in at
    /// most two copies. Returns the number of elements appended.
    pub fn push_slice(&mut self, values: &[T]) -> usize {
        let tail = self.queue.producer.index.load(Ordering::Relaxed);
        let count = values.len().min(self.free(tail, values.len()));
        let (first, second) = self.queue.parts(tail, count);
        // SAFETY: The parts are `count` free slots, written only by the
        // producer, and `values` cannot be inside the queue's free slots.
        unsafe { copy_in(values, first, second) };
        self.queue
            .producer
            .index
            .store(tail.wrapping_add(count), Ordering::Release);
        count
    }
}

impl<T, S: Storage<T>> Drop for Producer<'_, T, S> {
    fn drop(&mut self) {
        self.queue.producer.release();
    }
}

impl<T, S: Storage<T>> fmt::Debug for Producer<'_, T, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Producer").finish_non_exhaustive()
    }
}

/// The handle of the consumer of a [`Spsc`], which pops elements from it.
/// Created by [`Spsc::consumer`], and released when dropped.
pub struct Consumer<'a, T, S: Storage<T>> {
    queue: &'a Spsc<T, S>,

    /// The handle can be sent to another thread, but not shared: its methods
    /// use the cached index of its side without synchronization.
    _not_sync: PhantomData<Cell<()>>,
}

impl<T, S: Storage<T>> Consumer<'_, T, S> {
    /// Returns the number of elements available, reading the index of the
    /// producer only if the cached one says there are fewer than `wanted`
    /// elements.
    #[inline]
    fn available(&self, head: usize, wanted: usize) -> usize {
        // SAFETY: Only the holder of the consumer handle accesses the cached
        // index of the consumer, and this handle cannot be shared.
        let cached_tail = unsafe { &mut *self.queue.consumer.cached.get() };
        let mut available = cached_tail.wrapping_sub(head);
        if available < wanted {
            // The acquire ordering makes the elements published by the
            // producer visible.
            *cached_tail = self.queue.producer.index.load(Ordering::Acquire);
            available = cached_tail.wrapping_sub(head);
        }
        available
    }

    /// Removes and returns the oldest element of the queue, if any.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        let head = self.queue.consumer.index.load(Ordering::Relaxed);
        if self.available(head, 1) == 0 {
            return None;
        }
        // SAFETY: The slot of `head` contains an element published by the
        // producer, which only writes into it again once `head` is moved.
        let value = unsafe { self.queue.slot(head).read() };
        // The release ordering ensures the element is read before the producer
        // can reuse its slot.
        self.queue
            .consumer
            .index
            .store(head.wrapping_add(1), Ordering::Release);
        Some(value)
    }

    /// Returns the oldest element of the queue, if any, without removing it.
    #[inline]
    #[must_use]
    pub fn peek(&self) -> Option<&T> {
        let head = self.queue.consumer.index.load(Ordering::Relaxed);
        if self.available(head, 1) == 0 {
            return None;
        }
        // SAFETY: The slot of `head` contains an element published by the
        // producer, which is not removed while the handle is borrowed.
        Some(unsafe { &*self.queue.slot(head) })
    }

    /// Returns the number of elements in the queue. The producer may push
    /// elements at any time, so the queue may contain more elements when this
    /// function returns.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        let head = self.queue.consumer.index.load(Ordering::Relaxed);
        self.available(head, usize::MAX)
    }

    /// Returns true if the queue is empty. The producer may push elements at
    /// any time, so the queue may no longer be empty when this function
    /// returns.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        let head = self.queue.consumer.index.load(Ordering::Relaxed);
        self.available(head, 1) == 0
    }
}

impl<T: Copy, S: Storage<T>> Consumer<'_, T, S> {
    /// Removes the oldest elements into `out`, as many as fit, in at most two
    /// copies. Returns the number of elements removed.
    pub fn pop_slice(&mut self, out: &mut [T]) -> usize {
        let head = self.queue.consumer.index.load(Ordering::Relaxed);
        let count = out.len().min(self.available(head, out.len()));
        let (first, second) = self.queue.parts(head, count);
        // SAFETY: The parts contain `count` elements published by the
        // producer, and `out` cannot overlap them since it is borrowed
        // mutably.
        unsafe { copy_out(first, second, out) };
        self.queue
            .consumer
            .index
            .store(head.wrapping_add(count), Ordering::Release);
        count
    }
}

impl<T, S: Storage<T>> Drop for Consumer<'_, T, S> {
    fn drop(&mut self) {
        self.queue.consumer.release();
    }
}

impl<T, S: Storage<T>> fmt::Debug for Consumer<'_, T, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Consumer").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, mem::MaybeUninit, rc::Rc, thread};

    #[cfg(feature = "alloc")]
    use super::HeapSpsc;
    use super::{ArraySpsc, Spsc};

    /// An element counting how many times it was dropped.
    struct Counted(Rc<Cell<usize>>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn handles_are_exclusive() {
        let queue = ArraySpsc::<u32, 4>::new();
        let producer = queue.producer().unwrap();
        let consumer = queue.consumer().unwrap();
        assert!(queue.producer().is_none());
        assert!(queue.consumer().is_none());
        drop(producer);
        assert!(queue.producer().is_some());
        drop(consumer);
        assert!(queue.consumer().is_some());
    }

    #[test]
    fn failed_claims_do_not_release_the_handle() {
        let queue = ArraySpsc::<u32, 4>::new();
        let _producer = queue.producer().unwrap();
        let _consumer = queue.consumer().unwrap();
        // A failed claim must not release the handle held by someone else:
        // otherwise the next claim would succeed and create a second handle.
        for _ in 0..3 {
            assert!(queue.producer().is_none());
            assert!(queue.consumer().is_none());
        }
    }

    #[test]
    fn elements_are_popped_in_order() {
        let queue = ArraySpsc::<u32, 4>::new();
        let mut producer = queue.producer().unwrap();
        let mut consumer = queue.consumer().unwrap();
        for round in 0..10 {
            for i in 0..4 {
                producer.push(round * 10 + i).unwrap();
            }
            assert!(producer.is_full());
            assert_eq!(producer.push(99), Err(99));
            assert_eq!(consumer.len(), 4);
            assert_eq!(consumer.peek(), Some(&(round * 10)));
            for i in 0..4 {
                assert_eq!(consumer.pop(), Some(round * 10 + i));
            }
            assert!(consumer.is_empty());
            assert_eq!(consumer.pop(), None);
        }
    }

    #[test]
    fn state_survives_new_handles() {
        let queue = ArraySpsc::<u32, 4>::new();
        for i in 0..3 {
            queue.producer().unwrap().push(i).unwrap();
        }
        assert_eq!(queue.len(), 3);
        for i in 0..3 {
            assert_eq!(queue.consumer().unwrap().pop(), Some(i));
        }
        assert!(queue.is_empty());
    }

    #[test]
    fn slices_are_copied_in_and_out() {
        let queue = ArraySpsc::<u8, 8>::new();
        let mut producer = queue.producer().unwrap();
        let mut consumer = queue.consumer().unwrap();
        assert_eq!(producer.push_slice(b"abcde"), 5);
        let mut out = [0; 3];
        assert_eq!(consumer.pop_slice(&mut out), 3);
        assert_eq!(&out, b"abc");
        assert_eq!(producer.push_slice(b"fghijklmn"), 6);
        let mut out = [0; 16];
        assert_eq!(consumer.pop_slice(&mut out), 8);
        assert_eq!(&out[..8], b"defghijk");
        assert_eq!(consumer.pop_slice(&mut out), 0);
    }

    #[test]
    fn remaining_elements_are_dropped_with_the_queue() {
        let drops = Rc::new(Cell::new(0));
        let mut buffer = [const { MaybeUninit::uninit() }; 4];
        {
            let queue = Spsc::from_slice(&mut buffer);
            let mut producer = queue.producer().unwrap();
            for _ in 0..4 {
                producer
                    .push(Counted(Rc::clone(&drops)))
                    .map_err(drop)
                    .unwrap();
            }
            drop(queue.consumer().unwrap().pop());
            assert_eq!(drops.get(), 1);
        }
        assert_eq!(drops.get(), 4);
    }

    #[test]
    fn queue_can_be_a_static() {
        static QUEUE: ArraySpsc<u32, 16> = Spsc::new();
        QUEUE.producer().unwrap().push(7).unwrap();
        assert_eq!(QUEUE.consumer().unwrap().pop(), Some(7));
    }

    /// Sends `count` elements from a producer thread to a consumer thread,
    /// with single and bulk operations, and checks that they are received in
    /// order.
    fn stress(queue: &(impl Sync + StressQueue), count: u64) {
        thread::scope(|scope| {
            scope.spawn(|| queue.produce(count));
            scope.spawn(|| queue.consume(count));
        });
    }

    /// The operations of the stress test, implemented for each storage.
    trait StressQueue {
        fn produce(&self, count: u64);
        fn consume(&self, count: u64);
    }

    impl<S: super::Storage<u64>> StressQueue for Spsc<u64, S> {
        fn produce(&self, count: u64) {
            let mut producer = self.producer().unwrap();
            let mut next = 0;
            while next < count {
                if next % 3 == 0 {
                    let batch: Vec<u64> = (next..count.min(next + 7)).collect();
                    next += producer.push_slice(&batch) as u64;
                } else if producer.push(next).is_ok() {
                    next += 1;
                }
            }
        }

        fn consume(&self, count: u64) {
            let mut consumer = self.consumer().unwrap();
            let mut expected = 0;
            let mut out = [0; 5];
            while expected < count {
                if expected % 2 == 0 {
                    let popped = consumer.pop_slice(&mut out);
                    for value in &out[..popped] {
                        assert_eq!(*value, expected);
                        expected += 1;
                    }
                } else if let Some(value) = consumer.pop() {
                    assert_eq!(value, expected);
                    expected += 1;
                }
            }
            assert_eq!(consumer.pop(), None);
        }
    }

    #[test]
    fn concurrent_copies_are_received_in_order() {
        stress(&ArraySpsc::<u64, 64>::new(), 1_000_000);
    }

    #[test]
    #[cfg(feature = "alloc")]
    fn concurrent_boxes_are_received_in_order() {
        let queue = HeapSpsc::<Box<u64>>::with_capacity(16);
        thread::scope(|scope| {
            scope.spawn(|| {
                let mut producer = queue.producer().unwrap();
                let mut next = 0;
                while next < 1_000_000 {
                    if let Err(value) = producer.push(Box::new(next)) {
                        drop(value);
                    } else {
                        next += 1;
                    }
                }
            });
            scope.spawn(|| {
                let mut consumer = queue.consumer().unwrap();
                let mut expected = 0;
                while expected < 1_000_000 {
                    if let Some(value) = consumer.pop() {
                        assert_eq!(*value, expected);
                        expected += 1;
                    }
                }
            });
        });
    }

    #[test]
    #[cfg(feature = "alloc")]
    #[should_panic(expected = "power of two")]
    fn heap_storage_rejects_other_capacities() {
        let _ = HeapSpsc::<u8>::with_capacity(3);
    }
}
