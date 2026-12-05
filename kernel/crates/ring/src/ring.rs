//! A ring buffer accessed by a single owner: see [`RingBuffer`].
use core::{fmt, iter::FusedIterator, marker::PhantomData, mem::MaybeUninit, ptr, slice};

#[cfg(feature = "alloc")]
use alloc::boxed::Box;

use crate::storage::{self, Array, Slot, Storage};

/// A ring buffer with an inline storage of `N` elements.
pub type ArrayRing<T, const N: usize> = RingBuffer<T, Array<T, N>>;

/// A ring buffer whose storage is allocated on the heap.
#[cfg(feature = "alloc")]
pub type HeapRing<T> = RingBuffer<T, Box<[Slot<T>]>>;

/// A ring buffer whose storage is borrowed from the caller.
pub type SliceRing<'a, T> = RingBuffer<T, &'a mut [Slot<T>]>;

/// A first-in, first-out queue of bounded capacity, stored in a circular
/// buffer. All its operations are done in constant time (except the ones on
/// slices, which are done in at most two copies), and it never allocates
/// memory after its creation.
///
/// A ring buffer is accessed through `&mut self`: to share it, wrap it in a
/// lock. For a single producer and a single consumer that must not take a lock
/// (e.g. an interrupt handler and a task), use a [`Spsc`](crate::Spsc)
/// instead.
///
/// When the buffer is full, [`push`](Self::push) gives the new element back,
/// while [`push_overwrite`](Self::push_overwrite) replaces the oldest one.
///
/// The capacity is always a power of two, so that indices are computed with a
/// mask instead of a division.
pub struct RingBuffer<T, S: Storage<T>> {
    /// The free-running index of the oldest element. The slot of an index is
    /// the index modulo the capacity.
    head: usize,

    /// The free-running index of the slot where the next element is pushed.
    /// The elements are in the `tail - head` slots following `head`.
    tail: usize,

    storage: S,
    _marker: PhantomData<T>,
}

// SAFETY: A shared reference to a ring buffer only gives shared references to
// its elements, and cannot modify the buffer: sharing it between threads is
// safe if sharing its elements is. The ring buffer is not `Sync` on its own
// only because its slots are `UnsafeCell`s, which are only written through
// `&mut self`. `S` needs no bound because `Storage` is sealed and its
// implementations only give their slots: a storage with interior mutability
// behind `&self` would require revisiting this implementation.
unsafe impl<T: Sync, S: Storage<T>> Sync for RingBuffer<T, S> {}

impl<T, const N: usize> RingBuffer<T, Array<T, N>> {
    /// Creates an empty ring buffer of capacity `N`, without allocating
    /// memory.
    ///
    /// # Panics
    ///
    /// Fails to compile if `N` is not a power of two.
    #[must_use]
    pub const fn new() -> Self {
        Self::from_storage(Array::new())
    }
}

impl<T, const N: usize> Default for RingBuffer<T, Array<T, N>> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "alloc")]
impl<T> RingBuffer<T, Box<[Slot<T>]>> {
    /// Creates an empty ring buffer whose storage of `capacity` elements is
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

impl<'a, T> RingBuffer<T, &'a mut [Slot<T>]> {
    /// Creates an empty ring buffer that stores its elements in `buffer`. The
    /// elements still in the ring buffer are dropped with it.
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

impl<T, S: Storage<T>> RingBuffer<T, S> {
    /// Creates an empty ring buffer from a storage whose length is a power of
    /// two.
    const fn from_storage(storage: S) -> Self {
        Self {
            head: 0,
            tail: 0,
            storage,
            _marker: PhantomData,
        }
    }

    /// Returns the maximum number of elements of the ring buffer.
    #[inline]
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.storage.slots().len()
    }

    /// Returns the number of elements in the ring buffer.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.tail.wrapping_sub(self.head)
    }

    /// Returns true if the ring buffer contains no element.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.head == self.tail
    }

    /// Returns true if the ring buffer contains `capacity` elements.
    #[inline]
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.len() == self.capacity()
    }

    /// Returns a pointer to the slot of the free-running index `index`.
    #[inline]
    fn slot(&self, index: usize) -> *mut T {
        // SAFETY: The index is masked, so it is within the storage.
        unsafe { storage::base(&self.storage).add(index & (self.capacity() - 1)) }
    }

    /// Splits the `len` slots starting at the free-running index `start` into
    /// the two contiguous parts of the storage they occupy, returned as raw
    /// slices.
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

    /// Appends an element at the end of the ring buffer. If the ring buffer is
    /// full, the element is given back in the error.
    ///
    /// # Errors
    ///
    /// Returns `Err(value)` if the ring buffer is full.
    #[inline]
    pub fn push(&mut self, value: T) -> Result<(), T> {
        if self.is_full() {
            return Err(value);
        }
        // SAFETY: The ring buffer is not full, so the slot of `tail` is free.
        unsafe { self.slot(self.tail).write(value) };
        self.tail = self.tail.wrapping_add(1);
        Ok(())
    }

    /// Appends an element at the end of the ring buffer. If the ring buffer is
    /// full, its oldest element is removed to make room and returned.
    #[inline]
    pub fn push_overwrite(&mut self, value: T) -> Option<T> {
        if self.is_full() {
            // The slot of `tail` is the slot of the oldest element.
            // SAFETY: The ring buffer is full, so this slot is initialized.
            let oldest = unsafe { self.slot(self.tail).replace(value) };
            self.head = self.head.wrapping_add(1);
            self.tail = self.tail.wrapping_add(1);
            Some(oldest)
        } else {
            // SAFETY: The ring buffer is not full, so the slot of `tail` is
            // free.
            unsafe { self.slot(self.tail).write(value) };
            self.tail = self.tail.wrapping_add(1);
            None
        }
    }

    /// Removes and returns the oldest element of the ring buffer, if any.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        if self.is_empty() {
            return None;
        }
        // SAFETY: The ring buffer is not empty, so the slot of `head` is
        // initialized, and it is considered free once `head` is moved.
        let value = unsafe { self.slot(self.head).read() };
        self.head = self.head.wrapping_add(1);
        Some(value)
    }

    /// Returns the oldest element of the ring buffer, if any.
    #[inline]
    #[must_use]
    pub fn peek(&self) -> Option<&T> {
        self.get(0)
    }

    /// Returns a mutable reference to the oldest element of the ring buffer,
    /// if any.
    #[inline]
    pub fn peek_mut(&mut self) -> Option<&mut T> {
        self.get_mut(0)
    }

    /// Returns the element at the given position, 0 being the oldest element.
    #[inline]
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&T> {
        if index >= self.len() {
            return None;
        }
        // SAFETY: The slot is one of the `len` initialized slots.
        Some(unsafe { &*self.slot(self.head.wrapping_add(index)) })
    }

    /// Returns a mutable reference to the element at the given position, 0
    /// being the oldest element.
    #[inline]
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        if index >= self.len() {
            return None;
        }
        // SAFETY: The slot is one of the `len` initialized slots, and the ring
        // buffer is borrowed mutably.
        Some(unsafe { &mut *self.slot(self.head.wrapping_add(index)) })
    }

    /// Removes and drops all the elements of the ring buffer.
    pub fn clear(&mut self) {
        let len = self.len();
        self.consume(len);
    }

    /// Returns the elements of the ring buffer, from the oldest to the newest,
    /// as two slices: the second one is not empty only when the elements wrap
    /// around the end of the storage.
    #[must_use]
    pub fn as_slices(&self) -> (&[T], &[T]) {
        let (first, second) = self.parts(self.head, self.len());
        // SAFETY: The parts contain the initialized elements, which stay
        // borrowed as long as the ring buffer.
        unsafe { (&*first, &*second) }
    }

    /// Returns the elements of the ring buffer, from the oldest to the newest,
    /// as two mutable slices: the second one is not empty only when the
    /// elements wrap around the end of the storage.
    pub fn as_mut_slices(&mut self) -> (&mut [T], &mut [T]) {
        let (first, second) = self.parts(self.head, self.len());
        // SAFETY: The parts contain the initialized elements, do not overlap,
        // and the ring buffer is borrowed mutably.
        unsafe { (&mut *first, &mut *second) }
    }

    /// Returns an iterator over the elements, from the oldest to the newest.
    pub fn iter(&self) -> Iter<'_, T> {
        let (first, second) = self.as_slices();
        Iter {
            first: first.iter(),
            second: second.iter(),
        }
    }

    /// Returns an iterator over mutable references to the elements, from the
    /// oldest to the newest.
    pub fn iter_mut(&mut self) -> IterMut<'_, T> {
        let (first, second) = self.as_mut_slices();
        IterMut {
            first: first.iter_mut(),
            second: second.iter_mut(),
        }
    }

    /// Returns an iterator that removes the elements, from the oldest to the
    /// newest. The elements not consumed by the iterator are dropped with it.
    pub fn drain(&mut self) -> Drain<'_, T, S> {
        Drain { ring: self }
    }

    /// Returns the free slots of the ring buffer, in the order they will be
    /// filled, as two slices: the second one is not empty only when the free
    /// slots wrap around the end of the storage.
    ///
    /// Elements written there are added to the ring buffer with
    /// [`commit`](Self::commit), which allows filling the ring buffer without
    /// an intermediate copy (e.g. directly from a device).
    pub fn free_slices_mut(&mut self) -> (&mut [MaybeUninit<T>], &mut [MaybeUninit<T>]) {
        let (first, second) = self.parts(self.tail, self.capacity() - self.len());
        // SAFETY: The parts contain the free slots, do not overlap, and the
        // ring buffer is borrowed mutably. `MaybeUninit<T>` has the same layout
        // as `T`.
        unsafe { (&mut *(first as *mut [_]), &mut *(second as *mut [_])) }
    }

    /// Adds the first `count` free slots to the elements of the ring buffer,
    /// after they were written through [`free_slices_mut`](Self::free_slices_mut).
    ///
    /// # Safety
    ///
    /// The first `count` free slots (in the order of `free_slices_mut`) must
    /// have been initialized.
    ///
    /// # Panics
    ///
    /// Panics if `count` is greater than the number of free slots.
    #[track_caller]
    pub unsafe fn commit(&mut self, count: usize) {
        assert!(
            count <= self.capacity() - self.len(),
            "cannot commit more elements than free slots"
        );
        self.tail = self.tail.wrapping_add(count);
    }

    /// Removes and drops the `count` oldest elements of the ring buffer, e.g.
    /// after reading them through [`as_slices`](Self::as_slices).
    ///
    /// # Panics
    ///
    /// Panics if `count` is greater than the number of elements.
    #[track_caller]
    pub fn consume(&mut self, count: usize) {
        assert!(
            count <= self.len(),
            "cannot consume more elements than the ring buffer contains"
        );
        let (first, second) = self.parts(self.head, count);
        // The elements are removed before being dropped: if a drop panics,
        // the remaining elements are leaked instead of being dropped twice.
        self.head = self.head.wrapping_add(count);
        // SAFETY: The parts contain `count` initialized elements, which are
        // no longer part of the ring buffer.
        unsafe {
            ptr::drop_in_place(first);
            ptr::drop_in_place(second);
        }
    }
}

impl<T: Copy, S: Storage<T>> RingBuffer<T, S> {
    /// Appends as many elements of `values` as there are free slots, in at
    /// most two copies. Returns the number of elements appended.
    pub fn push_slice(&mut self, values: &[T]) -> usize {
        let count = values.len().min(self.capacity() - self.len());
        let (first, second) = self.parts(self.tail, count);
        // SAFETY: The parts are free slots, which do not overlap `values`
        // since the ring buffer is borrowed mutably, and together contain
        // `count` slots.
        unsafe { copy_in(values, first, second) };
        self.tail = self.tail.wrapping_add(count);
        count
    }

    /// Removes the oldest elements into `out`, as many as fit, in at most two
    /// copies. Returns the number of elements removed.
    pub fn pop_slice(&mut self, out: &mut [T]) -> usize {
        let count = out.len().min(self.len());
        let (first, second) = self.parts(self.head, count);
        // SAFETY: The parts contain `count` initialized elements, which do not
        // overlap `out` since it is borrowed mutably.
        unsafe { copy_out(first, second, out) };
        self.head = self.head.wrapping_add(count);
        count
    }
}

/// Copies the first elements of `values` into the slots of `first` then
/// `second`.
///
/// # Safety
///
/// `first` and `second` must be valid for writes, must not overlap `values`,
/// and `values` must contain at least as many elements as both parts.
#[inline]
pub(crate) unsafe fn copy_in<T: Copy>(values: &[T], first: *mut [T], second: *mut [T]) {
    debug_assert!(values.len() >= first.len() + second.len());
    // SAFETY: Guaranteed by the caller.
    unsafe {
        ptr::copy_nonoverlapping(values.as_ptr(), first.cast::<T>(), first.len());
        ptr::copy_nonoverlapping(
            values.as_ptr().add(first.len()),
            second.cast::<T>(),
            second.len(),
        );
    }
}

/// Copies the elements of `first` then `second` into the beginning of `out`.
///
/// # Safety
///
/// `first` and `second` must be valid for reads, must contain initialized
/// elements, must not overlap `out`, and `out` must have room for both parts.
#[inline]
pub(crate) unsafe fn copy_out<T: Copy>(first: *mut [T], second: *mut [T], out: &mut [T]) {
    debug_assert!(out.len() >= first.len() + second.len());
    // SAFETY: Guaranteed by the caller.
    unsafe {
        ptr::copy_nonoverlapping(first.cast::<T>(), out.as_mut_ptr(), first.len());
        ptr::copy_nonoverlapping(
            second.cast::<T>(),
            out.as_mut_ptr().add(first.len()),
            second.len(),
        );
    }
}

impl<T, S: Storage<T>> Drop for RingBuffer<T, S> {
    fn drop(&mut self) {
        self.clear();
    }
}

impl<T: fmt::Debug, S: Storage<T>> fmt::Debug for RingBuffer<T, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<'a, T, S: Storage<T>> IntoIterator for &'a RingBuffer<T, S> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, T, S: Storage<T>> IntoIterator for &'a mut RingBuffer<T, S> {
    type Item = &'a mut T;
    type IntoIter = IterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

/// An iterator over the elements of a [`RingBuffer`], from the oldest to the
/// newest. Created by [`RingBuffer::iter`].
#[derive(Clone)]
pub struct Iter<'a, T> {
    first: slice::Iter<'a, T>,
    second: slice::Iter<'a, T>,
}

impl<'a, T> Iterator for Iter<'a, T> {
    type Item = &'a T;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.first.next().or_else(|| self.second.next())
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.first.len() + self.second.len();
        (len, Some(len))
    }
}

impl<T> DoubleEndedIterator for Iter<'_, T> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        self.second.next_back().or_else(|| self.first.next_back())
    }
}

impl<T> ExactSizeIterator for Iter<'_, T> {}
impl<T> FusedIterator for Iter<'_, T> {}

/// An iterator over mutable references to the elements of a [`RingBuffer`],
/// from the oldest to the newest. Created by [`RingBuffer::iter_mut`].
pub struct IterMut<'a, T> {
    first: slice::IterMut<'a, T>,
    second: slice::IterMut<'a, T>,
}

impl<'a, T> Iterator for IterMut<'a, T> {
    type Item = &'a mut T;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.first.next().or_else(|| self.second.next())
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.first.len() + self.second.len();
        (len, Some(len))
    }
}

impl<T> DoubleEndedIterator for IterMut<'_, T> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        self.second.next_back().or_else(|| self.first.next_back())
    }
}

impl<T> ExactSizeIterator for IterMut<'_, T> {}
impl<T> FusedIterator for IterMut<'_, T> {}

/// An iterator removing the elements of a [`RingBuffer`], from the oldest to
/// the newest. The elements not consumed are dropped with the iterator.
/// Created by [`RingBuffer::drain`].
pub struct Drain<'a, T, S: Storage<T>> {
    ring: &'a mut RingBuffer<T, S>,
}

impl<T, S: Storage<T>> Iterator for Drain<'_, T, S> {
    type Item = T;

    #[inline]
    fn next(&mut self) -> Option<T> {
        self.ring.pop()
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.ring.len(), Some(self.ring.len()))
    }
}

impl<T, S: Storage<T>> ExactSizeIterator for Drain<'_, T, S> {}
impl<T, S: Storage<T>> FusedIterator for Drain<'_, T, S> {}

impl<T, S: Storage<T>> Drop for Drain<'_, T, S> {
    fn drop(&mut self) {
        self.ring.clear();
    }
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;
    use core::mem::MaybeUninit;
    use std::rc::Rc;

    #[cfg(feature = "alloc")]
    use super::HeapRing;
    use super::{ArrayRing, SliceRing};

    /// An element counting how many times it was dropped.
    struct Counted(Rc<Cell<usize>>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    /// Returns a ring buffer whose free-running indices are close to
    /// `usize::MAX`, to test their wrapping.
    fn near_overflow<const N: usize>() -> ArrayRing<u32, N> {
        let mut ring = ArrayRing::new();
        ring.head = usize::MAX - 2;
        ring.tail = usize::MAX - 2;
        ring
    }

    #[test]
    fn new_ring_is_empty() {
        let ring = ArrayRing::<u32, 8>::new();
        assert_eq!(ring.capacity(), 8);
        assert_eq!(ring.len(), 0);
        assert!(ring.is_empty());
        assert!(!ring.is_full());
        assert_eq!(ring.peek(), None);
    }

    #[test]
    fn elements_are_popped_in_order() {
        let mut ring = ArrayRing::<u32, 4>::new();
        for round in 0..10 {
            for i in 0..3 {
                ring.push(round * 10 + i).unwrap();
            }
            for i in 0..3 {
                assert_eq!(ring.pop(), Some(round * 10 + i));
            }
            assert_eq!(ring.pop(), None);
        }
    }

    #[test]
    fn full_ring_rejects_new_elements() {
        let mut ring = ArrayRing::<u32, 4>::new();
        for i in 0..4 {
            ring.push(i).unwrap();
        }
        assert!(ring.is_full());
        assert_eq!(ring.push(4), Err(4));
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), [0, 1, 2, 3]);
    }

    #[test]
    fn push_overwrite_replaces_the_oldest_element() {
        let mut ring = ArrayRing::<u32, 4>::new();
        for i in 0..4 {
            assert_eq!(ring.push_overwrite(i), None);
        }
        assert_eq!(ring.push_overwrite(4), Some(0));
        assert_eq!(ring.push_overwrite(5), Some(1));
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), [2, 3, 4, 5]);
        assert_eq!(ring.len(), 4);
    }

    #[test]
    fn indices_wrap_around_usize() {
        let mut ring = near_overflow::<4>();
        for i in 0..100 {
            ring.push(i).unwrap();
            ring.push(i + 1000).unwrap();
            assert_eq!(ring.len(), 2);
            assert_eq!(ring.pop(), Some(i));
            assert_eq!(ring.pop(), Some(i + 1000));
        }
        assert!(ring.is_empty());
    }

    #[test]
    fn get_and_peek_access_the_elements_by_age() {
        let mut ring = near_overflow::<4>();
        for i in 0..4 {
            ring.push(i).unwrap();
        }
        assert_eq!(ring.peek(), Some(&0));
        assert_eq!(ring.get(3), Some(&3));
        assert_eq!(ring.get(4), None);
        *ring.peek_mut().unwrap() = 10;
        *ring.get_mut(2).unwrap() = 12;
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), [10, 1, 12, 3]);
    }

    #[test]
    fn iterators_work_in_both_directions() {
        let mut ring = ArrayRing::<u32, 8>::new();
        // Make the elements wrap around the end of the storage.
        for i in 0..6 {
            ring.push(i).unwrap();
        }
        for _ in 0..4 {
            ring.pop();
        }
        for i in 6..12 {
            ring.push(i).unwrap();
        }
        let iter = ring.iter();
        assert_eq!(iter.len(), 8);
        assert_eq!(
            iter.copied().collect::<Vec<_>>(),
            (4..12).collect::<Vec<_>>()
        );
        assert_eq!(
            ring.iter().rev().copied().collect::<Vec<_>>(),
            (4..12).rev().collect::<Vec<_>>()
        );
        for value in &mut ring {
            *value *= 2;
        }
        assert_eq!(
            ring.iter_mut().rev().map(|v| *v).collect::<Vec<_>>(),
            (4..12).rev().map(|v| v * 2).collect::<Vec<_>>()
        );
    }

    #[test]
    fn as_slices_splits_at_the_end_of_the_storage() {
        let mut ring = ArrayRing::<u32, 4>::new();
        assert_eq!(ring.as_slices(), (&[][..], &[][..]));
        for i in 0..3 {
            ring.push(i).unwrap();
        }
        assert_eq!(ring.as_slices(), (&[0, 1, 2][..], &[][..]));
        ring.pop();
        ring.pop();
        ring.push(3).unwrap();
        ring.push(4).unwrap();
        assert_eq!(ring.as_slices(), (&[2, 3][..], &[4][..]));
        let (first, second) = ring.as_mut_slices();
        first[0] = 20;
        second[0] = 40;
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), [20, 3, 40]);
    }

    #[test]
    fn slices_are_copied_in_and_out() {
        let mut ring = ArrayRing::<u8, 8>::new();
        assert_eq!(ring.push_slice(b"abcde"), 5);
        let mut out = [0; 3];
        assert_eq!(ring.pop_slice(&mut out), 3);
        assert_eq!(&out, b"abc");
        // Wraps around the end of the storage, and only fills the free slots.
        assert_eq!(ring.push_slice(b"fghijklmn"), 6);
        assert!(ring.is_full());
        let mut out = [0; 16];
        assert_eq!(ring.pop_slice(&mut out), 8);
        assert_eq!(&out[..8], b"defghijk");
        assert!(ring.is_empty());
        assert_eq!(ring.pop_slice(&mut out), 0);
    }

    #[test]
    fn free_slots_are_committed_without_copy() {
        let mut ring = ArrayRing::<u8, 4>::new();
        ring.push_slice(b"abc");
        ring.consume(2);
        let (first, second) = ring.free_slices_mut();
        assert_eq!((first.len(), second.len()), (1, 2));
        first[0].write(b'd');
        second[0].write(b'e');
        // SAFETY: The first two free slots were written.
        unsafe { ring.commit(2) };
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), b"cde");
    }

    #[test]
    #[should_panic(expected = "cannot consume")]
    fn consuming_too_many_elements_panics() {
        let mut ring = ArrayRing::<u8, 4>::new();
        ring.push(1).unwrap();
        ring.consume(2);
    }

    #[test]
    #[should_panic(expected = "cannot commit")]
    fn committing_too_many_elements_panics() {
        let mut ring = ArrayRing::<u8, 4>::new();
        ring.push_slice(b"abc");
        // SAFETY: Panics before committing anything.
        unsafe { ring.commit(2) };
    }

    #[test]
    fn drain_removes_all_the_elements() {
        let drops = Rc::new(Cell::new(0));
        let mut ring = ArrayRing::<Counted, 4>::new();
        for _ in 0..4 {
            ring.push(Counted(Rc::clone(&drops))).map_err(drop).unwrap();
        }
        let mut drain = ring.drain();
        assert_eq!(drain.len(), 4);
        drop(drain.next());
        assert_eq!(drops.get(), 1);
        drop(drain);
        assert_eq!(drops.get(), 4);
        assert!(ring.is_empty());
    }

    #[test]
    fn every_element_is_dropped_exactly_once() {
        let drops = Rc::new(Cell::new(0));
        {
            let mut ring = ArrayRing::<Counted, 4>::new();
            for _ in 0..6 {
                // The two oldest elements are evicted and dropped.
                drop(ring.push_overwrite(Counted(Rc::clone(&drops))));
            }
            assert_eq!(drops.get(), 2);
            drop(ring.pop());
            assert_eq!(drops.get(), 3);
            ring.consume(1);
            assert_eq!(drops.get(), 4);
            // The two remaining elements are dropped with the ring buffer.
        }
        assert_eq!(drops.get(), 6);
    }

    #[test]
    #[cfg(feature = "alloc")]
    fn heap_storage_has_the_given_capacity() {
        let mut ring = HeapRing::<String>::with_capacity(16);
        assert_eq!(ring.capacity(), 16);
        for i in 0..20 {
            ring.push_overwrite(i.to_string());
        }
        assert_eq!(ring.peek().map(String::as_str), Some("4"));
        assert_eq!(ring.len(), 16);
    }

    #[test]
    #[cfg(feature = "alloc")]
    #[should_panic(expected = "power of two")]
    fn heap_storage_rejects_other_capacities() {
        let _ = HeapRing::<u8>::with_capacity(12);
    }

    #[test]
    #[cfg(feature = "alloc")]
    #[should_panic(expected = "power of two")]
    fn heap_storage_rejects_an_empty_capacity() {
        let _ = HeapRing::<u8>::with_capacity(0);
    }

    #[test]
    fn borrowed_storage_uses_the_given_slice() {
        let drops = Rc::new(Cell::new(0));
        let mut buffer = [const { MaybeUninit::uninit() }; 8];
        {
            let mut ring = SliceRing::from_slice(&mut buffer);
            assert_eq!(ring.capacity(), 8);
            for _ in 0..3 {
                ring.push(Counted(Rc::clone(&drops))).map_err(drop).unwrap();
            }
        }
        assert_eq!(drops.get(), 3);
    }

    #[test]
    #[should_panic(expected = "power of two")]
    fn borrowed_storage_rejects_other_lengths() {
        let mut buffer = [MaybeUninit::<u8>::uninit(); 6];
        let _ = SliceRing::from_slice(&mut buffer);
    }

    #[test]
    fn ring_can_be_a_static() {
        static RING: ArrayRing<u32, 16> = ArrayRing::new();
        assert_eq!(RING.capacity(), 16);
        assert!(RING.is_empty());
    }

    #[test]
    fn debug_lists_the_elements() {
        let mut ring = ArrayRing::<u32, 4>::new();
        ring.push(1).unwrap();
        ring.push(2).unwrap();
        assert_eq!(format!("{ring:?}"), "[1, 2]");
    }
}
