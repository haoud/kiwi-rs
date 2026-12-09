//! The interrupt vectors.
//!
//! The 256 vectors of the IDT are split into fixed ranges:
//!
//! | Vectors       | Use                                                          |
//! |---------------|--------------------------------------------------------------|
//! | `0x00..=0x1F` | CPU exceptions ([`Vector::EXCEPTIONS`])                       |
//! | `0x20..=0xDF` | Devices, allocated on demand ([`Vector::DEVICES`])            |
//! | `0xE0..=0xEF` | System interrupts of the CPU, at fixed vectors ([`Vector::SYSTEM`]), such as the timer ([`Vector::TIMER`]) and the yield of a thread ([`Vector::YIELD`]) |
//! | `0xF0..=0xFE` | Legacy PIC, masked: only its spurious interrupts ([`Vector::LEGACY_PIC`]) |
//! | `0xFF`        | Spurious interrupt of the local APIC ([`Vector::SPURIOUS`]), and of the IRQ 15 of the PIC |
//!
//! The drivers never see the vectors: they request an interrupt line (see
//! [`crate::arch::irq::request`]), and a vector is allocated for the line
//! (see [`super::chip`]).
//! Like in Linux, the interrupts of the CPU itself (timer, inter-processor
//! interrupts) use fixed vectors and are dispatched directly.
//!
//! The priority of an interrupt on the local APIC is the upper nibble of its
//! vector: the system interrupts have a higher priority than the devices.
use core::ops::Range;

use static_assertions::const_assert;

use crate::arch::x86_64::trap::Exception;

/// An interrupt vector: the index of an entry of the IDT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct Vector(u8);

impl Vector {
    /// The vectors of the CPU exceptions.
    pub const EXCEPTIONS: Range<u8> = 0x00..Exception::VECTORS;

    /// The vectors allocated to the interrupt lines of the devices.
    pub const DEVICES: Range<u8> = Exception::VECTORS..0xE0;

    /// The fixed vectors of the interrupts of the CPU itself.
    pub const SYSTEM: Range<u8> = 0xE0..0xF0;

    /// The vectors of the legacy PIC, which is remapped there and masked.
    /// The PIC uses the 16 last vectors: the last one, where the spurious
    /// interrupts of its IRQ 15 arrive, is also [`Vector::SPURIOUS`]. Both
    /// are ignored the same way, so they can share it.
    pub const LEGACY_PIC: Range<u8> = 0xF0..0xFF;

    /// The vector of the software interrupt with which a thread gives up its
    /// CPU (see [`crate::arch::thread::yield_now`]). It is raised by an `int`
    /// instruction, never by the local APIC, so it has no end of interrupt.
    /// It must not use an interrupt stack: the context of the thread is saved
    /// on its own stack when it returns to the scheduler.
    pub const YIELD: Self = Self(0xE0);

    /// The vector of the timer of the local APIC (the same as in Linux).
    pub const TIMER: Self = Self(0xEC);

    /// A system vector that never has a handler, reserved to test what
    /// happens to an unexpected system interrupt.
    pub const UNUSED: Self = Self(0xEF);

    /// The spurious interrupt vector of the local APIC. Its low nibble must be
    /// `0xF` on old processors.
    pub const SPURIOUS: Self = Self(0xFF);

    /// Creates the vector with the given number.
    #[must_use]
    pub const fn new(vector: u8) -> Self {
        Self(vector)
    }

    /// Returns the number of the vector.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self.0
    }

    /// Returns the number of the vector, as an index of a table of 256
    /// entries.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

impl From<Vector> for u32 {
    fn from(vector: Vector) -> Self {
        u32::from(vector.0)
    }
}

impl core::fmt::Display for Vector {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:#04x}", self.0)
    }
}

// The ranges follow each other, and the fixed vectors are in their range.
const_assert!(Vector::EXCEPTIONS.end == Vector::DEVICES.start);
const_assert!(Vector::DEVICES.end == Vector::SYSTEM.start);
const_assert!(Vector::SYSTEM.end == Vector::LEGACY_PIC.start);
const_assert!(Vector::LEGACY_PIC.end == Vector::SPURIOUS.0);
const_assert!(Vector::SYSTEM.start <= Vector::TIMER.0 && Vector::TIMER.0 < Vector::SYSTEM.end);
const_assert!(Vector::SYSTEM.start <= Vector::YIELD.0 && Vector::YIELD.0 < Vector::SYSTEM.end);
const_assert!(Vector::SYSTEM.start <= Vector::UNUSED.0 && Vector::UNUSED.0 < Vector::SYSTEM.end);
