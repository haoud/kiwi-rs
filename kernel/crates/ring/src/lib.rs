//! Ring buffers: first-in, first-out queues of bounded capacity, stored in a
//! circular buffer, that never allocate memory after their creation.
//!
//! Two kinds of ring buffers are provided:
//! - [`RingBuffer`]: accessed through `&mut self` by a single owner, or
//!   behind a lock. It offers the richest API: access by position,
//!   iterators, overwriting of the oldest elements, and direct access to its
//!   contents and its free slots as slices.
//! - [`Spsc`]: shared between a single producer and a single consumer, which
//!   never take a lock nor wait for each other. It is meant to pass data
//!   between an interrupt handler and a task, or between two processors.
//!
//! Both can store their elements in any [`Storage`]:
//!
//! | Storage                     | Ring buffer        | SPSC queue       | Capacity     |
//! |-----------------------------|--------------------|------------------|--------------|
//! | [`Array`] (inline)          | [`ArrayRing`]      | [`ArraySpsc`]    | compile time |
//! | `Box<[Slot<T>]>` (heap)     | `HeapRing`         | `HeapSpsc`       | runtime      |
//! | `&mut [Slot<T>]` (borrowed) | [`SliceRing`]      | `Spsc::from_slice` | runtime    |
//!
//! The inline ring buffers are created with `const fn`s, so they can be used
//! in `static`s. The heap storage requires the `alloc` feature.
//!
//! # Performance
//!
//! The capacity is always a power of two: the slot of an element is found
//! with a mask instead of a division. The indices are free-running (they only
//! wrap around `usize::MAX`), so the whole capacity is usable and the number
//! of elements is the difference of the two indices. In a [`Spsc`], each side
//! keeps its index on its own cache line, and a cached copy of the index of
//! the other side, so that it rarely reads the cache line of the other side.
//!
//! # Example
//!
//! ```
//! use ring::{ArrayRing, ArraySpsc};
//!
//! // A ring buffer keeping the last 4 values.
//! let mut history = ArrayRing::<u32, 4>::new();
//! for value in 0..6 {
//!     history.push_overwrite(value);
//! }
//! assert_eq!(history.iter().copied().collect::<Vec<_>>(), [2, 3, 4, 5]);
//!
//! // A queue filled by an interrupt handler and emptied by a task.
//! static BYTES: ArraySpsc<u8, 256> = ArraySpsc::new();
//! BYTES.producer().unwrap().push_slice(b"hello");
//! let mut received = [0; 8];
//! let count = BYTES.consumer().unwrap().pop_slice(&mut received);
//! assert_eq!(&received[..count], b"hello");
//! ```
//!
//! TODO: run the tests under Miri in the continuous integration, to check the
//! `unsafe` code of the crate (aliasing, uninitialized memory, data races).
#![cfg_attr(not(test), no_std)]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod ring;
pub mod spsc;
pub mod storage;

#[cfg(feature = "alloc")]
pub use ring::HeapRing;
pub use ring::{ArrayRing, RingBuffer, SliceRing};
#[cfg(feature = "alloc")]
pub use spsc::HeapSpsc;
pub use spsc::{ArraySpsc, Consumer, Producer, Spsc};
pub use storage::{Array, Slot, Storage};
