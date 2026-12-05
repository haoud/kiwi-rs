//! The I/O APIC, which routes the interrupt lines of the devices to the
//! vectors of the CPUs.
//!
//! Its registers are accessed in two steps (select the register, then read or
//! write it), so two CPUs must never access them at the same time: the
//! I/O APIC is only reachable through the lock of [`IO_APIC`].
use macros::init;

use crate::{
    arch::{
        addr::{Kernel, Virtual},
        x86_64::irq::{Vector, chip::Pin},
    },
    library::lock::spin::Spinlock,
};

/// The base address of the registers of the I/O APIC, in the direct mapping
/// of the physical memory.
///
/// TODO: Read the address of the I/O APICs from the ACPI tables (MADT).
const MMIO_BASE: Virtual<Kernel> = Virtual::<Kernel>::new(0xFFFF_8000_FEC0_0000);

/// The offset of the window register (IOWIN), through which the register
/// selected in IOREGSEL (at offset 0) is read or written.
const WINDOW_OFFSET: usize = 0x10;

/// The mask bit of a redirection entry.
const MASKED: u32 = 1 << 16;

/// The I/O APIC of the machine.
pub static IO_APIC: Spinlock<IoApic> = Spinlock::new(
    // SAFETY: The registers of the I/O APIC are at this address on the PCs
    // emulated by QEMU, and `IO_APIC` is the only owner of the I/O APIC.
    unsafe { IoApic::new(MMIO_BASE) },
);

/// A register of the I/O APIC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Register(u32);

impl Register {
    const VERSION: Register = Register(0x01);
    const REDIRECTION_TABLE_BASE: Register = Register(0x10);

    /// The register of the low 32 bits of the redirection entry of `pin`.
    const fn redirection_low(pin: u8) -> Register {
        Register(Self::REDIRECTION_TABLE_BASE.0 + (pin as u32) * 2)
    }

    /// The register of the high 32 bits of the redirection entry of `pin`.
    const fn redirection_high(pin: u8) -> Register {
        Register(Self::REDIRECTION_TABLE_BASE.0 + (pin as u32) * 2 + 1)
    }
}

/// An I/O APIC. Its registers are only accessed through `&mut self`, so the
/// lock that owns it is always taken before.
#[derive(Debug)]
pub struct IoApic {
    base: Virtual<Kernel>,
    pins: u16,
}

impl IoApic {
    /// Creates the I/O APIC whose registers are at `base`. It has no pin
    /// until [`IoApic::init`] is called.
    ///
    /// # Safety
    /// The registers of an I/O APIC must be mapped at `base`, and nothing
    /// else may access them.
    #[must_use]
    pub const unsafe fn new(base: Virtual<Kernel>) -> Self {
        Self { base, pins: 0 }
    }

    /// Reads the number of pins of the I/O APIC and masks all of them, until
    /// they are routed with [`IoApic::route`].
    pub fn init(&mut self) {
        // The maximum redirection entry is a byte: there are at most 256 pins.
        let max_entry = self.read(Register::VERSION).to_le_bytes()[2];
        self.pins = u16::from(max_entry) + 1;

        log::debug!("IOAPIC: {} pins found", self.pins);
        for pin in 0..=max_entry {
            self.write_entry(pin, MASKED);
        }
    }

    /// Returns the number of pins of the I/O APIC.
    #[must_use]
    pub const fn pins(&self) -> u16 {
        self.pins
    }

    /// Routes `pin` to `vector` on the bootstrap processor and unmasks it.
    /// The interrupt is edge-triggered and active high, as the ISA
    /// interrupts.
    ///
    /// TODO: Use the trigger mode and the polarity given by the interrupt
    /// source overrides of the ACPI tables, needed by the PCI interrupts.
    pub fn route(&mut self, pin: Pin, vector: Vector) {
        log::debug!("IOAPIC: routing pin {} to vector {vector}", pin.as_u8());
        self.write_entry(pin.as_u8(), u32::from(vector));
    }

    /// Masks `pin`: its interrupts are no longer delivered.
    pub fn mask(&mut self, pin: Pin) {
        self.write_entry(pin.as_u8(), MASKED);
    }

    /// Writes the redirection entry of `pin`, with the bootstrap processor
    /// (local APIC 0) as destination.
    ///
    /// # Panics
    /// Panics if the pin does not exist. A [`Pin`] is checked when it is
    /// created from a line, so this is a bug: ignoring it would leave the
    /// line masked while its handler is registered.
    fn write_entry(&mut self, pin: u8, low: u32) {
        assert!(
            u16::from(pin) < self.pins,
            "IOAPIC: pin {pin} does not exist"
        );
        self.write(Register::redirection_high(pin), 0);
        self.write(Register::redirection_low(pin), low);
    }

    /// Writes `value` to the register `register`.
    fn write(&mut self, register: Register, value: u32) {
        // SAFETY: The registers of the I/O APIC are mapped at `base` (see
        // `new`), and `&mut self` guarantees that no one else selects a
        // register meanwhile.
        unsafe {
            self.base.as_mut_ptr::<u32>().write_volatile(register.0);
            self.base
                .as_mut_ptr::<u32>()
                .byte_add(WINDOW_OFFSET)
                .write_volatile(value);
        }
    }

    /// Reads the register `register`.
    fn read(&mut self, register: Register) -> u32 {
        // SAFETY: See `write`.
        unsafe {
            self.base.as_mut_ptr::<u32>().write_volatile(register.0);
            self.base
                .as_ptr::<u32>()
                .byte_add(WINDOW_OFFSET)
                .read_volatile()
        }
    }
}

/// Sets up the I/O APIC: all its pins are masked.
///
/// # Safety
/// The I/O APIC must be mapped, and this function must be called once, by
/// the bootstrap processor, before any interrupt line is requested.
#[init]
pub unsafe fn setup() {
    IO_APIC.lock().init();
}

#[cfg(test)]
mod tests {
    use crate::test::ktest;

    use super::IO_APIC;

    #[ktest]
    fn io_apic_has_the_isa_pins() {
        // The I/O APIC of the PCs has at least 16 pins, for the ISA
        // interrupts, and 24 on QEMU.
        assert!(IO_APIC.lock().pins() >= 16);
    }
}
