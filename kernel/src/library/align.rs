//! Alignment markers: zero-sized types whose only purpose is their alignment.
//!
//! Rust does not accept a const generic in `#[repr(align(N))]`. To make the
//! alignment of a generic type configurable, the type takes an [`Alignment`]
//! marker as a generic parameter and contains a zero-length array of it,
//! `[A; 0]`: the array takes no space, but raises the alignment of the type to
//! the alignment of the marker.
//!
//! The markers are the types [`Align<N>`], where `N` is the alignment in bytes:
//! every power of two from 1 to 65536 is supported. Some alignments have a
//! name ([`Natural`], [`CacheLineAligned`], [`PageAligned`]), which depends on
//! the architecture for the last two.
//!
//! ```ignore
//! #[repr(C)]
//! struct Buffer<A: Alignment = Natural> {
//!     _align: [A; 0],
//!     data: [u8; 64],
//! }
//!
//! // Aligned on a byte, like `[u8; 64]`.
//! let natural = Buffer::<Natural> { _align: [], data: [0; 64] };
//! // Aligned on 16 bytes.
//! let aligned = Buffer::<Align<16>> { _align: [], data: [0; 64] };
//! ```
use static_assertions::const_assert_eq;

use crate::arch;

/// The trait implemented by the alignment markers. It is sealed: only the
/// markers [`Align<N>`] of the supported alignments implement it.
pub trait Alignment: sealed::Sealed + Copy + Send + Sync + 'static {
    /// The alignment of the marker, in bytes.
    const ALIGN: usize;
}

/// A zero-sized marker aligned on `N` bytes. It only exists for the supported
/// alignments: the powers of two from 1 to 65536.
///
/// Its alignment comes from a zero-length array of an archetype: a private
/// type declared with `#[repr(align(N))]` for each supported alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Align<const N: usize>([<Self as sealed::Supported>::Archetype; 0])
where
    Self: sealed::Supported;

impl<const N: usize> sealed::Sealed for Align<N> where Self: sealed::Supported {}

impl<const N: usize> Alignment for Align<N>
where
    Self: sealed::Supported,
{
    const ALIGN: usize = N;
}

/// No alignment constraint: a type using this marker keeps its natural
/// alignment.
pub type Natural = Align<1>;

/// An alignment on a cache line of the CPU ([`arch::cpu::CACHE_LINE_SIZE`]).
/// Aligning data used by different CPUs on a cache line avoids false sharing.
pub type CacheLineAligned = Align<{ arch::cpu::CACHE_LINE_SIZE }>;

/// An alignment on a page of the architecture ([`arch::addr::PAGE_SIZE`]).
pub type PageAligned = Align<{ arch::addr::PAGE_SIZE }>;

// The named alignments of the architecture must be supported alignments.
const_assert_eq!(CacheLineAligned::ALIGN, arch::cpu::CACHE_LINE_SIZE);
const_assert_eq!(PageAligned::ALIGN, arch::addr::PAGE_SIZE);

/// The supported alignments, and the archetypes that give their alignment to
/// the markers. This module is private: no other alignment can be added
/// outside of it, and [`Alignment`] cannot be implemented by other types.
mod sealed {
    use static_assertions::const_assert_eq;

    use super::Align;

    /// Prevents the implementation of [`Alignment`](super::Alignment) outside
    /// of this module.
    pub trait Sealed {}

    /// Implemented by the markers of the supported alignments: gives the
    /// archetype whose alignment the marker takes.
    pub trait Supported {
        /// A zero-sized type with the alignment of the marker.
        type Archetype: core::fmt::Debug
            + Clone
            + Copy
            + PartialEq
            + Eq
            + core::hash::Hash
            + Default
            + Send
            + Sync
            + 'static;
    }

    /// Declares the supported alignments: an archetype for each, and checks
    /// at compile time that the marker has the alignment and takes no space.
    macro_rules! supported_alignments {
        ($($align:literal => $archetype:ident),* $(,)?) => {
            $(
                #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
                #[repr(align($align))]
                pub struct $archetype;

                impl Supported for Align<$align> {
                    type Archetype = $archetype;
                }

                const_assert_eq!(core::mem::align_of::<Align<$align>>(), $align);
                const_assert_eq!(core::mem::size_of::<Align<$align>>(), 0);
            )*
        };
    }

    supported_alignments! {
        1 => Align1,
        2 => Align2,
        4 => Align4,
        8 => Align8,
        16 => Align16,
        32 => Align32,
        64 => Align64,
        128 => Align128,
        256 => Align256,
        512 => Align512,
        1024 => Align1K,
        2048 => Align2K,
        4096 => Align4K,
        8192 => Align8K,
        16384 => Align16K,
        32768 => Align32K,
        65536 => Align64K,
    }
}

#[cfg(test)]
mod tests {
    use crate::{arch, test::ktest};

    use super::{Align, Alignment, CacheLineAligned, Natural, PageAligned};

    /// A type whose alignment is set by a marker.
    #[repr(C)]
    struct Aligned<A: Alignment> {
        _align: [A; 0],
        _data: [u8; 3],
    }

    #[ktest]
    fn markers_set_the_alignment_of_a_type() {
        assert_eq!(core::mem::align_of::<Aligned<Natural>>(), 1);
        assert_eq!(core::mem::size_of::<Aligned<Natural>>(), 3);
        assert_eq!(core::mem::align_of::<Aligned<Align<64>>>(), 64);
        assert_eq!(core::mem::size_of::<Aligned<Align<64>>>(), 64);
        assert_eq!(core::mem::align_of::<Aligned<Align<65536>>>(), 65536);
    }

    #[ktest]
    fn named_alignments_follow_the_architecture() {
        assert_eq!(PageAligned::ALIGN, arch::addr::PAGE_SIZE);
        assert_eq!(CacheLineAligned::ALIGN, arch::cpu::CACHE_LINE_SIZE);
        assert_eq!(Natural::ALIGN, 1);
    }
}
