//! The kernel heap when the memory runs out.
//!
//! The expectations come from the contract of `core::alloc::GlobalAlloc`: an
//! allocation that cannot be satisfied returns a null pointer, without any
//! other consequence, and the memory freed can be allocated again.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(kernel::test::runner)]
#![reexport_test_harness_main = "test_main"]
// The tests panic when they fail: there is nothing to document.
#![allow(clippy::missing_panics_doc)]

extern crate alloc;

use alloc::alloc::{alloc, dealloc};
use core::{alloc::Layout, hint::black_box};

use kernel::test::ktest;

kernel::test_harness!();

/// Blocks of the same size, linked through their first bytes so that the list
/// itself does not need any memory.
struct Blocks {
    head: *mut *mut u8,
    count: usize,
    layout: Layout,
}

impl Blocks {
    fn new(size: usize) -> Self {
        Self {
            head: core::ptr::null_mut(),
            count: 0,
            layout: Layout::from_size_align(size, 16).unwrap(),
        }
    }

    /// Allocates blocks until the allocation fails.
    fn exhaust(&mut self) {
        loop {
            // SAFETY: The layout has a non-zero size.
            let pointer = black_box(unsafe { alloc(self.layout) });
            if pointer.is_null() {
                break;
            }
            #[allow(clippy::cast_ptr_alignment)]
            let node = pointer.cast::<*mut u8>();
            // SAFETY: The block is large enough and aligned for a pointer.
            unsafe { node.write(self.head.cast()) };
            self.head = node;
            self.count += 1;
        }
    }

    /// Frees at most `count` blocks.
    fn free(&mut self, count: usize) {
        for _ in 0..count {
            if self.head.is_null() {
                break;
            }
            let node = self.head;
            // SAFETY: The node was written by `exhaust`, and is freed with
            // the layout used to allocate it.
            unsafe {
                self.head = node.read().cast();
                dealloc(node.cast(), self.layout);
            }
            self.count -= 1;
        }
    }
}

// TODO: This test is not predictable, since the other CPUs may use the memory
// meanwhile: see `kernel::test`.
#[ktest]
fn large_exhaustion_is_reported_then_recovers() {
    let mut blocks = Blocks::new(1 << 20);
    blocks.exhaust();
    assert!(blocks.count >= 16, "Only {} MiB available", blocks.count);
    let count = blocks.count;
    blocks.free(usize::MAX);
    blocks.exhaust();
    assert_eq!(blocks.count, count, "Memory lost by the exhaustion");
    blocks.free(usize::MAX);
}
