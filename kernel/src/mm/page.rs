use core::{cell::UnsafeCell, ops::Range};

use macros::init;

use crate::{
    arch::{
        self,
        addr::{AllMemory, PAGE_SIZE, Physical},
    },
    library::lock::spin::Spinlock,
    mm::{buddy, page},
};

/// Represents the state of a physical page in the system. Depending on the
/// state of the page, it may contain additional metadata about its usage.
///
/// This structure should be kept as small and packed as possible to minimize
/// the memory overhead of the metadata table, created for each physical page
/// in the system. Currently, the size of this structure is 16 bytes, therefore
/// the total memory overhead of the metadata table is around 0.40% of the
/// total physical memory.
#[derive(Debug, Clone)]
pub enum Page {
    /// The page is free and is the head of a contiguous block of pages
    /// owned by the buddy allocator.
    FreeBuddyBlockHead { order: buddy::Order },

    /// The page is used and is the head of a contiguous block of pages
    /// allocated by the buddy allocator. It contains the order of the
    /// block and metadata about the usage of the block.
    UsedBuddyBlockHead {
        order: buddy::Order,
        usage: UsageMetadata,
    },

    /// The page is used by the kernel or the user.
    Used { usage: UsageMetadata },

    /// The page belongs to a contiguous block of pages of the buddy allocator,
    /// allocated or not. The page itself does not contain any metadata, and it
    /// should refer to the head page
    BuddyBlockPage,

    /// The page is used by the kernel and shouldn't be used for any purpose.
    /// This is used to mark pages that are damaged or for pages that we do
    /// not have any information about their state during the boot.
    Poisoned,

    /// The page is reserved by the hardware and cannot be used for general
    /// purpose memory allocation. This is used to mark pages that are reserved
    /// by the hardware, such as the memory-mapped I/O regions.
    Reserved,
}

impl Page {
    /// Returns a mutable reference to the usage metadata of the page. If the
    /// page does not have usage metadata, returns `None`.
    #[must_use]
    pub fn usage_mut(&mut self) -> Option<&mut UsageMetadata> {
        match self {
            Self::UsedBuddyBlockHead { usage, .. } | Self::Used { usage } => Some(usage),
            _ => None,
        }
    }

    /// Returns a reference to the usage metadata of the page. If the page does
    /// not have usage metadata, returns `None`.
    #[must_use]
    pub fn usage(&self) -> Option<&UsageMetadata> {
        match self {
            Self::UsedBuddyBlockHead { usage, .. } | Self::Used { usage } => Some(usage),
            _ => None,
        }
    }

    /// Changes the state of the page to the new state. This is a convenience
    /// method that allows changing the state of the page more easily depending
    /// of the context.
    pub fn change_state(&mut self, new_state: Self) {
        *self = new_state;
    }
}

/// Metadata about the usage of a used physical page. This is used to track how
/// many entities are currently using the page, and whether the page is used by
/// the kernel or the user.
#[derive(Debug, Clone)]
pub struct UsageMetadata {
    /// Whether the page is used by the kernel or the user.
    kernel: bool,

    /// The number of entities currently using the page. This is used to track
    /// how many entities are currently using the page, and to determine when a
    /// page can be safely freed or reused.
    counter: u16,
}

impl UsageMetadata {
    /// Creates a new usage metadata with a usage count of zero.
    #[must_use]
    pub const fn free(kernel: bool) -> Self {
        Self { kernel, counter: 0 }
    }

    /// Creates a new usage metadata with a usage count of one.
    #[must_use]
    pub const fn used(kernel: bool) -> Self {
        Self { kernel, counter: 1 }
    }

    /// Increases the usage count of the page by one. This is used to track
    /// how many entities are currently using the page.
    ///
    /// # Counter overflow
    /// If the usage count reaches `u16::MAX`, it will not be increased further
    /// to avoid overflow. In this case, the page will be considered pinned in
    /// memory to prevent use-after-free bugs, and a warning will be logged to
    /// indicate that the usage count has overflowed and it will not possible
    /// to modify the usage count of the page anymore. This is a safety measure
    /// to prevent undefined behavior in case of usage count overflow at the
    /// cost of a memory leak.
    pub fn retain(&mut self) {
        self.counter = self.counter.saturating_add(1);
        if self.counter == u16::MAX {
            log::warn!(
                "Page usage count overflowed: \
                page pinned in memory to avoid use-after-free bugs"
            );
        }
    }

    /// Decreases the usage count of the page by one, and returns `true` if
    /// the usage count has reached zero, indicating that the page is no longer
    /// in use.
    ///
    /// # Panics
    /// Panics if the usage count is already zero, indicating a bug in the code
    /// that is trying to dispose a page that is not in use.
    pub fn dispose(&mut self) -> bool {
        if self.counter == 0 {
            panic!("Disposing a page with zero usage count");
        } else if self.counter != u16::MAX {
            self.counter -= 1;
        }
        self.counter == 0
    }

    /// Returns whether the page is pinned in memory due to usage count
    /// overflow. Pinned pages can still be used normally, but will never
    /// be freed since we lose the ability to track their usage count.
    #[must_use]
    pub const fn is_pinned(&self) -> bool {
        self.counter == u16::MAX
    }

    /// Returns whether the page is used by the kernel or the user.
    #[must_use]
    pub const fn is_kernel(&self) -> bool {
        self.kernel
    }

    /// Returns whether the page is used by the user or the kernel.
    #[must_use]
    pub const fn is_user(&self) -> bool {
        !self.kernel
    }
}

/// Represents a count of physical pages in the system.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Count(pub usize);

impl Count {
    /// Creates a page count from a page count.
    #[must_use]
    pub const fn from_pages(pages: usize) -> Self {
        Self(pages)
    }

    /// Creates a page count from a range of physical addresses, rounding
    /// up to the nearest page boundary.
    #[must_use]
    pub const fn from_range(range: Range<Physical<AllMemory>>) -> Self {
        Self::from_bytes(range.end.as_usize() - range.start.as_usize())
    }

    /// Creates a page count from a byte count, rounding up to the nearest
    /// page boundary.
    #[must_use]
    pub const fn from_bytes(bytes: usize) -> Self {
        Self(bytes.div_ceil(arch::addr::PAGE_SIZE))
    }

    /// Converts the page count to a byte count
    #[must_use]
    pub const fn to_bytes(&self) -> usize {
        self.0 * arch::addr::PAGE_SIZE
    }

    /// Converts the page count to a kibibyte count, rounding down to the
    /// nearest kibibyte.
    #[must_use]
    pub const fn to_kibibytes(&self) -> usize {
        self.to_bytes() / 1024
    }

    /// Converts the page count to a mebibyte count, rounding down to the
    /// nearest mebibyte.
    #[must_use]
    pub const fn to_mebibytes(&self) -> usize {
        self.to_kibibytes() / 1024
    }

    /// Converts the page count to a gibibyte count, rounding down to the
    /// nearest gibibyte.
    #[must_use]
    pub const fn to_gibibytes(&self) -> usize {
        self.to_mebibytes() / 1024
    }
}

impl core::fmt::Display for Count {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl core::ops::Add for Count {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self(self.0 + rhs.0)
    }
}

impl core::ops::Add<usize> for Count {
    type Output = Self;

    fn add(self, rhs: usize) -> Self::Output {
        Self(self.0 + rhs)
    }
}

impl core::ops::AddAssign for Count {
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl core::ops::AddAssign<usize> for Count {
    fn add_assign(&mut self, rhs: usize) {
        self.0 += rhs;
    }
}

impl core::ops::Sub for Count {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        Self(self.0 - rhs.0)
    }
}

impl core::ops::Sub<usize> for Count {
    type Output = Self;

    fn sub(self, rhs: usize) -> Self::Output {
        Self(self.0 - rhs)
    }
}

impl core::ops::SubAssign for Count {
    fn sub_assign(&mut self, rhs: Self) {
        self.0 -= rhs.0;
    }
}

impl core::ops::SubAssign<usize> for Count {
    fn sub_assign(&mut self, rhs: usize) {
        self.0 -= rhs;
    }
}

impl From<usize> for Count {
    fn from(value: usize) -> Self {
        Self(value)
    }
}

/// Statistics about the physical pages in the system.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct PagesStatistics {
    /// The total number of physical pages in the system.
    pub total: page::Count,

    /// The number of free physical pages in the system.
    pub free: page::Count,

    /// The number of physical pages used by the kernel.
    pub kernel: page::Count,

    /// The number of reserved physical pages in the system.
    pub reserved: page::Count,

    /// The number of poisoned physical pages in the system.
    pub poisoned: page::Count,
}

impl PagesStatistics {
    /// Prints the statistics in a human-readable format to the kernel console.
    pub fn print_debug(&self) {
        log::debug!(
            "Physical memory: {} KiB total, {} KiB free, {} KiB used by kernel, \
        {} KiB reserved, {} KiB poisoned",
            self.total.to_kibibytes(),
            self.free.to_kibibytes(),
            self.kernel.to_kibibytes(),
            self.reserved.to_kibibytes(),
            self.poisoned.to_kibibytes(),
        );
    }
}

/// The metadata table for physical pages. This is a global table that contains
/// metadata for each physical page in the system. To reduce the memory overhead
/// of the metadata table, we only store page metadata until the end of the last
/// regular address in the system, which is the highest address that can be used
/// for general-purpose memory allocation. There may exist valid physical pages
/// beyond this address, but they are reserved for special purposes (most likely
/// for memory-mapped devices) and they will not be usable for general-purpose
/// memory allocation, so we can safely ignore them.
#[derive(Debug)]
pub struct MetadataTable {
    table: UnsafeCell<&'static [Spinlock<Page>]>,
}

/// SAFETY: The metadata table slice is initialized during the kernel setup
/// phase and is not modified after that point. Therefore, considering that
/// I decided that the initialization code take responsibility for ensuring
/// that no undefined behavior occurs during the initialization phase, it is
/// safe to share the metadata table across threads without synchronization
/// after the setup phase is complete.
unsafe impl Sync for MetadataTable {}

impl MetadataTable {
    /// Creates an uninitialized metadata table.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            table: UnsafeCell::new(&[]),
        }
    }

    /// Initializes the metadata table by reclaiming the boot memory map and
    /// populating the table with metadata for each physical page.
    ///
    /// # Safety
    /// This function should only be called once during the kernel
    /// initialization.
    ///
    /// # Panics
    /// Panics if the boot memory map was already reclaimed.
    #[init]
    pub unsafe fn setup(&'static self) {
        let producer = || Spinlock::new(Page::Poisoned);
        let count = arch::boot::last_regular_address()
            .align_up(PAGE_SIZE)
            .frame_index()
            .value();

        // Allocate a slice of metadata entries for all physical pages in the
        // system then reclaim the boot memory map to populate the metadata for
        // each page in the system.
        let table = arch::boot::allocate_slice_from_fn(count, producer);
        let mmap = arch::boot::reclaim_memory();

        // Display the memory map for debugging purposes.
        log::debug!("Boot memory map:");
        for entry in &mmap.regions {
            log::debug!(
                "  {:#010x} - {:#010x}: {:?}",
                entry.start.as_usize(),
                entry.end.as_usize(),
                entry.kind,
            );
        }

        // Iterate over the memory map and update the metadata for each
        // physical page based on the memory kind of the region it belongs to.
        // Pages that do not belong to any region in the memory map will be
        // marked as poisoned and will not be usable for any purpose.
        for entry in &mmap.regions {
            for mut frame in table
                .iter_mut()
                .take(entry.end.frame_index().value())
                .skip(entry.start.frame_index().value())
                .map(|lock| lock.lock())
            {
                match entry.kind {
                    arch::mem::MemoryKind::Free => {
                        // Free pages are marked as a used buddy block head
                        // with an order of zero so the buddy allocator can
                        // be simply initialized by freeing all used buddy
                        // block head pages with an order of zero.
                        frame.change_state(Page::UsedBuddyBlockHead {
                            order: buddy::Order::new(0),
                            usage: UsageMetadata::used(false),
                        });
                    }
                    arch::mem::MemoryKind::Kernel => {
                        frame.change_state(Page::Used {
                            usage: UsageMetadata::used(true),
                        });
                    }
                    arch::mem::MemoryKind::Reserved => {
                        frame.change_state(Page::Reserved);
                    }
                    arch::mem::MemoryKind::Poisoned => {
                        frame.change_state(Page::Poisoned);
                    }
                }
            }
        }

        self.table.replace(table);
    }

    /// Get the metadata for the physical page at the given address. If the
    /// given address is out of bounds of the metadata table, returns `None`.
    #[must_use]
    pub fn try_from_address(&self, physical: Physical<AllMemory>) -> Option<&Spinlock<Page>> {
        self.table().get(physical.frame_index().value())
    }

    /// Get the metadata for the physical page at the given address.
    ///
    /// # Panics
    /// Panics if the given address is out of bounds of the metadata table.
    #[must_use]
    pub fn from_address(&self, physical: Physical<AllMemory>) -> &Spinlock<Page> {
        self.table()
            .get(physical.frame_index().value())
            .expect("Physical address out of bounds of the metadata table")
    }

    /// Returns a reference to the metadata table.
    #[must_use]
    pub fn table(&self) -> &'static [Spinlock<Page>] {
        // SAFETY: This is safe since the table slice is only modified
        // during the setup phase. After this phase, the table slice
        // is immutable and can be safely shared across threads without
        // synchronization.
        unsafe { &*self.table.get() }
    }

    /// Collects and returns statistics about the physical pages in the
    /// system. This function is slow and should not be called frequently
    /// since it needs to lock every page's metadata to collect accurate
    /// statistics.
    #[must_use]
    pub fn statistics(&self) -> PagesStatistics {
        let mut stats = PagesStatistics::default();
        for frame in self.table().iter().map(|lock| lock.lock()) {
            match &*frame {
                Page::FreeBuddyBlockHead { order } => stats.free += order.pages(),
                Page::UsedBuddyBlockHead { usage, order } => {
                    if usage.is_kernel() {
                        stats.kernel += order.pages();
                    }
                }
                Page::Used { usage } => {
                    if usage.is_kernel() {
                        stats.kernel += 1;
                    }
                }
                Page::Reserved => stats.reserved += 1,
                Page::Poisoned => stats.poisoned += 1,
                Page::BuddyBlockPage => (),
            }
        }
        stats.total = Count::from_pages(self.table().len());
        stats
    }
}

/// The global metadata table for physical pages.
static PAGE_METADATA: MetadataTable = MetadataTable::empty();

/// Initializes the page metadata table by reclaiming the boot memory map and
/// populating the table with metadata for each physical page.
///
/// # Safety
/// This function should only be called once during the kernel initialization.
#[init]
pub unsafe fn setup() {
    PAGE_METADATA.setup();
    PAGE_METADATA.statistics().print_debug();
}

/// Returns a reference to the global metadata table for physical pages.
#[must_use]
pub fn metadata() -> &'static MetadataTable {
    &PAGE_METADATA
}

/// Tests of the metadata of the physical pages (usage counters and page
/// counts).
///
/// A usage counter counts the users of a page: a page is free again when its
/// last user disposes of it. When the counter saturates, the page is pinned:
/// it can no longer be freed, which leaks it but prevents a use-after-free.
#[cfg(test)]
mod tests {
    use alloc::format;

    use super::{Count, Page, UsageMetadata};
    use crate::{
        arch::addr::{AllMemory, PAGE_SIZE, Physical},
        mm::buddy::Order,
    };

    #[test_case]
    fn new_usage_counters() {
        let free = UsageMetadata::free(true);
        assert!(free.is_kernel() && !free.is_user());
        let used = UsageMetadata::used(false);
        assert!(used.is_user() && !used.is_kernel());
        assert!(!free.is_pinned() && !used.is_pinned());
    }

    #[test_case]
    fn page_is_free_when_its_last_user_disposes_of_it() {
        let mut usage = UsageMetadata::used(true);
        usage.retain();
        usage.retain();
        assert!(!usage.dispose());
        assert!(!usage.dispose());
        assert!(usage.dispose(), "The last user did not free the page");
    }

    crate::should_panic!(disposing_of_an_unused_page_panics, {
        let mut usage = UsageMetadata::free(true);
        let _ = usage.dispose();
    });

    #[test_case]
    fn saturated_counter_pins_the_page_forever() {
        let mut usage = UsageMetadata::used(true);
        for _ in 0..u16::MAX as usize + 10 {
            usage.retain();
        }
        assert!(usage.is_pinned());
        for _ in 0..u16::MAX as usize + 10 {
            assert!(!usage.dispose(), "A pinned page was freed");
        }
        assert!(usage.is_pinned());
    }

    #[test_case]
    fn page_counter_pinned_exactly_when_saturated() {
        let mut usage = UsageMetadata::used(true);
        for _ in 1..u16::MAX - 1 {
            usage.retain();
        }
        assert!(!usage.is_pinned(), "Pinned one use before saturation");
        usage.retain();
        assert!(usage.is_pinned());
    }

    #[test_case]
    fn only_used_pages_have_usage_metadata() {
        let mut used = Page::Used {
            usage: UsageMetadata::used(true),
        };
        assert!(used.usage().is_some());
        used.usage_mut().unwrap().retain();

        let head = Page::UsedBuddyBlockHead {
            order: Order::new(2),
            usage: UsageMetadata::used(false),
        };
        assert!(head.usage().is_some_and(UsageMetadata::is_user));

        for page in [
            Page::FreeBuddyBlockHead {
                order: Order::new(0),
            },
            Page::BuddyBlockPage,
            Page::Poisoned,
            Page::Reserved,
        ] {
            assert!(page.usage().is_none());
        }
    }

    #[test_case]
    fn change_state_replaces_the_page() {
        let mut page = Page::Poisoned;
        page.change_state(Page::Reserved);
        assert!(matches!(page, Page::Reserved));
    }

    #[test_case]
    fn page_counts_round_up_partial_pages() {
        assert_eq!(Count::from_bytes(0), Count(0));
        assert_eq!(Count::from_bytes(1), Count(1));
        assert_eq!(Count::from_bytes(PAGE_SIZE), Count(1));
        assert_eq!(Count::from_bytes(PAGE_SIZE + 1), Count(2));
        let range = Physical::<AllMemory>::new(0x1000)..Physical::<AllMemory>::new(0x3001);
        assert_eq!(Count::from_range(range), Count(3));
    }

    #[test_case]
    fn page_counts_convert_to_binary_units() {
        let count = Count::from_pages(3 * 256 * 1024 + 300);
        assert_eq!(count.to_bytes(), count.0 * PAGE_SIZE);
        assert_eq!(Count(1).to_kibibytes(), 4);
        assert_eq!(Count(256).to_mebibytes(), 1);
        assert_eq!(Count(255).to_mebibytes(), 0);
        assert_eq!(count.to_gibibytes(), 3);
    }

    #[test_case]
    fn page_count_arithmetic() {
        let mut count = Count(10) + Count(5) + 1;
        assert_eq!(count, Count(16));
        count -= 6;
        count += Count(2);
        count -= Count(2);
        count += 1;
        assert_eq!(count - Count(1) - 10, Count(0));
        assert_eq!(Count::from(7), Count(7));
        assert_eq!(format!("{}", Count(42)), "42");
    }

    #[test_case]
    fn page_statistics_are_consistent() {
        let stats = super::metadata().statistics();
        assert!(stats.total.0 > 0, "No physical page at all");
        assert!(stats.free.0 > 0, "No free physical page after the boot");
        let accounted = stats.free.0 + stats.kernel.0 + stats.reserved.0 + stats.poisoned.0;
        assert!(
            accounted <= stats.total.0,
            "More pages accounted ({accounted}) than existing ({})",
            stats.total.0
        );
    }
}
