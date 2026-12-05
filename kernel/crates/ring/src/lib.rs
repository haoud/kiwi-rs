//! Ring buffers: first-in, first-out queues of bounded capacity, stored in a
//! circular buffer, that never allocate memory after their creation.
//!
//! A [`RingBuffer`] is accessed through `&mut self` by a single owner, or
//! behind a lock. It offers access by position, iterators, overwriting of the
//! oldest elements, and direct access to its contents and its free slots as
//! slices.
//!
//! It can store its elements in any [`Storage`]:
//!
//! | Storage                     | Ring buffer        | Capacity     |
//! |-----------------------------|--------------------|--------------|
//! | [`Array`] (inline)          | [`ArrayRing`]      | compile time |
//! | `Box<[Slot<T>]>` (heap)     | `HeapRing`         | runtime      |
//! | `&mut [Slot<T>]` (borrowed) | [`SliceRing`]      | runtime      |
//!
//! The inline ring buffers are created with `const fn`s, so they can be used
//! in `static`s. The heap storage requires the `alloc` feature.
//!
//! # Performance
//!
//! The capacity is always a power of two: the slot of an element is found
//! with a mask instead of a division. The indices are free-running (they only
//! wrap around `usize::MAX`), so the whole capacity is usable and the number
//! of elements is the difference of the two indices.
//!
//! # Example
//!
//! ```
//! use ring::ArrayRing;
//!
//! // A ring buffer keeping the last 4 values.
//! let mut history = ArrayRing::<u32, 4>::new();
//! for value in 0..6 {
//!     history.push_overwrite(value);
//! }
//! assert_eq!(history.iter().copied().collect::<Vec<_>>(), [2, 3, 4, 5]);
//! ```
//!
//! TODO: run the tests under Miri in the continuous integration, to check the
//! `unsafe` code of the crate (aliasing, uninitialized memory, data races).
#![cfg_attr(not(test), no_std)]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod ring;
pub mod storage;

#[cfg(feature = "alloc")]
pub use ring::HeapRing;
pub use ring::{ArrayRing, RingBuffer, SliceRing};
pub use storage::{Array, Slot, Storage};
