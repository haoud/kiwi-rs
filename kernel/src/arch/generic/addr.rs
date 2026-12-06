//! This module defines types and functions for working with virtual and
//! physical addresses in a type-safe way.
use core::{
    ops::{Add, AddAssign, Sub, SubAssign},
    ptr::NonNull,
};

use crate::arch::frame;

/// The page size for the architecture. If the architecture supports multiple
/// page sizes, this should be the minimum page size allowed by the
/// architecture.
pub const PAGE_SIZE: usize = crate::arch::target::addr::PAGE_SIZE;

/// The number of bits to shift to get the page index from a virtual or physical
/// address. This is simply the base-2 logarithm of the page size, and is used
/// to rapidly convert between addresses and page indices.
pub const PAGE_SHIFT: usize = PAGE_SIZE.trailing_zeros() as usize;

/// A bitmask for the offset within a page.
pub const PAGE_MASK: usize = PAGE_SIZE - 1;

/// A physical address space. This is used to represent physical addresses and
/// to distinguish between different types of physical addresses (e.g. DMA
/// addresses, high memory addresses...).
pub trait PhysicalSpace: Copy + PartialEq + Eq + PartialOrd + Ord {
    const MIN: usize;
    const MAX: usize;
}

/// A virtual address space. This is used to distinguish between kernel and
/// user addresses, and to provide type safety when working with addresses.
pub trait VirtualSpace: Copy + PartialEq + Eq + PartialOrd + Ord {
    const MIN: usize;
    const MAX: usize;
}

/// All physical memory. This is used to represent physical addresses, and the
/// architecture-dependent code is responsible for implementing the
/// `PhysicalSpace` trait for this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AllMemory {}

/// Kernel virtual address space, only accessible from kernel mode. The
/// architecture-dependent code is responsible for implementing the
/// `VirtualSpace` trait for this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Kernel {}

/// User virtual address space, only accessible from user mode and by the
/// kernel when SMAP (Supervisor Mode Access Prevention) is disabled. The
/// architecture-dependent code is responsible for implementing the
/// `VirtualSpace` trait for this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct User {}

/// Represents all types of virtual addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VirtualAddress {
    Kernel(Virtual<Kernel>),
    User(Virtual<User>),
    Invalid(usize),
}

impl VirtualAddress {
    /// Create a new `VirtualAddress` from a raw address. This will determine
    /// whether the address belongs to the kernel virtual address space, the
    /// user virtual address space, or neither, and will return the appropriate
    /// variant of `VirtualAddress`.
    #[must_use]
    pub const fn new(addr: usize) -> Self {
        if let Some(addr) = Virtual::<Kernel>::try_new(addr) {
            Self::Kernel(addr)
        } else if let Some(addr) = Virtual::<User>::try_new(addr) {
            Self::User(addr)
        } else {
            Self::Invalid(addr)
        }
    }
}

/// Represents an invalid virtual address. This is used to represent addresses
/// that are not in the virtual address space of any `VirtualSpace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InvalidVirtual(pub usize);

/// A virtual address in the address space `T`. This type ensures that virtual
///  addresses are always valid in their respective address space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Virtual<T: VirtualSpace>(usize, core::marker::PhantomData<T>);

impl<T: VirtualSpace> Virtual<T> {
    /// Try to create a new virtual address from a raw address. This will
    /// return `None` if the address is not in the virtual address space
    /// of `T`.
    #[must_use]
    pub const fn try_new(addr: usize) -> Option<Self> {
        #[allow(clippy::absurd_extreme_comparisons)]
        if addr >= T::MIN && addr <= T::MAX {
            Some(Self(addr, core::marker::PhantomData))
        } else {
            None
        }
    }

    /// Create a new virtual address from a raw address without checking if it
    /// belongs to the virtual address space of `T`.
    ///
    /// # Safety
    /// The caller must ensure that the address belongs to the specified
    /// virtual address space `T`.
    #[must_use]
    pub const unsafe fn new_unchecked(addr: usize) -> Self {
        Self(addr, core::marker::PhantomData)
    }

    /// Get the misalignment of the virtual address with respect to the given
    /// alignment. This will return a value in the range `[0, align)`, where
    /// `align` must be a power of two.
    ///
    /// # Panics
    /// This function will panic if `align` is not a power of two.
    #[must_use]
    pub const fn misalign(&self, align: usize) -> usize {
        assert!(align.is_power_of_two(), "Alignment must be a power of two");
        self.0 & (align - 1)
    }

    /// Check if the virtual address is aligned to the given alignment. This
    /// will return `true` if the address is aligned, and `false` otherwise.
    ///
    /// # Panics
    /// This function will panic if `align` is not a power of two.
    #[must_use]
    pub const fn is_aligned(&self, align: usize) -> bool {
        self.misalign(align) == 0
    }

    /// Align the virtual address up to the nearest multiple of `align`. If the
    /// address is already aligned, it will be returned unchanged.
    ///
    /// # Panics
    /// This function will panic if `align` is not a power of two, or if the
    /// resulting address would overflow the virtual address space of `T`.
    #[must_use]
    pub const fn align_up(&self, align: usize) -> Self {
        Self::try_new(align_up(self.0, align))
            .expect("Resulting address is not in the address space")
    }

    /// Align the virtual address down to the nearest multiple of `align`. If
    /// the address is already aligned, it will be returned unchanged.
    ///
    /// # Panics
    /// This function will panic if `align` is not a power of two, or if the
    /// resulting address would overflow the virtual address space of `T`.
    #[must_use]
    pub const fn align_down(&self, align: usize) -> Self {
        Self::try_new(align_down(self.0, align))
            .expect("Resulting address is not in the address space")
    }

    /// Try to align the virtual address down to the nearest multiple of
    /// `align`. If the address is already aligned, it will be returned
    /// unchanged. Return `None` if `align` is not a power of two.
    #[must_use]
    pub const fn try_align_down(&self, align: usize) -> Option<Self> {
        if let Some(addr) = try_align_down(self.0, align) {
            Self::try_new(addr)
        } else {
            None
        }
    }

    /// Try to align the virtual address up to the nearest multiple of `align`.
    /// If the address is already aligned, it will be returned unchanged. Return
    /// `None` if one or more of the following conditions are true:
    /// - The resulting address would be outside the virtual address space of
    ///   `T`.
    /// - `align` is not a power of two.
    #[must_use]
    pub const fn try_align_up(&self, align: usize) -> Option<Self> {
        if let Some(addr) = try_align_up(self.0, align) {
            Self::try_new(addr)
        } else {
            None
        }
    }

    /// Convert the virtual address to a mutable pointer of type `U`.
    #[must_use]
    pub const fn as_mut_ptr<U>(&self) -> *mut U {
        self.0 as *mut U
    }

    /// Convert the virtual address to a const pointer of type `U`.
    #[must_use]
    pub const fn as_ptr<U>(&self) -> *const U {
        self.0 as *const U
    }

    /// Convert the virtual address to a raw address.
    #[must_use]
    pub const fn as_usize(&self) -> usize {
        self.0
    }
}

impl Virtual<User> {
    /// Create a new user virtual address from a raw address.
    ///
    /// # Panics
    /// This function will panic if the address is not in the user virtual
    /// address space.
    #[must_use]
    pub const fn new(addr: usize) -> Self {
        Self::try_new(addr).expect("Address is not in the user virtual address space")
    }
}

impl Virtual<Kernel> {
    /// Create a new kernel virtual address from a raw address.
    ///
    /// # Panics
    /// This function will panic if the address is not in the kernel virtual
    /// address space.
    #[must_use]
    pub const fn new(addr: usize) -> Self {
        Self::try_new(addr).expect("Address is not in the kernel virtual address space")
    }

    /// Create a new kernel virtual address from a mutable reference.
    #[must_use]
    pub fn from_mut<T>(r: &mut T) -> Self {
        // SAFETY: Reference are guaranteed to be in the kernel virtual address
        // space since the kernel isn't allowed to create references to user
        // memory.
        unsafe { Self::new_unchecked(core::ptr::from_mut(r).addr()) }
    }

    /// Create a new kernel virtual address from a reference.
    #[must_use]
    pub fn from_ref<T>(r: &T) -> Self {
        // SAFETY: Reference are guaranteed to be in the kernel virtual address
        // space since the kernel isn't allowed to create references to user
        // memory.
        unsafe { Self::new_unchecked(core::ptr::from_ref(r).addr()) }
    }
}

impl<T> From<Virtual<Kernel>> for NonNull<T> {
    fn from(addr: Virtual<Kernel>) -> Self {
        // SAFETY: The `Virtual<Kernel>` type guarantees that the address is a
        // valid kernel virtual address, in the higher half of the address
        // space, therefore a kernel virtual address cannot ever be null.
        unsafe { NonNull::new_unchecked(addr.as_mut_ptr::<T>()) }
    }
}

impl<T: VirtualSpace> From<Virtual<T>> for usize {
    fn from(addr: Virtual<T>) -> Self {
        addr.0
    }
}

impl<T: VirtualSpace> core::fmt::Binary for Virtual<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Binary::fmt(&self.0, f)
    }
}

impl<T: VirtualSpace> core::fmt::Octal for Virtual<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Octal::fmt(&self.0, f)
    }
}

impl<T: VirtualSpace> core::fmt::LowerHex for Virtual<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::LowerHex::fmt(&self.0, f)
    }
}

impl<T: VirtualSpace> core::fmt::UpperHex for Virtual<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::UpperHex::fmt(&self.0, f)
    }
}

impl<T: VirtualSpace> core::fmt::Pointer for Virtual<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Pointer::fmt(&(self.0 as *const ()), f)
    }
}

impl<T: VirtualSpace> core::fmt::Display for Virtual<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if cfg!(target_pointer_width = "64") {
            write!(f, "0x{:016x}", self.0)
        } else if cfg!(target_pointer_width = "32") {
            write!(f, "0x{:08x}", self.0)
        } else {
            unreachable!("Unsupported target pointer width")
        }
    }
}

impl<T: VirtualSpace> Add<usize> for Virtual<T> {
    type Output = Self;

    /// Adds an offset to a virtual address.
    ///
    /// # Panics
    /// This function will panic if the resulting address is not a valid
    /// virtual address in the given address space, or if the addition would
    /// overflow.
    fn add(self, rhs: usize) -> Self::Output {
        Self::try_new(
            self.0
                .checked_add(rhs)
                .expect("Attempt to add with overflow"),
        )
        .expect("Resulting address is not a valid virtual address in the given address space")
    }
}

impl<T: VirtualSpace> Sub<usize> for Virtual<T> {
    type Output = Self;

    /// Subtracts an offset from a virtual address.
    ///
    /// # Panics
    /// This function will panic if the resulting address is not a valid
    /// virtual address in the given address space, or if the subtraction
    /// would underflow.
    fn sub(self, rhs: usize) -> Self::Output {
        Self::try_new(
            self.as_usize()
                .checked_sub(rhs)
                .expect("Attempt to subtract with underflow"),
        )
        .expect("Resulting address is not a valid virtual address in the given address space")
    }
}

impl<T: VirtualSpace> AddAssign<usize> for Virtual<T> {
    /// Adds an offset to a virtual address.
    ///
    /// # Panics
    /// This function will panic if the resulting address is not a valid
    /// virtual address in the given address space, or if the addition
    /// would overflow.
    fn add_assign(&mut self, rhs: usize) {
        *self = *self + rhs;
    }
}

impl<T: VirtualSpace> SubAssign<usize> for Virtual<T> {
    /// Subtracts an offset from a virtual address.
    ///
    /// # Panics
    /// This function will panic if the resulting address is not a valid
    /// virtual address in the given address space, or if the subtraction
    /// would underflow.
    fn sub_assign(&mut self, rhs: usize) {
        *self = *self - rhs;
    }
}

/// A physical address in the physical address space `T`. This type ensures
/// that physical addresses are always valid in their respective address space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Physical<T>(usize, core::marker::PhantomData<T>);

impl<T: PhysicalSpace> Physical<T> {
    /// Try to create a new physical address from a raw address. This will
    /// return `None` if the address is not a valid physical address in the
    /// physical address space of `T`.
    #[must_use]
    pub const fn try_new(addr: usize) -> Option<Self> {
        #[allow(clippy::absurd_extreme_comparisons)]
        if addr >= T::MIN && addr <= T::MAX {
            Some(Self(addr, core::marker::PhantomData))
        } else {
            None
        }
    }

    /// Create a new physical address from a frame index. Return `None` if the
    /// resulting address is not a valid physical address in the physical
    /// address space of `T`, or if the conversion between the frame index and
    /// the physical address would overflow.
    #[must_use]
    pub const fn try_from_index(index: usize) -> Option<Self> {
        match index.checked_mul(PAGE_SIZE) {
            Some(addr) => Self::try_new(addr),
            None => None,
        }
    }

    /// Get the misalignment of the physical address with respect to the given
    /// alignment. This will return a value in the range `[0, align)`, where
    /// `align` must be a power of two.
    ///
    /// # Panics
    /// This function will panic if `align` is not a power of two.
    #[must_use]
    pub const fn misalign(&self, align: usize) -> usize {
        assert!(align.is_power_of_two(), "Alignment must be a power of two");
        self.0 & (align - 1)
    }

    /// Check if the physical address is aligned to the given alignment. This
    /// will return `true` if the address is aligned, and `false` otherwise.
    ///
    /// # Panics
    /// This function will panic if `align` is not a power of two.
    #[must_use]
    pub const fn is_aligned(&self, align: usize) -> bool {
        self.misalign(align) == 0
    }

    /// Align the physical address up to the nearest multiple of `align`. If the
    /// address is already aligned, it will be returned unchanged.
    ///
    /// # Panics
    /// This function will panic if `align` is not a power of two, or if the
    /// resulting address would overflow the physical address space of `T`.
    #[must_use]
    pub const fn align_up(&self, align: usize) -> Self {
        Self::try_new(align_up(self.0, align))
            .expect("Resulting address is not in the given physical address space")
    }

    /// Align the physical address down to the nearest multiple of `align`. If
    /// the address is already aligned, it will be returned unchanged.
    ///
    /// # Panics
    /// This function will panic if `align` is not a power of two, or if the
    /// resulting address would overflow the physical address space of `T`.
    #[must_use]
    pub const fn align_down(&self, align: usize) -> Self {
        Self::try_new(align_down(self.0, align))
            .expect("Resulting address is not in the given physical address space")
    }

    /// Try to align the physical address down to the nearest multiple of
    /// `align`. If the address is already aligned, it will be returned
    /// unchanged. Return `None` if `align` is not a power of two.
    #[must_use]
    pub const fn try_align_down(&self, align: usize) -> Option<Self> {
        if let Some(addr) = try_align_down(self.0, align) {
            Self::try_new(addr)
        } else {
            None
        }
    }

    /// Try to align the physical address up to the nearest multiple of `align`.
    /// If the address is already aligned, it will be returned unchanged. Return
    /// `None` if one or more of the following conditions are true:
    /// - The resulting address would be outside the physical address space of
    ///   `T`.
    /// - `align` is not a power of two.
    #[must_use]
    pub const fn try_align_up(&self, align: usize) -> Option<Self> {
        if let Some(addr) = try_align_up(self.0, align) {
            Self::try_new(addr)
        } else {
            None
        }
    }

    /// Convert the physical address to a raw address.
    #[must_use]
    pub const fn as_usize(&self) -> usize {
        self.0
    }

    /// Get the frame index of the physical address. This is simply the
    /// physical address divided by the page size, and is used to index
    /// into page tables and other data structures that are organized by pages.
    #[must_use]
    pub const fn frame_index(&self) -> frame::Index {
        frame::Index::new(self.0 / PAGE_SIZE)
    }
}

impl Physical<AllMemory> {
    /// Create a new physical address from a raw address.
    ///
    /// # Panics
    /// This function will panic if the address is not a valid physical
    /// address.
    #[must_use]
    pub const fn new(addr: usize) -> Self {
        Self::try_new(addr).expect("Address is not a valid physical address")
    }

    /// Create a new physical address from a frame index.
    ///
    /// # Panics
    /// This function will panic if the resulting address is not a valid
    /// physical address, or if the conversion between the frame index and
    /// the physical address would overflow.
    #[must_use]
    pub const fn from_frame_index(index: usize) -> Self {
        Self::try_from_index(index)
            .expect("Address from a frame index is not a valid physical address")
    }
}

impl<T: PhysicalSpace> From<Physical<T>> for usize {
    fn from(addr: Physical<T>) -> Self {
        addr.0
    }
}

impl<T: PhysicalSpace> core::fmt::Binary for Physical<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Binary::fmt(&self.0, f)
    }
}

impl<T: PhysicalSpace> core::fmt::Octal for Physical<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Octal::fmt(&self.0, f)
    }
}

impl<T: PhysicalSpace> core::fmt::LowerHex for Physical<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::LowerHex::fmt(&self.0, f)
    }
}

impl<T: PhysicalSpace> core::fmt::UpperHex for Physical<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::UpperHex::fmt(&self.0, f)
    }
}

impl<T: PhysicalSpace> core::fmt::Pointer for Physical<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Pointer::fmt(&(self.0 as *const ()), f)
    }
}

impl<T: PhysicalSpace> core::fmt::Display for Physical<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if cfg!(target_pointer_width = "64") {
            write!(f, "0x{:016x}", self.0)
        } else if cfg!(target_pointer_width = "32") {
            write!(f, "0x{:08x}", self.0)
        } else {
            unreachable!("Unsupported target pointer width")
        }
    }
}

impl<T: PhysicalSpace> Add<usize> for Physical<T> {
    type Output = Self;

    /// Adds an offset to a physical address.
    ///
    /// # Panics
    /// This function will panic if the resulting address is not a valid
    /// physical address in the given address space, or if the addition would
    /// overflow.
    fn add(self, rhs: usize) -> Self::Output {
        Self::try_new(
            self.0
                .checked_add(rhs)
                .expect("Attempt to add with overflow"),
        )
        .expect("Resulting address is not a valid physical address in the given address space")
    }
}

impl<T: PhysicalSpace> Sub<usize> for Physical<T> {
    type Output = Self;

    /// Subtracts an offset from a physical address.
    ///
    /// # Panics
    /// This function will panic if the resulting address is not a valid
    /// physical address in the given address space, or if the subtraction
    /// would underflow.
    fn sub(self, rhs: usize) -> Self::Output {
        Self::try_new(
            self.as_usize()
                .checked_sub(rhs)
                .expect("Attempt to subtract with underflow"),
        )
        .expect("Resulting address is not a valid physical address in the given address space")
    }
}

impl<T: PhysicalSpace> AddAssign<usize> for Physical<T> {
    /// Adds an offset to a physical address.
    ///
    /// # Panics
    /// This function will panic if the resulting address is not a valid
    /// physical address in the given address space, or if the addition
    /// would overflow.
    fn add_assign(&mut self, rhs: usize) {
        *self = *self + rhs;
    }
}

impl<T: PhysicalSpace> SubAssign<usize> for Physical<T> {
    /// Subtracts an offset from a physical address.
    ///
    /// # Panics
    /// This function will panic if the resulting address is not a valid
    /// physical address in the given address space, or if the subtraction
    /// would underflow.
    fn sub_assign(&mut self, rhs: usize) {
        *self = *self - rhs;
    }
}

/// Align the given address `addr` down to the nearest multiple of `align`. If
/// the address is already aligned, it will be returned unchanged.
///
/// # Panics
/// This function will panic if `align` is not a power of two.
#[inline]
const fn align_down(addr: usize, align: usize) -> usize {
    assert!(align.is_power_of_two(), "Alignment must be a power of two");
    addr & !(align - 1)
}

/// Align the given address `addr` up to the nearest multiple of `align`. If
/// the address is already aligned, it will be returned unchanged.
///
/// # Panics
/// This function will panic if `align` is not a power of two, or if the
/// resulting address would overflow an `usize`.
#[inline]
const fn align_up(addr: usize, align: usize) -> usize {
    assert!(align.is_power_of_two(), "Alignment must be a power of two");
    addr.checked_add(align - 1)
        .expect("Address overflow when aligning up")
        & !(align - 1)
}

/// Try to align the given address `addr` down to the nearest multiple of
/// `align`. If the address is already aligned, it will be returned unchanged.
/// Return `None` if `align` is not a power of two.
#[inline]
const fn try_align_down(addr: usize, align: usize) -> Option<usize> {
    if align.is_power_of_two() {
        Some(addr & !(align - 1))
    } else {
        None
    }
}

/// Try to align the given address `addr` up to the nearest multiple of
/// `align`. If the address is already aligned, it will be returned
/// unchanged. Return `None` if `align` is not a power of two, or if
/// the resulting address would overflow an `usize`.
#[inline]
const fn try_align_up(addr: usize, align: usize) -> Option<usize> {
    if align.is_power_of_two()
        && let Some(addr) = addr.checked_add(align - 1)
    {
        return Some(addr & !(align - 1));
    }

    None
}

/// Tests of the typed physical and virtual addresses.
///
/// The tests use the address spaces of `x86_64`, the only architecture
/// supported for now: the ones of 4-level paging (Intel SDM
/// vol. 3A, §4.5 and AMD APM vol. 2, §5.3.1): virtual addresses are canonical
/// 48-bit addresses, the lower half (up to `0x0000_7FFF_FFFF_FFFF`) belongs to
/// the user and the higher half (from `0xFFFF_8000_0000_0000`) to the kernel.
/// Physical addresses are at most 52 bits wide (`MAXPHYADDR <= 52`). Pages are
/// 4 KiB.
#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use alloc::format;

    use super::{
        AllMemory, InvalidVirtual, Kernel, PAGE_MASK, PAGE_SHIFT, PAGE_SIZE, Physical, User,
        Virtual, VirtualAddress,
    };
    use crate::test::ktest;

    const USER_MAX: usize = 0x0000_7FFF_FFFF_FFFF;
    const KERNEL_MIN: usize = 0xFFFF_8000_0000_0000;
    const PHYSICAL_MAX: usize = (1 << 52) - 1;

    #[ktest]
    fn page_constants_are_consistent() {
        assert_eq!(PAGE_SIZE, 4096);
        assert_eq!(1 << PAGE_SHIFT, PAGE_SIZE);
        assert_eq!(PAGE_MASK, PAGE_SIZE - 1);
    }

    #[ktest]
    fn user_space_is_the_canonical_lower_half() {
        assert!(Virtual::<User>::try_new(0).is_some());
        assert!(Virtual::<User>::try_new(USER_MAX).is_some());
        assert!(Virtual::<User>::try_new(USER_MAX + 1).is_none());
        assert!(Virtual::<User>::try_new(KERNEL_MIN).is_none());
    }

    #[ktest]
    fn kernel_space_is_the_canonical_higher_half() {
        assert!(Virtual::<Kernel>::try_new(KERNEL_MIN).is_some());
        assert!(Virtual::<Kernel>::try_new(usize::MAX).is_some());
        assert!(Virtual::<Kernel>::try_new(KERNEL_MIN - 1).is_none());
        assert!(Virtual::<Kernel>::try_new(0).is_none());
    }

    #[ktest]
    fn addresses_are_classified_by_address_space() {
        assert!(matches!(
            VirtualAddress::new(0x1000),
            VirtualAddress::User(_)
        ));
        assert!(matches!(
            VirtualAddress::new(KERNEL_MIN),
            VirtualAddress::Kernel(_)
        ));
        // Non-canonical addresses belong to no address space.
        for address in [
            USER_MAX + 1,
            KERNEL_MIN - 1,
            0x0000_8000_0000_0000,
            0x1234_5678_9ABC_DEF0,
        ] {
            assert_eq!(
                VirtualAddress::new(address),
                VirtualAddress::Invalid(address)
            );
        }
    }

    #[ktest(should_panic)]
    fn user_constructor_rejects_kernel_addresses() {
        let _ = Virtual::<User>::new(KERNEL_MIN);
    }

    #[ktest(should_panic)]
    fn kernel_constructor_rejects_user_addresses() {
        let _ = Virtual::<Kernel>::new(0x1000);
    }

    #[ktest]
    fn physical_addresses_have_at_most_52_bits() {
        assert!(Physical::<AllMemory>::try_new(0).is_some());
        assert!(Physical::<AllMemory>::try_new(PHYSICAL_MAX).is_some());
        assert!(Physical::<AllMemory>::try_new(PHYSICAL_MAX + 1).is_none());
    }

    #[ktest]
    fn alignment_queries() {
        let address = Virtual::<User>::new(0x1234);
        assert_eq!(address.misalign(0x1000), 0x234);
        assert_eq!(address.misalign(1), 0);
        assert!(address.is_aligned(4));
        assert!(!address.is_aligned(8));
        assert!(Physical::<AllMemory>::new(0x3000).is_aligned(PAGE_SIZE));
        assert_eq!(Physical::<AllMemory>::new(0x3001).misalign(PAGE_SIZE), 1);
    }

    #[ktest]
    fn align_up_and_down() {
        let address = Virtual::<User>::new(0x1234);
        assert_eq!(address.align_down(0x1000).as_usize(), 0x1000);
        assert_eq!(address.align_up(0x1000).as_usize(), 0x2000);
        let aligned = Virtual::<User>::new(0x2000);
        assert_eq!(aligned.align_up(0x1000), aligned);
        assert_eq!(aligned.align_down(0x1000), aligned);

        let physical = Physical::<AllMemory>::new(0x1001);
        assert_eq!(physical.align_up(PAGE_SIZE).as_usize(), 0x2000);
        assert_eq!(physical.align_down(PAGE_SIZE).as_usize(), 0x1000);
    }

    #[ktest(should_panic)]
    fn alignment_must_be_a_power_of_two() {
        let _ = Virtual::<User>::new(0x1234).align_up(3);
    }

    #[ktest(should_panic)]
    fn zero_is_not_a_valid_alignment() {
        let _ = Physical::<AllMemory>::new(0x1234).is_aligned(0);
    }

    #[ktest]
    fn try_align_reports_invalid_alignments_and_overflows() {
        let address = Virtual::<User>::new(0x1234);
        assert_eq!(address.try_align_up(3), None);
        assert_eq!(address.try_align_down(0), None);
        assert_eq!(
            address.try_align_up(0x1000),
            Some(Virtual::<User>::new(0x2000))
        );

        // Aligning up the last user page leaves the user address space.
        assert_eq!(
            Virtual::<User>::new(USER_MAX - 10).try_align_up(0x1000),
            None
        );
        // Aligning up the last kernel page overflows the address space.
        assert_eq!(
            Virtual::<Kernel>::new(usize::MAX - 10).try_align_up(0x1000),
            None
        );
        assert_eq!(
            Physical::<AllMemory>::new(PHYSICAL_MAX).try_align_up(PAGE_SIZE),
            None
        );
    }

    #[ktest]
    fn try_align_succeeds_with_a_valid_alignment() {
        let address = Virtual::<User>::new(0x1234);
        assert_eq!(
            address.try_align_down(0x1000),
            Some(Virtual::<User>::new(0x1000))
        );
        assert_eq!(address.try_align_down(1), Some(address));

        let physical = Physical::<AllMemory>::new(0x5123);
        assert_eq!(
            physical.try_align_down(0x1000),
            Some(Physical::<AllMemory>::new(0x5000))
        );
        assert_eq!(
            physical.try_align_up(0x1000),
            Some(Physical::<AllMemory>::new(0x6000))
        );
        assert_eq!(physical.try_align_up(3), None);
        assert_eq!(physical.try_align_down(0), None);
        // An aligned address is returned unchanged.
        let aligned = Physical::<AllMemory>::new(0x6000);
        assert_eq!(aligned.try_align_up(0x1000), Some(aligned));
        assert_eq!(aligned.try_align_down(0x1000), Some(aligned));
    }

    #[ktest(should_panic)]
    fn align_up_out_of_the_address_space_panics() {
        let _ = Virtual::<Kernel>::new(usize::MAX - 10).align_up(0x1000);
    }

    #[ktest]
    fn offsets_inside_the_address_space() {
        let mut address = Virtual::<User>::new(0x1000);
        assert_eq!((address + 0x10).as_usize(), 0x1010);
        assert_eq!((address - 0x10).as_usize(), 0x0FF0);
        address += 0x1000;
        assert_eq!(address.as_usize(), 0x2000);
        address -= 0x2000;
        assert_eq!(address.as_usize(), 0);

        let mut physical = Physical::<AllMemory>::new(0x5000) + 0x123;
        assert_eq!(physical.as_usize(), 0x5123);
        assert_eq!((physical - 0x5123).as_usize(), 0);
        physical += 0x1000;
        assert_eq!(physical.as_usize(), 0x6123);
        physical -= 0x6000;
        assert_eq!(physical.as_usize(), 0x123);
    }

    #[ktest]
    fn addresses_are_formatted_like_their_value() {
        // Every formatting trait except `Display` shows the address like the
        // integer (or the pointer) with the same value, flags included.
        let value = 0x0012_3456_789A_usize;
        let virtual_address = Virtual::<User>::new(value);
        let physical = Physical::<AllMemory>::new(value);
        let expected = format!(
            "{value:b} {value:#o} {value:x} {value:#X} {:p}",
            value as *const ()
        );
        assert_eq!(
            format!(
                "{virtual_address:b} {virtual_address:#o} {virtual_address:x} \
                 {virtual_address:#X} {virtual_address:p}"
            ),
            expected
        );
        assert_eq!(
            format!("{physical:b} {physical:#o} {physical:x} {physical:#X} {physical:p}"),
            expected
        );
    }

    #[ktest(should_panic)]
    fn offset_leaving_the_user_space_panics() {
        let _ = Virtual::<User>::new(USER_MAX) + 1;
    }

    #[ktest(should_panic)]
    fn offset_below_zero_panics() {
        let _ = Physical::<AllMemory>::new(0x10) - 0x11;
    }

    #[ktest(should_panic)]
    fn offset_overflowing_the_kernel_space_panics() {
        let _ = Virtual::<Kernel>::new(usize::MAX) + 1;
    }

    #[ktest]
    fn physical_addresses_and_frame_indexes() {
        assert_eq!(Physical::<AllMemory>::new(0x5FFF).frame_index().value(), 5);
        assert_eq!(
            Physical::<AllMemory>::from_frame_index(5).as_usize(),
            0x5000
        );
        assert_eq!(Physical::<AllMemory>::try_from_index(usize::MAX), None);
        assert_eq!(
            Physical::<AllMemory>::try_from_index((PHYSICAL_MAX >> PAGE_SHIFT) + 1),
            None
        );
        assert!(Physical::<AllMemory>::try_from_index(PHYSICAL_MAX >> PAGE_SHIFT).is_some());
    }

    #[ktest]
    fn addresses_are_displayed_in_hexadecimal() {
        let virtual_address = Virtual::<Kernel>::new(KERNEL_MIN + 0xABC);
        assert_eq!(format!("{virtual_address}"), "0xffff800000000abc");
        assert_eq!(format!("{virtual_address:x}"), "ffff800000000abc");
        assert_eq!(format!("{virtual_address:X}"), "FFFF800000000ABC");
        assert_eq!(
            format!("{}", Physical::<AllMemory>::new(0x1000)),
            "0x0000000000001000"
        );
        assert_eq!(
            format!("{:#x}", Physical::<AllMemory>::new(0x1000)),
            "0x1000"
        );
    }

    #[ktest]
    fn conversions_to_integers_and_pointers() {
        let address = Virtual::<Kernel>::new(KERNEL_MIN + 8);
        assert_eq!(usize::from(address), KERNEL_MIN + 8);
        assert_eq!(address.as_ptr::<u64>().addr(), KERNEL_MIN + 8);
        let pointer: core::ptr::NonNull<u8> = address.into();
        assert_eq!(pointer.as_ptr().addr(), KERNEL_MIN + 8);
        assert_eq!(usize::from(Physical::<AllMemory>::new(0x42)), 0x42);
    }

    #[ktest]
    fn addresses_are_ordered_numerically() {
        assert!(Virtual::<User>::new(0x1000) < Virtual::<User>::new(0x1001));
        assert!(Physical::<AllMemory>::new(0) < Physical::<AllMemory>::new(PHYSICAL_MAX));
        let _ = InvalidVirtual(0);
    }
}
