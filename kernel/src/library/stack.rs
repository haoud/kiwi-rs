//! A generic stack: a block of memory reserved to be used as a stack, for
//! example the kernel stack of a thread or the dedicated stack on which the
//! CPU handles an exception.
//!
//! The memory of a stack is never initialized: the code that runs on it writes
//! before it reads, so zeroing it would only waste time.
use core::mem::MaybeUninit;

use alloc::boxed::Box;

use super::align::{Alignment, Natural};

/// A stack of `SIZE` elements of type `T`, aligned on the alignment of `T` or
/// on the alignment of `A` if it is larger. By default ([`Natural`]), there is
/// no alignment constraint beyond the one of `T`.
///
/// A stack grows downwards: its [`top`](Self::top) is its highest address,
/// one element past its end, and its [`bottom`](Self::bottom) its lowest.
///
/// The top of a stack is as aligned as its bottom: the size of the stack in
/// bytes must be a multiple of the alignment of the stack. This, and the fact
/// that the stack is not empty, are checked at compile time when a stack is
/// created.
///
/// A CPU stack is usually a stack of bytes with an explicit alignment, such as
/// `Stack<u8, 16384, PageAligned>`. On `x86_64`, the stack pointer must be
/// aligned on at least 16 bytes (`Align<16>`).
#[repr(C)]
pub struct Stack<T, const SIZE: usize, A: Alignment = Natural> {
    _align: [A; 0],
    data: [MaybeUninit<T>; SIZE],
}

impl<T, const SIZE: usize, A: Alignment> Stack<T, SIZE, A> {
    /// The number of elements of the stack.
    pub const LEN: usize = SIZE;

    /// The size of the stack, in bytes.
    pub const SIZE: usize = SIZE * core::mem::size_of::<T>();

    /// The alignment of the stack, in bytes: the largest of the alignment of
    /// `T` and of `A`.
    pub const ALIGN: usize = core::mem::align_of::<Self>();

    /// Checks at compile time that the stack is valid. It is evaluated by each
    /// function that creates a stack, so the check fails at the compilation of
    /// the code that creates an invalid stack.
    ///
    /// This cannot be done with `static_assertions`: its macros expand to an
    /// item (`const _: ... = ...;`), which cannot use the generic parameters of
    /// the stack. An associated constant can, and is only evaluated for the
    /// stacks that are actually created.
    const VALID: () = {
        assert!(Self::SIZE != 0, "A stack cannot be empty");
        assert!(
            Self::SIZE.is_multiple_of(Self::ALIGN),
            "The size of a stack must be a multiple of its alignment"
        );
    };

    /// Creates a new stack, with uninitialized memory.
    #[must_use]
    pub const fn new() -> Self {
        let () = Self::VALID;
        Self {
            _align: [],
            data: [const { MaybeUninit::uninit() }; SIZE],
        }
    }

    /// Allocates a new stack on the heap, with uninitialized memory. Unlike
    /// `Box::new(Stack::new())`, the `Stack` will directly be allocated on
    /// the heap, without first being created on the stack, avoiding stack
    /// overflow for large `Stack`s.
    #[must_use]
    pub fn new_boxed() -> Box<Self> {
        let () = Self::VALID;
        // SAFETY: A stack only contains `MaybeUninit<T>` and a zero-length
        // array of alignment markers, which do not need to be initialized: an
        // uninitialized stack is a valid stack.
        unsafe { Box::<Self>::new_uninit().assume_init() }
    }

    /// Returns a pointer to the top of the stack, its highest address: one
    /// element past the end of the stack. It is the initial value of the
    /// stack pointer of a stack that grows downwards.
    #[must_use]
    pub fn top(&self) -> *const T {
        self.data.as_ptr_range().end.cast()
    }

    /// Returns a mutable pointer to the top of the stack. See [`Self::top`].
    #[must_use]
    pub fn top_mut(&mut self) -> *mut T {
        self.data.as_mut_ptr_range().end.cast()
    }

    /// Returns a pointer to the bottom of the stack, its lowest address.
    #[must_use]
    pub fn bottom(&self) -> *const T {
        self.data.as_ptr().cast()
    }

    /// Returns true if the address is inside the stack, between its bottom
    /// (included) and its top (excluded).
    #[must_use]
    pub fn contains(&self, address: usize) -> bool {
        (self.bottom().addr()..self.top().addr()).contains(&address)
    }
}

impl<T, const SIZE: usize, A: Alignment> Default for Stack<T, SIZE, A> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const SIZE: usize, A: Alignment> core::fmt::Debug for Stack<T, SIZE, A> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Stack")
            .field("bottom", &self.bottom())
            .field("top", &self.top())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        library::align::{Align, PageAligned},
        test::ktest,
    };

    use super::Stack;

    #[ktest]
    fn stack_has_the_alignment_of_its_elements_by_default() {
        assert_eq!(Stack::<u8, 64>::ALIGN, 1);
        assert_eq!(Stack::<u64, 8>::ALIGN, core::mem::align_of::<u64>());
        assert_eq!(Stack::<u128, 4>::ALIGN, core::mem::align_of::<u128>());
    }

    #[ktest]
    fn stack_has_the_largest_alignment() {
        assert_eq!(Stack::<u8, 64, Align<16>>::ALIGN, 16);
        assert_eq!(Stack::<u8, 4096, PageAligned>::ALIGN, 4096);
        // The marker cannot lower the alignment of the elements.
        assert_eq!(
            Stack::<u128, 4, crate::library::align::Natural>::ALIGN,
            core::mem::align_of::<u128>()
        );
    }

    #[ktest]
    fn page_aligned_stack_is_aligned_on_a_page() {
        let stack = Stack::<u8, { 2 * 4096 }, PageAligned>::new_boxed();
        assert!(stack.bottom().addr().is_multiple_of(4096));
        assert!(stack.top().addr().is_multiple_of(4096));
    }

    #[ktest]
    fn stack_spans_its_size() {
        let mut stack = Stack::<u64, 32, Align<16>>::new_boxed();
        assert_eq!(Stack::<u64, 32, Align<16>>::SIZE, 256);
        assert_eq!(stack.top().addr() - stack.bottom().addr(), 256);
        assert_eq!(stack.top_mut().cast_const(), stack.top());
        assert_eq!(core::mem::size_of::<Stack<u64, 32, Align<16>>>(), 256);
    }

    #[ktest]
    fn stack_contains_only_its_own_addresses() {
        let stack = Stack::<u8, 64, Align<16>>::new();
        assert!(stack.contains(stack.bottom().addr()));
        assert!(stack.contains(stack.top().addr() - 1));
        assert!(!stack.contains(stack.top().addr()));
        assert!(!stack.contains(stack.bottom().addr() - 1));
    }
}
