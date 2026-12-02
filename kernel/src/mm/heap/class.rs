//! Size classes of the kernel heap and their shared free lists.
//!
//! Every small allocation is rounded up to a power of two between
//! [`MIN_SIZE`] and [`MAX_SIZE`] bytes: its size class. Each class has a free
//! list shared by all the CPUs, refilled with pages taken from the buddy
//! allocator when it runs empty. Since a page is carved into objects of the
//! same size, starting at its first byte, an object is always aligned on its
//! own size: any alignment up to the size of the class is honoured for free.
//!
//! The free lists are only used by the per-CPU caches (see `cache.rs`), which
//! exchange objects with them by batches.
//!
//! Pages given to a class are never returned to the buddy allocator: a freed
//! object stays in the free list of its class and is reused by the next
//! allocation of the same class.
//!
//! TODO: Give the pages that only contain free objects back to the buddy
//! allocator. Otherwise, a peak of allocations of a single class can leave the
//! other classes and the large allocations without memory.
use core::{
    alloc::Layout,
    ptr::NonNull,
    sync::atomic::{AtomicUsize, Ordering},
};

use static_assertions::const_assert;

use crate::{
    arch::{self, addr::PAGE_SIZE},
    library::lock::spin::Spinlock,
    mm::buddy,
};

/// The size of the smallest size class, in bytes. It must be large enough to
/// store a [`FreeObject`] in a free object.
pub const MIN_SIZE: usize = 16;

/// The size of the largest size class, in bytes. Larger allocations are
/// served directly by the buddy allocator.
pub const MAX_SIZE: usize = 2048;

/// The number of size classes: one for each power of two between
/// [`MIN_SIZE`] and [`MAX_SIZE`].
pub const COUNT: usize = (MAX_SIZE.trailing_zeros() - MIN_SIZE.trailing_zeros()) as usize + 1;

const_assert!(MIN_SIZE.is_power_of_two());
const_assert!(MAX_SIZE.is_power_of_two());
const_assert!(MIN_SIZE >= size_of::<FreeObject>());
const_assert!(MAX_SIZE <= PAGE_SIZE);

/// A size class of the kernel heap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SizeClass(u8);

impl SizeClass {
    /// All the size classes, from the smallest to the largest.
    pub const ALL: [Self; COUNT] = {
        let mut classes = [Self(0); COUNT];
        let mut index = 0;
        while index < COUNT {
            // There are less than 256 classes (see `from_layout`).
            #[allow(clippy::cast_possible_truncation)]
            {
                classes[index] = Self(index as u8);
            }
            index += 1;
        }
        classes
    };

    /// Returns the smallest size class that can hold an object with the given
    /// layout, or `None` if the layout is too large for any size class and
    /// must be served by the buddy allocator.
    #[must_use]
    pub const fn from_layout(layout: Layout) -> Option<Self> {
        // A power of two greater than or equal to the alignment is a multiple
        // of it, so rounding the largest of the two is enough.
        let size = if layout.size() > layout.align() {
            layout.size()
        } else {
            layout.align()
        };

        if size > MAX_SIZE {
            return None;
        }

        let size = if size < MIN_SIZE { MIN_SIZE } else { size };
        let shift = size.next_power_of_two().trailing_zeros() - MIN_SIZE.trailing_zeros();

        // The shift is at most `COUNT - 1`, which always fits in a `u8`.
        #[allow(clippy::cast_possible_truncation)]
        Some(Self(shift as u8))
    }

    /// Returns the index of this size class, between 0 and `COUNT - 1`.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Returns the size in bytes of the objects of this size class.
    #[must_use]
    pub const fn size(self) -> usize {
        MIN_SIZE << self.0
    }
}

/// A free object, used as a node of the intrusive free list of its class:
/// the link to the next free object is stored in the free object itself.
struct FreeObject {
    next: Option<NonNull<FreeObject>>,
}

/// An intrusive singly linked list of free objects of the same size class.
struct FreeList {
    head: Option<NonNull<FreeObject>>,
}

/// SAFETY: The free list owns the free objects it links, which are not used
/// by anything else: it can be moved to another CPU with them.
unsafe impl Send for FreeList {}

impl FreeList {
    /// Creates an empty free list.
    const fn new() -> Self {
        Self { head: None }
    }

    /// Removes an object from the free list and returns it, or returns `None`
    /// if the list is empty.
    fn pop(&mut self) -> Option<NonNull<u8>> {
        let object = self.head?;

        // SAFETY: The objects of the list are valid, aligned and owned by the
        // list, as required by `push`.
        self.head = unsafe { object.as_ref().next };
        Some(object.cast())
    }

    /// Adds a free object to the free list.
    ///
    /// # Safety
    /// The object must be at least [`MIN_SIZE`] bytes large, aligned on
    /// [`MIN_SIZE`] bytes, and no longer used by anything else: the list
    /// takes its ownership and overwrites its first bytes.
    unsafe fn push(&mut self, object: NonNull<u8>) {
        let object = object.cast::<FreeObject>();
        object.write(FreeObject { next: self.head });
        self.head = Some(object);
    }
}

/// The free lists of all the size classes, shared by all the CPUs.
static FREE_LISTS: [Spinlock<FreeList>; COUNT] = [const { Spinlock::new(FreeList::new()) }; COUNT];

/// The number of bytes taken from the buddy allocator by the size classes.
static RESERVED: AtomicUsize = AtomicUsize::new(0);

/// Returns the number of bytes taken from the buddy allocator by all the size
/// classes, free objects included.
#[must_use]
pub fn reserved() -> usize {
    RESERVED.load(Ordering::Relaxed)
}

/// Returns the number of free objects in the shared free list of the given
/// class, without the objects kept in the caches of the CPUs. This walks the
/// whole list with its lock held, so it should only be used for debugging.
#[must_use]
pub fn free_objects(class: SizeClass) -> usize {
    let list = FREE_LISTS[class.index()].lock();
    let mut count = 0;
    let mut current = list.head;
    while let Some(object) = current {
        // SAFETY: The objects of the list are valid, aligned and owned by the
        // list, which is locked.
        current = unsafe { object.as_ref().next };
        count += 1;
    }
    count
}

/// Takes up to `count` free objects of the given class and gives them one by
/// one to `sink`. The class takes a new page from the buddy allocator if it
/// has no free object left. Returns the number of objects given, which is
/// only lower than `count` if the system is out of memory.
pub fn take(class: SizeClass, count: usize, mut sink: impl FnMut(NonNull<u8>)) -> usize {
    let mut list = FREE_LISTS[class.index()].lock();
    for given in 0..count {
        if list.head.is_none() && !grow(class, &mut list) {
            return given;
        }
        // The list has at least one object: either it was not empty, or
        // `grow` has just added the objects of a new page to it.
        let object = list.pop().unwrap();
        sink(object);
    }
    count
}

/// Gives back free objects of the given class to its shared free list.
///
/// # Safety
/// Every object must have been taken from the same class with [`take`], and
/// must no longer be used by anything else.
pub unsafe fn give(class: SizeClass, objects: impl IntoIterator<Item = NonNull<u8>>) {
    let mut list = FREE_LISTS[class.index()].lock();
    for object in objects {
        // SAFETY: The object belongs to this class (guaranteed by the caller),
        // so it is large enough and aligned enough to hold a `FreeObject`.
        unsafe { list.push(object) };
    }
}

/// Takes a page from the buddy allocator and carves it into free objects of
/// the given class, added to `list`. Returns false if the buddy allocator has
/// no page left.
fn grow(class: SizeClass, list: &mut FreeList) -> bool {
    let Some(physical) = buddy::allocate(buddy::Order::new(0), buddy::AllocationFlags::KERNEL)
    else {
        return false;
    };
    let page = arch::page::translate(physical).expect("heap page outside of the HHDM");
    RESERVED.fetch_add(PAGE_SIZE, Ordering::Relaxed);

    for offset in (0..PAGE_SIZE).step_by(class.size()) {
        // SAFETY: The page has just been allocated and is only used by this
        // class. Each object is inside the page, and is aligned on the size
        // of the class since the page is aligned on `PAGE_SIZE`.
        unsafe {
            list.push(NonNull::new_unchecked(page.as_mut_ptr::<u8>().add(offset)));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use crate::test::ktest;
    use core::alloc::Layout;

    use super::{COUNT, MAX_SIZE, MIN_SIZE, SizeClass};

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    #[ktest]
    fn every_small_size_has_a_class_large_enough() {
        for size in 1..=MAX_SIZE {
            let class = SizeClass::from_layout(layout(size, 1)).expect("No class");
            assert!(class.size() >= size, "{size} bytes in {class:?}");
            assert!(class.size() >= MIN_SIZE && class.size() <= MAX_SIZE);
        }
    }

    #[ktest]
    fn less_than_half_of_an_object_is_wasted() {
        for size in MIN_SIZE..=MAX_SIZE {
            let class = SizeClass::from_layout(layout(size, 1)).expect("No class");
            assert!(class.size() < 2 * size, "{size} bytes in {class:?}");
        }
    }

    #[ktest]
    fn objects_are_a_multiple_of_the_alignment() {
        // The objects of a class follow each other from the start of a page,
        // so they are aligned if their size is a multiple of the alignment.
        for shift in 0..=MAX_SIZE.trailing_zeros() {
            for size in [1, 24, 100, 1000, MAX_SIZE] {
                let align = 1 << shift;
                let class = SizeClass::from_layout(layout(size, align)).expect("No class");
                assert!(class.size() >= size);
                assert_eq!(class.size() % align, 0, "{size} bytes aligned on {align}");
            }
        }
    }

    #[ktest]
    fn large_layouts_have_no_class() {
        assert_eq!(SizeClass::from_layout(layout(MAX_SIZE + 1, 1)), None);
        assert_eq!(SizeClass::from_layout(layout(24, 2 * MAX_SIZE)), None);
    }

    #[ktest]
    fn class_indexes_are_valid_and_grow_with_the_size() {
        let mut previous = 0;
        for size in 1..=MAX_SIZE {
            let class = SizeClass::from_layout(layout(size, 1)).expect("No class");
            assert!(class.index() < COUNT);
            assert!(class.index() >= previous);
            previous = class.index();
        }
        assert_eq!(previous, COUNT - 1, "Some classes are never used");
    }
}
