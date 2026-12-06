use arrayvec::ArrayVec;

use crate::arch::addr::{AllMemory, PAGE_SIZE, Physical};

/// A memory map describes the layout of physical memory.
#[derive(Debug, Clone)]
pub struct MemoryMap {
    /// A list of memory regions that describe the layout of physical memory.
    pub regions: ArrayVec<Region, { Self::MAX_REGIONS }>,

    /// The last physical address of RAM. This is used to determine the maximum
    /// physical address that the kernel can use for memory management.
    pub last_regular_address: Physical<AllMemory>,
}

impl MemoryMap {
    /// The maximum number of memory regions that can be stored in the memory
    /// map. If the memory map contains more regions than this, the kernel will
    /// panic. The default value should be large enough to accommodate most
    /// memory maps without wasting too much memory.
    const MAX_REGIONS: usize = 64;

    /// Creates a new empty memory map.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            regions: ArrayVec::new(),
            last_regular_address: Physical::new(0),
        }
    }

    /// Takes a block of `size` bytes aligned on `align` from the first free
    /// region large enough to contain it, and returns its physical address.
    /// The block is then part of a region of kernel memory. Returns `None` if
    /// no free region is large enough.
    ///
    /// # Panics
    /// Panics if the memory map is full and the block cannot be recorded.
    pub fn allocate(&mut self, size: usize, align: usize) -> Option<Physical<AllMemory>> {
        // Find a free memory region that can accommodate the requested block of
        // memory with the required alignment, and update the region to reflect
        // the allocated block (first-fit).
        let free_entry = self
            .regions
            .iter_mut()
            .filter(|entry| entry.kind == MemoryKind::Free)
            .find(|entry| {
                let aligned_start = entry.start.align_up(align);
                entry.end >= aligned_start + size
            })?;

        let start = free_entry.start.align_up(align);
        let block_start = free_entry.start;
        let block_end = start + size;
        free_entry.start = block_end;

        // Find a used memory region that is adjacent to the free region to not
        // lose track of it in the memory map. If there is no such region, we
        // add a new entry to the memory map to represent the allocated block as
        // a used region, otherwise we just extend the existing region to cover
        // the allocated block.
        let used_entry = self
            .regions
            .iter_mut()
            .filter(|entry| entry.kind == MemoryKind::Kernel)
            .find(|entry| entry.end == block_start);

        if let Some(entry) = used_entry {
            entry.end = block_end;
        } else {
            self.regions.push(Region {
                start: block_start,
                end: block_end,
                kind: MemoryKind::Kernel,
            });
        }

        Some(start)
    }

    /// Reduces the free memory regions to page-aligned blocks to ensure that
    /// partially used pages are not accidentally flagged as free memory, which
    /// could lead to memory corruption if the kernel tries to allocate from
    /// those regions later on.
    pub fn trim_free_regions(&mut self) {
        self.regions
            .iter_mut()
            .filter(|entry| entry.kind == MemoryKind::Free)
            .for_each(|entry| {
                entry.start = entry.start.align_up(PAGE_SIZE);
                entry.end = entry.end.align_down(PAGE_SIZE);
            });

        // A free region that does not contain a whole page ends up with its
        // start after its end: it contains no usable memory and is removed.
        self.regions
            .retain(|entry| entry.kind != MemoryKind::Free || entry.start < entry.end);
    }
}

/// A memory region describes a contiguous range of physical memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub start: Physical<AllMemory>,
    pub end: Physical<AllMemory>,
    pub kind: MemoryKind,
}

impl Region {
    /// Returns the length of the region in bytes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.end.as_usize() - self.start.as_usize()
    }

    /// Returns `true` if the region is empty, i.e. its length is zero.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The kind of memory region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryKind {
    /// The region does not contain any meaningful data and can be reclaimed
    /// and used for general-purpose allocations.
    Free,

    /// The region contains the kernel and its data structures. The region is
    /// still regular memory, but cannot be used for allocations.
    Kernel,

    /// The region is reserved for hardware devices and cannot be used for
    /// general-purpose allocations.
    Reserved,

    /// The region is poisoned and cannot be used for any purpose. This is
    /// used to mark regions that are damaged or do not belong to any
    /// other memory kind.
    Poisoned,
}

impl MemoryKind {
    /// Returns `true` if the memory kind represents regular memory that can be
    /// used for general-purpose allocations. This includes both `Free` and
    /// `Kernel` memory kinds.
    #[must_use]
    pub const fn is_regular(&self) -> bool {
        matches!(self, Self::Free | Self::Kernel)
    }

    /// Returns `true` if the memory kind represents a free region.
    #[must_use]
    pub const fn is_free(&self) -> bool {
        matches!(self, Self::Free)
    }

    /// Returns `true` if the memory kind represents a region that contains the
    /// kernel and its data structures.
    #[must_use]
    pub const fn is_kernel(&self) -> bool {
        matches!(self, Self::Kernel)
    }

    /// Returns `true` if the memory kind represents a reserved region.
    #[must_use]
    pub const fn is_reserved(&self) -> bool {
        matches!(self, Self::Reserved)
    }

    /// Returns `true` if the memory kind represents a poisoned region.
    #[must_use]
    pub const fn is_poisoned(&self) -> bool {
        matches!(self, Self::Poisoned)
    }
}

/// Tests of the memory map, a list of regions `[start, end)` of physical
/// memory with their kind, used by the boot memory allocator.
///
/// Expected behaviors of the boot allocation: blocks come from free memory
/// only, are aligned as requested and never overlap, and are then reported as
/// used by the kernel. Once trimmed, the memory map only reports whole free
/// pages (a partially used page must never be handed to the page allocator),
/// with well-formed regions (`start <= end`).
#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::{MemoryKind, MemoryMap, Region};
    use crate::{
        arch::addr::{AllMemory, PAGE_SIZE, Physical},
        test::ktest,
    };

    fn region(start: usize, end: usize, kind: MemoryKind) -> Region {
        Region {
            start: Physical::<AllMemory>::new(start),
            end: Physical::<AllMemory>::new(end),
            kind,
        }
    }

    #[ktest]
    fn region_length_is_end_minus_start() {
        assert_eq!(region(0x1000, 0x3000, MemoryKind::Free).len(), 0x2000);
        assert!(!region(0x1000, 0x3000, MemoryKind::Free).is_empty());
        assert!(region(0x1000, 0x1000, MemoryKind::Free).is_empty());
    }

    #[ktest]
    fn memory_kinds() {
        use MemoryKind::*;
        let kinds = [Free, Kernel, Reserved, Poisoned];
        // Each kind answers true to its own predicate only.
        for kind in kinds {
            assert_eq!(kind.is_free(), kind == Free);
            assert_eq!(kind.is_kernel(), kind == Kernel);
            assert_eq!(kind.is_reserved(), kind == Reserved);
            assert_eq!(kind.is_poisoned(), kind == Poisoned);
        }
        // Regular memory is RAM: free memory and memory used by the kernel.
        assert!(Free.is_regular() && Kernel.is_regular());
        assert!(!Reserved.is_regular() && !Poisoned.is_regular());
    }

    #[ktest]
    fn empty_memory_map() {
        let map = MemoryMap::empty();
        assert!(map.regions.is_empty());
        assert_eq!(map.last_regular_address.as_usize(), 0);
    }

    /// A memory map similar to the one of a PC, with an odd free region that does
    /// not contain a whole page.
    fn memory_map() -> MemoryMap {
        let mut map = MemoryMap::empty();
        map.regions
            .push(region(0x0000, 0x1000, MemoryKind::Reserved));
        map.regions.push(region(0x1000, 0x9_F000, MemoryKind::Free));
        map.regions
            .push(region(0x9_F000, 0x10_0000, MemoryKind::Reserved));
        map.regions
            .push(region(0x10_0000, 0x20_0000, MemoryKind::Kernel));
        map.regions
            .push(region(0x20_0000, 0x80_0000, MemoryKind::Free));
        map.regions
            .push(region(0x80_0800, 0x80_0F00, MemoryKind::Free));
        map.last_regular_address = Physical::new(0x80_0F00);
        map
    }

    /// Allocates a block and returns its physical range.
    fn allocate(map: &mut MemoryMap, size: usize, align: usize) -> core::ops::Range<usize> {
        let start = map
            .allocate(size, align)
            .expect("Not enough memory")
            .as_usize();
        start..start + size
    }

    fn free_regions(map: &MemoryMap) -> impl Iterator<Item = &Region> {
        map.regions
            .iter()
            .filter(|region| region.kind == MemoryKind::Free)
    }

    #[ktest]
    fn allocations_come_from_free_memory_and_are_aligned() {
        let original = memory_map();
        let mut map = original.clone();
        for (size, align) in [(1, 1), (100, 8), (3000, 64), (5000, PAGE_SIZE), (8, 16)] {
            let range = allocate(&mut map, size, align);
            assert_eq!(range.start % align, 0, "Allocation not aligned on {align}");
            assert!(
                free_regions(&original)
                    .any(|r| r.start.as_usize() <= range.start && range.end <= r.end.as_usize()),
                "Allocation {range:#x?} outside of the free memory"
            );
        }
    }

    #[ktest]
    fn allocations_do_not_overlap() {
        let mut map = memory_map();
        let ranges: Vec<_> = (1..50)
            .map(|i| allocate(&mut map, i * 37, 1 << (i % 6)))
            .collect();
        for (i, a) in ranges.iter().enumerate() {
            for b in &ranges[i + 1..] {
                assert!(
                    a.end <= b.start || b.end <= a.start,
                    "{a:#x?} and {b:#x?} overlap"
                );
            }
        }
    }

    #[ktest]
    fn large_allocation_uses_a_large_enough_region() {
        let mut map = memory_map();
        // Larger than the first free region (0x9E000 bytes).
        let range = allocate(&mut map, 0x10_0000, PAGE_SIZE);
        assert!(range.start >= 0x20_0000 && range.end <= 0x80_0000);
    }

    #[ktest]
    fn allocation_larger_than_the_free_memory_fails() {
        let mut map = memory_map();
        assert!(map.allocate(0x100_0000, 8).is_none());
    }

    #[ktest]
    fn allocated_memory_is_used_by_the_kernel() {
        let mut map = memory_map();
        let ranges: Vec<_> = [(10, 8), (PAGE_SIZE + 1, PAGE_SIZE), (64, 64)]
            .into_iter()
            .map(|(size, align)| allocate(&mut map, size, align))
            .collect();
        map.trim_free_regions();

        for range in ranges {
            assert!(
                map.regions.iter().any(|r| r.kind == MemoryKind::Kernel
                    && r.start.as_usize() <= range.start
                    && range.end <= r.end.as_usize()),
                "Allocation {range:#x?} not reported as used by the kernel"
            );
            assert!(
                free_regions(&map)
                    .all(|r| range.end <= r.start.as_usize() || r.end.as_usize() <= range.start),
                "Allocation {range:#x?} still reported as free"
            );
        }
    }

    #[ktest]
    fn trimming_removes_the_free_regions_without_a_whole_page() {
        let mut map = MemoryMap::empty();
        map.regions.push(region(0x1100, 0x1F00, MemoryKind::Free));
        map.regions.push(region(0x3000, 0x3000, MemoryKind::Free));
        map.regions.push(region(0x5100, 0x6000, MemoryKind::Free));
        map.regions
            .push(region(0x8000, 0x8000, MemoryKind::Reserved));
        map.regions.push(region(0x9000, 0xA000, MemoryKind::Free));
        map.trim_free_regions();

        // Only the free region that contains a whole page is kept, and the
        // other kinds of regions are left as they are.
        assert_eq!(
            map.regions.as_slice(),
            [
                region(0x8000, 0x8000, MemoryKind::Reserved),
                region(0x9000, 0xA000, MemoryKind::Free),
            ]
        );
    }

    #[ktest]
    fn trimmed_free_regions_are_well_formed_whole_pages() {
        let mut map = memory_map();
        let _ = allocate(&mut map, 123, 8);
        map.trim_free_regions();
        for region in free_regions(&map) {
            assert!(
                region.start <= region.end,
                "Malformed free region {:#x} - {:#x}",
                region.start.as_usize(),
                region.end.as_usize()
            );
            assert!(region.start.is_aligned(PAGE_SIZE) && region.end.is_aligned(PAGE_SIZE));
        }
    }
}
