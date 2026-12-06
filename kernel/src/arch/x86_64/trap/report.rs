//! The report of a CPU exception: everything needed to find its cause, logged
//! when a kernel thread is killed and when the kernel panics.
use core::fmt;

use bitflags::bitflags;

use super::Exception;
use crate::arch::{
    addr::VirtualAddress,
    x86_64::cpu::{self, InterruptFrame},
};

/// The maximum number of frames printed in a backtrace. It bounds the walk
/// if the chain of frame pointers is corrupted and loops.
const MAX_BACKTRACE_FRAMES: usize = 32;

bitflags! {
    /// The error code of a page fault (Intel SDM vol. 3A, §5.7).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct PageFaultError: u64 {
        /// Set if the fault was caused by a page-level protection violation,
        /// clear if it was caused by a non-present page.
        const PRESENT = 1 << 0;

        /// Set if the access causing the fault was a write, clear if it was a
        /// read.
        const WRITE = 1 << 1;

        /// Set if the access was made in user mode (ring 3).
        const USER = 1 << 2;

        /// Set if a reserved bit was set in a paging-structure entry.
        const RESERVED_BIT = 1 << 3;

        /// Set if the access was an instruction fetch.
        const INSTRUCTION_FETCH = 1 << 4;

        /// Set if the fault was caused by a protection key.
        const PROTECTION_KEY = 1 << 5;

        /// Set if the access was a shadow-stack access.
        const SHADOW_STACK = 1 << 6;

        /// Set if the fault was caused by an SGX access-control violation.
        const SGX = 1 << 15;
    }
}

/// The descriptor table referenced by a selector error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DescriptorTable {
    /// The global descriptor table.
    Gdt,

    /// The interrupt descriptor table.
    Idt,

    /// The local descriptor table.
    Ldt,
}

/// The error code of the exceptions related to a segment or a gate: #TS, #NP,
/// #SS and #GP (Intel SDM vol. 3A, §6.13). A null error code means that the
/// exception is not related to a particular segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SelectorError {
    /// Set if the exception occurred during the delivery of an event external
    /// to the program, such as an interrupt.
    pub external: bool,

    /// The descriptor table that contains the descriptor.
    pub table: DescriptorTable,

    /// The index of the descriptor in its table.
    pub index: u16,
}

impl SelectorError {
    /// Decodes a selector error code.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub const fn new(code: u64) -> Self {
        let table = match (code >> 1) & 0b11 {
            0b00 => DescriptorTable::Gdt,
            0b10 => DescriptorTable::Ldt,
            _ => DescriptorTable::Idt,
        };
        Self {
            external: code & 1 != 0,
            table,
            index: ((code >> 3) & 0x1FFF) as u16,
        }
    }
}

impl fmt::Display for SelectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let table = match self.table {
            DescriptorTable::Gdt => "GDT",
            DescriptorTable::Idt => "IDT",
            DescriptorTable::Ldt => "LDT",
        };
        write!(f, "{table} index {}", self.index)?;
        if self.external {
            write!(f, ", external event")?;
        }
        Ok(())
    }
}

/// A backtrace of the kernel, walked through the chain of frame pointers
/// (`rbp`) when it is displayed.
///
/// Each frame starts with the saved `rbp` of the caller, followed by the
/// return address. The walk stops on a null frame pointer (the first frame of
/// a thread has `rbp = 0`), on a frame pointer that is not aligned or not in
/// the kernel address space, or after [`MAX_BACKTRACE_FRAMES`] frames.
///
/// The addresses are printed raw: they can be resolved with `addr2line -e`
/// on a kernel binary that is not stripped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backtrace {
    rip: usize,
    rbp: usize,
}

impl Backtrace {
    /// Creates the backtrace of the code that was running when the frame was
    /// saved.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub const fn new(frame: &InterruptFrame) -> Self {
        Self {
            rip: frame.rip.0 as usize,
            rbp: frame.rbp.0 as usize,
        }
    }

    /// Returns true if a frame pointer can be followed: it is aligned and
    /// both words of its frame are in the kernel address space.
    fn is_followable(rbp: usize) -> bool {
        rbp != 0
            && rbp.is_multiple_of(core::mem::align_of::<usize>())
            && matches!(VirtualAddress::new(rbp), VirtualAddress::Kernel(_))
            && rbp
                .checked_add(2 * core::mem::size_of::<usize>() - 1)
                .is_some_and(|end| matches!(VirtualAddress::new(end), VirtualAddress::Kernel(_)))
    }
}

impl fmt::Display for Backtrace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "  #0  {:#018x}", self.rip)?;
        let mut rbp = self.rbp;
        for depth in 1..MAX_BACKTRACE_FRAMES {
            if !Self::is_followable(rbp) {
                return Ok(());
            }

            // SAFETY: The frame pointer is aligned and its frame is in the
            // kernel address space. The kernel is compiled with frame pointers,
            // so it points to the saved frame pointer of the caller, followed
            // by the return address. If the chain is corrupted and the address
            // is not mapped, the read faults: the fault is then reported as a
            // nested exception by the trap handler.
            let (next, ret) = unsafe {
                let frame = core::ptr::with_exposed_provenance::<usize>(rbp);
                (frame.read_volatile(), frame.add(1).read_volatile())
            };
            // The first frame of a thread has no caller: what is read above it
            // is not a return address. Kernel code is in the kernel half.
            if !matches!(VirtualAddress::new(ret), VirtualAddress::Kernel(_)) {
                return Ok(());
            }
            write!(f, "\n  #{depth:<2} {ret:#018x}")?;

            // The stack grows downwards: the frame of a caller is always above
            // the frame of its callee. Anything else is a corrupted chain.
            if next <= rbp {
                return Ok(());
            }
            rbp = next;
        }
        write!(f, "\n  ...")
    }
}

/// The report of a CPU exception. It is captured as soon as possible in the
/// trap handler, since the control registers (CR2 in particular) can change
/// if another exception occurs, and displayed on several lines.
#[derive(Debug, Clone, Copy)]
pub struct ExceptionReport<'a> {
    vector: u8,
    frame: &'a InterruptFrame,
    cpu: u8,
    task: Option<usize>,
    cr0: u64,
    cr2: usize,
    cr3: usize,
    cr4: u64,
}

impl<'a> ExceptionReport<'a> {
    /// Captures the report of the exception with the given vector, whose
    /// interrupted context was saved in the given frame. The control registers
    /// are read now, and the task running on the current CPU is the task whose
    /// identifier is reported, if its lock is free.
    #[must_use]
    pub fn capture(vector: u8, frame: &'a InterruptFrame) -> Self {
        let cr2 = match cpu::cr2::read() {
            VirtualAddress::Kernel(address) => address.as_usize(),
            VirtualAddress::User(address) => address.as_usize(),
            VirtualAddress::Invalid(address) => address,
        };
        Self {
            vector,
            frame,
            cpu: crate::arch::smp::cpu_identifier(),
            task: crate::scheduler::try_current_task_id(),
            cr0: cpu::cr0::read().bits(),
            cr2,
            cr3: cpu::cr3::read().as_usize(),
            cr4: cpu::cr4::read().bits(),
        }
    }

    /// Returns the vector of the exception.
    #[must_use]
    pub const fn vector(&self) -> u8 {
        self.vector
    }

    /// Returns the exception, or `None` if the vector is reserved by the CPU
    /// and does not correspond to any known exception.
    #[must_use]
    pub const fn exception(&self) -> Option<Exception> {
        Exception::from_vector(self.vector)
    }

    /// Returns the name of the exception.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self.exception() {
            Some(exception) => exception.name(),
            None => "Reserved exception",
        }
    }

    /// Returns the address whose access caused the page fault. It is only
    /// meaningful for a page fault.
    #[must_use]
    pub const fn fault_address(&self) -> usize {
        self.cr2
    }

    /// Returns the backtrace of the interrupted code.
    #[must_use]
    pub const fn backtrace(&self) -> Backtrace {
        Backtrace::new(self.frame)
    }

    /// Writes the decoded error code of the exception, if the exception has
    /// one that can be decoded.
    fn fmt_error(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let error = self.frame.error;
        match self.exception() {
            Some(Exception::PageFault) => {
                let flags = PageFaultError::from_bits_retain(error);
                let access = if flags.contains(PageFaultError::INSTRUCTION_FETCH) {
                    "instruction fetch"
                } else if flags.contains(PageFaultError::WRITE) {
                    "write"
                } else {
                    "read"
                };
                let cause = if flags.contains(PageFaultError::PRESENT) {
                    "protection violation"
                } else {
                    "page not present"
                };
                let mode = if flags.contains(PageFaultError::USER) {
                    "user"
                } else {
                    "kernel"
                };
                writeln!(
                    f,
                    "{mode} {access} at {:#018x}: {cause} ({flags:?})",
                    self.cr2
                )
            }
            Some(
                Exception::InvalidTss
                | Exception::SegmentNotPresent
                | Exception::StackSegmentFault
                | Exception::GeneralProtection,
            ) if error != 0 => {
                writeln!(f, "selector: {}", SelectorError::new(error))
            }
            _ => Ok(()),
        }
    }
}

impl fmt::Display for ExceptionReport<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let frame = self.frame;
        write!(
            f,
            "{} (vector {}) on CPU {}",
            self.name(),
            self.vector,
            self.cpu
        )?;
        match self.task {
            Some(task) => writeln!(f, ", task {task}")?,
            None => writeln!(f, ", no task")?,
        }
        writeln!(
            f,
            "rip {:#018x}  rsp {:#018x}  error {:#x}",
            frame.rip.0, frame.rsp.0, frame.error
        )?;
        self.fmt_error(f)?;
        writeln!(
            f,
            "cs  {:#06x}  ss  {:#06x}  rflags {:#x} {:?}",
            frame.cs.0,
            frame.ss.0,
            frame.rflags.bits(),
            frame.rflags
        )?;
        writeln!(
            f,
            "rax {:#018x}  rbx {:#018x}  rcx {:#018x}",
            frame.rax.0, frame.rbx.0, frame.rcx.0
        )?;
        writeln!(
            f,
            "rdx {:#018x}  rsi {:#018x}  rdi {:#018x}",
            frame.rdx.0, frame.rsi.0, frame.rdi.0
        )?;
        writeln!(
            f,
            "rbp {:#018x}  r8  {:#018x}  r9  {:#018x}",
            frame.rbp.0, frame.r8.0, frame.r9.0
        )?;
        writeln!(
            f,
            "r10 {:#018x}  r11 {:#018x}  r12 {:#018x}",
            frame.r10.0, frame.r11.0, frame.r12.0
        )?;
        writeln!(
            f,
            "r13 {:#018x}  r14 {:#018x}  r15 {:#018x}",
            frame.r13.0, frame.r14.0, frame.r15.0
        )?;
        writeln!(
            f,
            "cr0 {:#018x}  cr2 {:#018x}  cr3 {:#018x}  cr4 {:#018x}",
            self.cr0, self.cr2, self.cr3, self.cr4
        )?;
        write!(f, "backtrace:\n{}", self.backtrace())
    }
}

#[cfg(test)]
mod tests {
    use alloc::{format, string::ToString};

    use super::{Backtrace, DescriptorTable, ExceptionReport, PageFaultError, SelectorError};
    use crate::{
        arch::x86_64::{
            cpu::{InterruptFrame, Register},
            trap::Exception,
        },
        test::ktest,
    };

    #[ktest]
    fn selector_error_is_decoded() {
        // GDT, index 5, not external.
        assert_eq!(
            SelectorError::new(5 << 3),
            SelectorError {
                external: false,
                table: DescriptorTable::Gdt,
                index: 5
            }
        );
        // IDT (both encodings), index 0x80, external.
        for table in [0b01, 0b11] {
            let error = SelectorError::new((0x80 << 3) | (table << 1) | 1);
            assert_eq!(error.table, DescriptorTable::Idt);
            assert_eq!(error.index, 0x80);
            assert!(error.external);
        }
        assert_eq!(SelectorError::new(0b100).table, DescriptorTable::Ldt);
        assert_eq!(SelectorError::new(3 << 3).to_string(), "GDT index 3");
    }

    #[ktest]
    fn page_fault_error_is_decoded() {
        let error = PageFaultError::from_bits_retain(0b10011);
        assert!(error.contains(PageFaultError::PRESENT | PageFaultError::WRITE));
        assert!(error.contains(PageFaultError::INSTRUCTION_FETCH));
        assert!(!error.contains(PageFaultError::USER));
    }

    /// Builds a report without reading the state of the CPU.
    fn report(vector: u8, frame: &InterruptFrame, cr2: usize) -> ExceptionReport<'_> {
        ExceptionReport {
            vector,
            frame,
            cpu: 1,
            task: Some(7),
            cr0: 0x8000_0011,
            cr2,
            cr3: 0x1000,
            cr4: 0x20,
        }
    }

    #[ktest]
    fn report_shows_the_context_of_a_page_fault() {
        let frame = InterruptFrame {
            rip: Register(0xFFFF_FFFF_8000_1234),
            rsp: Register(0xFFFF_8000_0010_0000),
            rax: Register(0xDEAD),
            error: 0b10, // Write to a page that is not present.
            ..Default::default()
        };
        let text = format!(
            "{}",
            report(Exception::PageFault.vector(), &frame, 0xFFFF_C000_0000_0000)
        );
        assert!(text.starts_with("Page fault (#PF) (vector 14) on CPU 1, task 7"));
        assert!(text.contains("rip 0xffffffff80001234"));
        assert!(text.contains("kernel write at 0xffffc00000000000: page not present"));
        assert!(text.contains("rax 0x000000000000dead"));
        assert!(text.contains("cr3 0x0000000000001000"));
        // The frame pointer is null: the backtrace only has the faulting
        // instruction.
        assert!(text.ends_with("backtrace:\n  #0  0xffffffff80001234"));
    }

    #[ktest]
    fn report_decodes_the_selector_of_a_general_protection_fault() {
        let frame = InterruptFrame {
            error: 0x10 << 3,
            ..Default::default()
        };
        let text = format!(
            "{}",
            report(Exception::GeneralProtection.vector(), &frame, 0)
        );
        assert!(text.contains("selector: GDT index 16"));
    }

    #[ktest]
    fn backtrace_follows_the_frame_pointers() {
        // Two frames built by hand in a single array, as function prologues
        // would: the saved frame pointer of the caller, then the return
        // address. The outer frame is above the inner one, like in a real call
        // chain, and has a null frame pointer, which ends the chain.
        let mut frames = [0usize, 0xFFFF_FFFF_8000_0200, 0, 0xFFFF_FFFF_8000_0300];
        let inner = frames.as_mut_ptr();
        // SAFETY: The pointer is valid for writes: it points to the first
        // element of the array.
        unsafe { inner.write(inner.wrapping_add(2).expose_provenance()) };

        let backtrace = Backtrace {
            rip: 0xFFFF_FFFF_8000_0100,
            rbp: inner.expose_provenance(),
        };
        assert_eq!(
            format!("{backtrace}"),
            "  #0  0xffffffff80000100\n  #1  0xffffffff80000200\n  #2  0xffffffff80000300"
        );
    }
}
