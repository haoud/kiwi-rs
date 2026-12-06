//! The interrupt controller of `x86_64`: the interrupt lines are
//! the input pins of the I/O APIC, and each line in use gets its own vector,
//! allocated when the line is enabled and freed when it is disabled (like the
//! activation of an interrupt in Linux).
//!
//! The ISA interrupts are assumed to be wired to the pin of the same number.
//!
//! The locks are always taken in the same order: the descriptor of the line
//! (generic), then the vectors (`VECTORS`), then the I/O APIC.
//!
//! TODO: Read the address of the I/O APICs and the interrupt source overrides
//! from the ACPI tables (MADT), to support several I/O APICs and the ISA
//! interrupts that are not wired to the pin of the same number.
use super::vector::Vector;
use crate::{
    arch::{
        irq::{Error, Line},
        x86_64::apic::io::IO_APIC,
    },
    library::lock::spin::Spinlock,
};

/// An input pin of the I/O APIC that exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct Pin(u8);

impl Pin {
    /// Returns the number of the pin.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self.0
    }
}

impl TryFrom<Line> for Pin {
    type Error = Error;

    /// Returns the pin of the I/O APIC wired to the line.
    ///
    /// # Errors
    /// [`Error::InvalidLine`] if the I/O APIC has no such pin.
    fn try_from(line: Line) -> Result<Self, Error> {
        u8::try_from(line.number())
            .ok()
            .filter(|&pin| u16::from(pin) < IO_APIC.lock().pins())
            .map(Self)
            .ok_or(Error::InvalidLine)
    }
}

/// The vectors allocated to the lines, in both directions. A vector of the
/// devices ([`Vector::DEVICES`]) is free when it has no line.
struct Vectors {
    /// The line of each vector.
    line_of_vector: [Option<Line>; 256],
    /// The vector of each line.
    vector_of_line: [Option<Vector>; Line::MAX],
}

impl Vectors {
    /// Creates the table with all the vectors free.
    const fn new() -> Self {
        Self {
            line_of_vector: [None; 256],
            vector_of_line: [None; Line::MAX],
        }
    }

    /// Allocates a free vector of the devices to `line`, from the lowest one.
    ///
    /// # Errors
    /// [`Error::NoFreeVector`] if all the vectors of the devices are
    /// allocated.
    ///
    /// # Panics
    /// Panics if the line is beyond [`Line::MAX`] or already has a vector.
    fn allocate(&mut self, line: Line) -> Result<Vector, Error> {
        let index = line.index().expect("interrupt line beyond Line::MAX");
        assert!(
            self.vector_of_line[index].is_none(),
            "interrupt line {} already has a vector",
            line.number()
        );
        let vector = Vector::DEVICES
            .map(Vector::new)
            .find(|vector| self.line_of_vector[vector.index()].is_none())
            .ok_or(Error::NoFreeVector)?;
        self.line_of_vector[vector.index()] = Some(line);
        self.vector_of_line[index] = Some(vector);
        Ok(vector)
    }

    /// Frees the vector of `line`, and returns it.
    ///
    /// # Panics
    /// Panics if the line has no vector: freeing it twice is a bug of the
    /// caller.
    fn free(&mut self, line: Line) -> Vector {
        let vector = line
            .index()
            .and_then(|index| self.vector_of_line[index].take())
            .expect("the interrupt line has no vector");
        self.line_of_vector[vector.index()] = None;
        vector
    }
}

/// The vectors allocated to the lines.
static VECTORS: Spinlock<Vectors> = Spinlock::new(Vectors::new());

/// Returns the line whose interrupts are received on `vector`, if any.
#[must_use]
pub fn line_of(vector: Vector) -> Option<Line> {
    VECTORS.lock().line_of_vector[vector.index()]
}

/// Returns the vector allocated to `line`, if the line is enabled.
#[must_use]
pub fn vector_of(line: Line) -> Option<Vector> {
    VECTORS.lock().vector_of_line[line.index()?]
}

/// Checks that the I/O APIC has a pin for the line `line`.
///
/// # Errors
/// [`Error::InvalidLine`] if the line does not exist.
pub fn check_line(line: Line) -> Result<(), Error> {
    Pin::try_from(line).map(|_| ())
}

/// Enables the line `line`: allocates a vector for it, routes its pin to this
/// vector and unmasks it.
///
/// # Errors
/// - [`Error::InvalidLine`] if the line does not exist.
/// - [`Error::NoFreeVector`] if all the vectors of the devices are allocated.
pub fn activate_line(line: Line) -> Result<(), Error> {
    let pin = Pin::try_from(line)?;
    let mut vectors = VECTORS.lock();
    // The line of the vector is recorded before the line is unmasked.
    let vector = vectors.allocate(line)?;
    IO_APIC.lock().route(pin, vector);
    Ok(())
}

/// Disables the line `line`: masks its pin and frees its vector.
///
/// # Panics
/// Panics if the line was not enabled.
pub fn deactivate_line(line: Line) {
    let pin = Pin::try_from(line).expect("an enabled line exists");
    let mut vectors = VECTORS.lock();
    // The line is masked before its vector is freed.
    IO_APIC.lock().mask(pin);
    vectors.free(line);
}

#[cfg(test)]
mod tests {
    use alloc::{sync::Arc, vec::Vec};
    use core::sync::atomic::{AtomicUsize, Ordering};

    use super::{Vectors, line_of, vector_of};
    use crate::{
        arch::{
            irq::{self, Context, Error, Handler, IrqStatus, Line},
            x86_64::{
                apic::local::{self, IpiDestination, IpiPriority},
                irq::vector::Vector,
            },
        },
        test::{ktest, wait},
        time::duration::Duration,
    };

    const TIMEOUT: Duration = Duration::from_millis(500);

    /// A line of the I/O APIC that no device of the test machine uses.
    const UNUSED_LINE: Line = Line::new(5);

    /// Raises the interrupt of `line` on the current CPU, with an IPI on its
    /// vector: the line is not raised by a device.
    fn raise(line: Line) {
        let vector = vector_of(line).expect("the line is enabled");
        local::send_ipi(IpiDestination::Current, IpiPriority::Fixed, vector);
    }

    /// Returns a handler that counts its calls in `counter`.
    fn counting(counter: &Arc<AtomicUsize>) -> Handler {
        let counter = Arc::clone(counter);
        Handler::closure(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            IrqStatus::Handled
        })
    }

    #[ktest]
    fn interrupt_is_dispatched_to_the_handler_of_its_line() {
        // 0: not called, 1: called with a wrong context, 2: right context.
        let result = Arc::new(AtomicUsize::new(0));
        let check = {
            let result = Arc::clone(&result);
            Handler::closure(move |context: &Context| {
                let ok = !context.from_user()
                    && context.instruction_pointer() != 0
                    && !context.irq_acknowledged()
                    && context.line() == Some(UNUSED_LINE);
                result.store(usize::from(ok) + 1, Ordering::SeqCst);
                IrqStatus::Handled
            })
        };
        let _registration = irq::request(UNUSED_LINE, "test", check).unwrap();
        raise(UNUSED_LINE);
        assert!(wait::until(TIMEOUT, || result.load(Ordering::SeqCst) == 2));
    }

    #[ktest]
    fn dropped_registration_is_no_longer_called() {
        let removed = Arc::new(AtomicUsize::new(0));
        let kept = Arc::new(AtomicUsize::new(0));
        drop(irq::request(UNUSED_LINE, "test", counting(&removed)).unwrap());
        // The closure of the dropped handler was dropped too.
        assert_eq!(Arc::strong_count(&removed), 1);

        let _registration = irq::request(UNUSED_LINE, "test", counting(&kept)).unwrap();
        raise(UNUSED_LINE);
        assert!(wait::until(TIMEOUT, || kept.load(Ordering::SeqCst) == 1));
        assert_eq!(removed.load(Ordering::SeqCst), 0);
    }

    #[ktest]
    fn vector_of_a_line_is_freed_with_its_registration() {
        let registration = irq::request(UNUSED_LINE, "test", counting(&Arc::default())).unwrap();
        let vector = vector_of(UNUSED_LINE).unwrap();
        assert_eq!(line_of(vector), Some(UNUSED_LINE));
        drop(registration);
        assert_eq!(vector_of(UNUSED_LINE), None);
        assert_eq!(line_of(vector), None);
    }

    #[ktest]
    fn handler_can_signal_the_end_of_interrupt_itself() {
        let counter = Arc::new(AtomicUsize::new(0));
        let handler = {
            let counter = Arc::clone(&counter);
            Handler::closure(move |context: &Context| {
                context.acknowledge_irq();
                // Acknowledging twice signals the end of interrupt only once.
                context.acknowledge_irq();
                assert!(context.irq_acknowledged());
                counter.fetch_add(1, Ordering::SeqCst);
                IrqStatus::Handled
            })
        };
        let _registration = irq::request(UNUSED_LINE, "test", handler).unwrap();
        // The local APIC still delivers the interrupts afterwards: the end of
        // each interrupt was signaled exactly once.
        for expected in 1..=3 {
            raise(UNUSED_LINE);
            assert!(wait::until(TIMEOUT, || counter.load(Ordering::SeqCst) == expected));
        }
    }

    #[ktest]
    fn system_interrupt_without_handler_is_acknowledged() {
        // Without an end of interrupt for this unused system vector, the
        // local APIC would not deliver the interrupts of lower priority, such
        // as the ones of the devices.
        let counter = Arc::new(AtomicUsize::new(0));
        let _registration = irq::request(UNUSED_LINE, "test", counting(&counter)).unwrap();
        let system = Vector::new(Vector::SYSTEM.start);
        local::send_ipi(IpiDestination::Current, IpiPriority::Fixed, system);
        raise(UNUSED_LINE);
        assert!(wait::until(TIMEOUT, || counter.load(Ordering::SeqCst) == 1));
    }

    #[ktest]
    fn allocated_vectors_are_device_vectors() {
        let mut vectors = Vectors::new();
        let vector = vectors.allocate(UNUSED_LINE).unwrap();
        assert_eq!(vector, Vector::new(Vector::DEVICES.start));
        assert_eq!(vectors.line_of_vector[vector.index()], Some(UNUSED_LINE));
        assert_eq!(vectors.free(UNUSED_LINE), vector);
        assert_eq!(vectors.line_of_vector[vector.index()], None);
    }

    #[ktest]
    fn all_the_device_vectors_can_be_allocated() {
        let mut vectors = Vectors::new();
        let lines: Vec<Line> = (0..Vector::DEVICES.len())
            .map(|number| Line::new(u32::try_from(number).unwrap()))
            .collect();
        let allocated: Vec<Vector> = lines
            .iter()
            .map(|&line| vectors.allocate(line).unwrap())
            .collect();
        assert!(
            allocated
                .iter()
                .all(|vector| Vector::DEVICES.contains(&vector.as_u8()))
        );
        let extra = Line::new(u32::try_from(lines.len()).unwrap());
        assert_eq!(vectors.allocate(extra), Err(Error::NoFreeVector));

        assert_eq!(vectors.free(lines[10]), allocated[10]);
        assert_eq!(vectors.allocate(extra), Ok(allocated[10]));
    }

    #[ktest(should_panic)]
    fn freeing_a_line_without_vector_panics() {
        let mut vectors = Vectors::new();
        vectors.allocate(UNUSED_LINE).unwrap();
        vectors.free(UNUSED_LINE);
        vectors.free(UNUSED_LINE);
    }
}
