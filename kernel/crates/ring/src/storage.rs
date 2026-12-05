//! The memory where the elements of a ring buffer are stored.
//!
//! A ring buffer does not care where its slots live: inline (in a `static` or
//! on the stack), on the heap or in memory borrowed from someone else. The
//! [`Storage`] trait abstracts these three cases, and is implemented by:
//! - [`Array`]: a fixed-size array, whose capacity is known at compile time.
//! - `Box<[Slot<T>]>`: a slice allocated on the heap, whose capacity is chosen
//!   at runtime (with the `alloc` feature).
//! - `&mut [Slot<T>]`: a slice borrowed from the caller.
//!
//! The trait is sealed: the ring buffers rely on the storage always giving the
//! same slots, which is guaranteed by these implementations.
use core::{cell::UnsafeCell, mem::MaybeUninit, ptr};

#[cfg(feature = "alloc")]
use alloc::boxed::Box;

/// A slot of a ring buffer, which may contain an element or not.
///
/// The slots are wrapped in an [`UnsafeCell`] so that the lock-free ring
/// buffers can write into them through a shared reference. `UnsafeCell` and
/// `MaybeUninit` are both `repr(transparent)`, so a slot has the same layout as
/// a `T`, and a slice of initialized slots can be seen as a slice of `T`.
pub type Slot<T> = UnsafeCell<MaybeUninit<T>>;

mod sealed {
    /// Prevents the implementation of [`super::Storage`] outside this crate.
    pub trait Sealed {}
}

/// The memory where the elements of a ring buffer are stored. See the
/// [module documentation](self) for the available storages.
pub trait Storage<T>: sealed::Sealed {
    /// Returns the slots of the storage. The same slots (same address and same
    /// length) are returned on every call.
    fn slots(&self) -> &[Slot<T>];
}

/// An inline storage of `N` slots, where `N` must be a power of two. It does
/// not allocate memory, and can be created in a `const` context (e.g. for a
/// `static` ring buffer).
pub struct Array<T, const N: usize>([Slot<T>; N]);

impl<T, const N: usize> Array<T, N> {
    /// Creates a storage of `N` empty slots.
    ///
    /// # Panics
    ///
    /// Fails to compile if `N` is not a power of two (0 is not).
    #[must_use]
    pub const fn new() -> Self {
        const {
            assert!(
                N.is_power_of_two(),
                "the capacity of a ring buffer must be a power of two"
            );
        };
        Self([const { UnsafeCell::new(MaybeUninit::uninit()) }; N])
    }
}

impl<T, const N: usize> Default for Array<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const N: usize> sealed::Sealed for Array<T, N> {}

impl<T, const N: usize> Storage<T> for Array<T, N> {
    #[inline]
    fn slots(&self) -> &[Slot<T>] {
        &self.0
    }
}

#[cfg(feature = "alloc")]
impl<T> sealed::Sealed for Box<[Slot<T>]> {}

#[cfg(feature = "alloc")]
impl<T> Storage<T> for Box<[Slot<T>]> {
    #[inline]
    fn slots(&self) -> &[Slot<T>] {
        self
    }
}

impl<T> sealed::Sealed for &mut [Slot<T>] {}

impl<T> Storage<T> for &mut [Slot<T>] {
    #[inline]
    fn slots(&self) -> &[Slot<T>] {
        self
    }
}

/// Allocates `capacity` empty slots on the heap.
///
/// # Panics
///
/// Panics if `capacity` is not a power of two.
#[cfg(feature = "alloc")]
#[track_caller]
pub(crate) fn heap<T>(capacity: usize) -> Box<[Slot<T>]> {
    assert_capacity(capacity);
    let slots = Box::<[T]>::new_uninit_slice(capacity);
    // SAFETY: `Slot<T>` is a `repr(transparent)` wrapper around
    // `MaybeUninit<T>`, so both slices have the same layout, and the box keeps
    // the same allocation.
    unsafe { Box::from_raw(Box::into_raw(slots) as *mut [Slot<T>]) }
}

/// Converts a slice of uninitialized elements into slots.
///
/// # Panics
/// Panics if the length of `buffer` is not a power of two.
#[track_caller]
pub(crate) fn borrowed<T>(buffer: &mut [MaybeUninit<T>]) -> &mut [Slot<T>] {
    assert_capacity(buffer.len());
    // SAFETY: `Slot<T>` is a `repr(transparent)` wrapper around
    // `MaybeUninit<T>`, so both slices have the same layout. The returned
    // slice borrows `buffer` mutably, like `Cell::from_mut` does.
    unsafe { &mut *(ptr::from_mut(buffer) as *mut [Slot<T>]) }
}

/// Checks that the capacity of a ring buffer is a power of two.
///
/// # Panics
/// Panics if `capacity` is not a power of two (0 is not).
#[track_caller]
fn assert_capacity(capacity: usize) {
    assert!(
        capacity.is_power_of_two(),
        "the capacity of a ring buffer must be a power of two (got {capacity})"
    );
}

/// Returns a pointer to the first slot of the storage, as a pointer to `T`.
///
/// Writing through this pointer is allowed even though it comes from a shared
/// reference, since the slots are [`UnsafeCell`]s.
#[inline]
pub(crate) fn base<T, S: Storage<T>>(storage: &S) -> *mut T {
    UnsafeCell::raw_get(storage.slots().as_ptr()).cast::<T>()
}

/// Splits `len` consecutive slots starting at the free-running index `start`
/// into the two contiguous parts of the storage they occupy. Returns the
/// offset of the first part in the storage and the lengths of both parts: the
/// second part, if not empty, starts at the beginning of the storage.
///
/// `capacity` must be a power of two, and `len` at most `capacity`.
#[inline]
pub(crate) fn split(capacity: usize, start: usize, len: usize) -> (usize, usize, usize) {
    debug_assert!(len <= capacity);
    let offset = start & (capacity - 1);
    let first = len.min(capacity - offset);
    (offset, first, len - first)
}
