use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
};

use macros::{init, per_cpu};

use crate::{
    arch::x86_64::{
        self,
        cpu::{InterruptFrame, rflags},
        gdt,
        tss::InterruptStack,
    },
    library::lock::spin::Spinlock,
    scheduler::{self, preempt, task::TaskState},
};

mod report;

pub use report::{Backtrace, DescriptorTable, ExceptionReport, PageFaultError, SelectorError};

/// The exceptions of the CPU, with their vector (Intel SDM vol. 3A, table 6-1).
/// The vectors below [`Exception::VECTORS`] that are not listed are reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Exception {
    /// Divide error (#DE): a division by zero, or a quotient too large.
    DivideError = 0,
    /// Debug (#DB): a debug condition, such as a single step or a hardware
    /// breakpoint.
    Debug = 1,
    /// Non-maskable interrupt (NMI).
    NonMaskableInterrupt = 2,
    /// Breakpoint (#BP): the `int3` instruction.
    Breakpoint = 3,
    /// Overflow (#OF): the `into` instruction with the overflow flag set.
    Overflow = 4,
    /// Bound range exceeded (#BR): the `bound` instruction.
    BoundRangeExceeded = 5,
    /// Invalid opcode (#UD).
    InvalidOpcode = 6,
    /// Device not available (#NM): an FPU instruction while the FPU is
    /// unavailable.
    DeviceNotAvailable = 7,
    /// Double fault (#DF): an exception while delivering another exception.
    DoubleFault = 8,
    /// Coprocessor segment overrun, no longer raised by modern processors.
    CoprocessorSegmentOverrun = 9,
    /// Invalid TSS (#TS).
    InvalidTss = 10,
    /// Segment not present (#NP).
    SegmentNotPresent = 11,
    /// Stack-segment fault (#SS).
    StackSegmentFault = 12,
    /// General protection (#GP).
    GeneralProtection = 13,
    /// Page fault (#PF).
    PageFault = 14,
    /// x87 floating-point error (#MF).
    X87FloatingPoint = 16,
    /// Alignment check (#AC).
    AlignmentCheck = 17,
    /// Machine check (#MC): an internal error of the processor or of the bus.
    MachineCheck = 18,
    /// SIMD floating-point exception (#XM).
    SimdFloatingPoint = 19,
    /// Virtualization exception (#VE).
    Virtualization = 20,
    /// Control protection exception (#CP).
    ControlProtection = 21,
    /// Hypervisor injection exception (#HV).
    HypervisorInjection = 28,
    /// VMM communication exception (#VC).
    VmmCommunication = 29,
    /// Security exception (#SX).
    Security = 30,
}

impl Exception {
    /// The number of vectors reserved for the exceptions of the CPU: the
    /// vectors from 0 to 31. The vectors above are interrupts.
    pub const VECTORS: u8 = 32;

    /// Returns the vector of the exception.
    #[must_use]
    pub const fn vector(self) -> u8 {
        self as u8
    }

    /// Returns the exception with the given vector, or `None` if the vector is
    /// reserved or is not an exception but an interrupt.
    #[must_use]
    pub const fn from_vector(vector: u8) -> Option<Self> {
        Some(match vector {
            0 => Self::DivideError,
            1 => Self::Debug,
            2 => Self::NonMaskableInterrupt,
            3 => Self::Breakpoint,
            4 => Self::Overflow,
            5 => Self::BoundRangeExceeded,
            6 => Self::InvalidOpcode,
            7 => Self::DeviceNotAvailable,
            8 => Self::DoubleFault,
            9 => Self::CoprocessorSegmentOverrun,
            10 => Self::InvalidTss,
            11 => Self::SegmentNotPresent,
            12 => Self::StackSegmentFault,
            13 => Self::GeneralProtection,
            14 => Self::PageFault,
            16 => Self::X87FloatingPoint,
            17 => Self::AlignmentCheck,
            18 => Self::MachineCheck,
            19 => Self::SimdFloatingPoint,
            20 => Self::Virtualization,
            21 => Self::ControlProtection,
            28 => Self::HypervisorInjection,
            29 => Self::VmmCommunication,
            30 => Self::Security,
            _ => return None,
        })
    }

    /// Returns the name of the exception, with its mnemonic.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::DivideError => "Divide error (#DE)",
            Self::Debug => "Debug (#DB)",
            Self::NonMaskableInterrupt => "Non-maskable interrupt (NMI)",
            Self::Breakpoint => "Breakpoint (#BP)",
            Self::Overflow => "Overflow (#OF)",
            Self::BoundRangeExceeded => "Bound range exceeded (#BR)",
            Self::InvalidOpcode => "Invalid opcode (#UD)",
            Self::DeviceNotAvailable => "Device not available (#NM)",
            Self::DoubleFault => "Double fault (#DF)",
            Self::CoprocessorSegmentOverrun => "Coprocessor segment overrun",
            Self::InvalidTss => "Invalid TSS (#TS)",
            Self::SegmentNotPresent => "Segment not present (#NP)",
            Self::StackSegmentFault => "Stack-segment fault (#SS)",
            Self::GeneralProtection => "General protection (#GP)",
            Self::PageFault => "Page fault (#PF)",
            Self::X87FloatingPoint => "x87 floating-point error (#MF)",
            Self::AlignmentCheck => "Alignment check (#AC)",
            Self::MachineCheck => "Machine check (#MC)",
            Self::SimdFloatingPoint => "SIMD floating-point exception (#XM)",
            Self::Virtualization => "Virtualization exception (#VE)",
            Self::ControlProtection => "Control protection exception (#CP)",
            Self::HypervisorInjection => "Hypervisor injection exception (#HV)",
            Self::VmmCommunication => "VMM communication exception (#VC)",
            Self::Security => "Security exception (#SX)",
        }
    }
}

impl core::fmt::Display for Exception {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name())
    }
}

core::arch::global_asm!(include_str!("../asm/trap.asm"));

unsafe extern "C" {
    static interrupt_handlers: [TrapTrampoline; 256];
}

/// An IDT descriptor. An IDT descriptor is a 16 bytes structure that contains
/// the address of the handler, the segment selector and the descriptor flags.
/// For more details, see the Intel manual (Volume 3, Chapter 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, packed)]
pub struct Descriptor {
    offset_low: u16,
    selector: u16,
    flags: u16,
    offset_mid: u16,
    offset_high: u32,
    zero: u32,
}

impl Descriptor {
    /// Create a new uninitialized IDT descriptor. If this descriptor is read
    /// by the CPU, it will result in a general protection fault, and a triple
    /// fault and a reboot of the computer if the CPU doesn't have a proper
    /// exception handler set up.
    #[must_use]
    pub const fn uninitialized() -> Self {
        Self {
            selector: 0,
            offset_high: 0,
            offset_mid: 0,
            offset_low: 0,
            flags: 0,
            zero: 0,
        }
    }

    /// Update the IDT descriptor with the provided handler address. It will set
    /// the segment selector to the kernel code segment and the flags to 0x8E00
    /// (present, interrupt gate, DPL=0), with the index of the interrupt stack
    /// on which the CPU switches before calling the handler, if any.
    #[allow(clippy::cast_possible_truncation)]
    pub fn write(&mut self, trampoline: &'static TrapTrampoline, stack: Option<InterruptStack>) {
        let address = trampoline.as_ptr().addr() as u64;
        self.selector = gdt::Selector::KERNEL_CODE.value();
        self.offset_high = (address >> 32) as u32;
        self.offset_mid = (address >> 16) as u16;
        self.offset_low = address as u16;
        self.flags = 0x8E00 | stack.map_or(0, |stack| u16::from(stack.index()));
        self.zero = 0;
    }
}

/// An IDT register. It is used to load the IDT in the current CPU core using
/// the `lidt` instruction. It is a simple wrapper around a 16-bits limit and
/// a 64-bits base address that represents the IDT in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, packed)]
pub struct Register {
    limit: u16,
    base: u64,
}

impl Register {
    /// Creates a new IDT register with the global IDT table.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn new() -> Self {
        Self {
            limit: (core::mem::size_of::<[Descriptor; 256]>() - 1) as u16,
            base: TABLE.lock().as_ptr() as u64,
        }
    }

    /// Load the IDT register with the current table in the current CPU core
    /// using the `lidt` instruction.
    ///
    /// # Safety
    /// The caller must ensure that the IDT was properly initialized before
    /// calling this function, and that the IDT will remain valid for the
    /// entire lifetime of the kernel or until another IDT is loaded in the
    /// CPU.
    pub unsafe fn load(&self) {
        x86_64::opcode::lidt(core::ptr::from_ref::<Self>(self) as usize);
    }
}

impl Default for Register {
    fn default() -> Self {
        Self::new()
    }
}

/// A trap trampoline. It is a simple wrapper around the 16 bytes of the
/// handler code defined in the `asm/trap.asm` file. It is used to get a
/// pointer to the start of the handler code, which is needed to set up the
/// IDT descriptors.
#[repr(C, align(16))]
pub struct TrapTrampoline {
    opcodes: [u8; 16],
}

impl TrapTrampoline {
    /// Returns a pointer to itself.
    #[must_use]
    pub const fn as_ptr(&'static self) -> *const Self {
        core::ptr::from_ref::<Self>(self)
    }
}

/// The global IDT table, shared between all CPU cores.
static TABLE: Spinlock<[Descriptor; 256]> = Spinlock::new([Descriptor::uninitialized(); 256]);

/// A flag to ensure that the IDT is only initialized once. It is set to true
/// after the first call to `setup`, and it is used to only initialize the IDT
/// once. We could still allow the IDT to be initialized multiple times, but it
/// is not necessary and it is better to prevent it.
static INITIALIZED: AtomicBool = AtomicBool::new(false);

/// Initializes the IDT and loads it in the current CPU core. If the IDT is
/// not yet initialized, it will initialize it with the handlers defined in the
/// `asm/trap.asm` file.
///
/// # Safety
/// The caller must call this function only once during the initialization of
/// the kernel and after the per-CPU data has been initialized.
#[init]
pub unsafe fn setup() {
    if !INITIALIZED.swap(true, Ordering::SeqCst) {
        TABLE
            .lock()
            .iter_mut()
            .zip(&interrupt_handlers)
            .enumerate()
            .for_each(|(vector, (descriptor, handler))| {
                descriptor.write(handler, interrupt_stack(vector));
            });
    }

    Register::default().load();
}

/// Returns the interrupt stack on which the CPU switches to handle the given
/// vector, or `None` if the handler runs on the current stack.
///
/// The double fault and the machine check exceptions can occur when the
/// current stack is unusable (a stack overflow causes a double fault), and the
/// NMI can occur at any time, even in the middle of a stack switch.
fn interrupt_stack(vector: usize) -> Option<InterruptStack> {
    match Exception::from_vector(u8::try_from(vector).ok()?)? {
        Exception::NonMaskableInterrupt => Some(InterruptStack::Nmi),
        Exception::DoubleFault => Some(InterruptStack::DoubleFault),
        Exception::MachineCheck => Some(InterruptStack::MachineCheck),
        _ => None,
    }
}

/// Where the trap handler returns. It is read by the assembly code defined in
/// the `asm/trap.asm` file after the trap handler returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TrapExit {
    /// Resume the interrupted code directly, even if it is a thread. This is
    /// required when the handler runs on an interrupt stack: the context of
    /// the thread must not be saved there, since the next trap using the
    /// same interrupt stack would overwrite it. It is also what a thread
    /// with the preemption disabled gets (see [`trap_handler`]).
    Resume = 0,

    /// If a thread was interrupted, save its context and return to the
    /// scheduler, which decides whether the thread continues. Otherwise,
    /// resume the interrupted code.
    /// A trap nested in a trap handler always resumes that handler instead.
    Scheduler = 1,
}

/// The trap handler. It is called by the assembly code defined in the
/// `asm/trap.asm` file when a trap occurs. It is common for all traps,
/// allowing to handle all traps in a single place.
///
/// `scheduler_stack` is the stack pointer of the scheduler saved before the
/// trap (see [`x86_64::percpu::PerCpuArchData::kstack`]): it is zero unless
/// the trap interrupted a thread.
///
/// A thread with a preemption guard alive (see [`crate::scheduler::preempt`])
/// is always resumed: [`TrapExit::Scheduler`] becomes [`TrapExit::Resume`],
/// and the thread returns to the scheduler when it drops its last guard.
/// A fault only returns [`TrapExit::Scheduler`] to kill the thread, which it
/// never does with the preemption disabled (see [`is_killable_thread`]).
///
/// # Safety
/// This function should only be called by the assembly code defined in the
/// `asm/trap.asm` file, and you should not use it directly in Rust code. It
/// is marked as public because it must be accessible from the assembly code,
/// but it is not intended to be used by other Rust code. This is why it is
/// marked as `unsafe`: calling this function directly from Rust code is UB.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn trap_handler(
    frame: &mut InterruptFrame,
    scheduler_stack: usize,
) -> TrapExit {
    let vector = (frame.data & 0xFF) as u8;
    let exit = if vector < Exception::VECTORS {
        exception(vector, frame, scheduler_stack != 0)
    } else {
        x86_64::irq::dispatch(x86_64::irq::Vector::new(vector), frame)
    };
    if exit == TrapExit::Scheduler && preempt::count() != 0 {
        // The thread returns to the scheduler once its last guard is dropped.
        // A trap that interrupted the scheduler or a trap handler defers
        // nothing.
        if scheduler_stack != 0 {
            preempt::set_pending();
        }
        TrapExit::Resume
    } else {
        exit
    }
}

/// Set while the current CPU handles a fault, to detect a fault that occurs
/// while the report of another one is built.
#[per_cpu]
static HANDLING_FAULT: Cell<bool> = Cell::new(false);

/// Handles an exception of the CPU:
/// - A breakpoint (#BP) or a debug exception (#DB) is logged, and the
///   interrupted code resumes: both are meant to debug the kernel.
/// - A non-maskable interrupt freezes the CPU if the kernel is panicking (the
///   panicking CPU sends one to every other CPU), and is logged otherwise.
/// - Any other exception is a fault (see [`fault`]).
///
/// `thread` tells whether the exception interrupted a thread.
fn exception(vector: u8, frame: &InterruptFrame, thread: bool) -> TrapExit {
    match Exception::from_vector(vector) {
        Some(Exception::Breakpoint | Exception::Debug) => {
            log::warn!("{}", ExceptionReport::capture(vector, frame));
            TrapExit::Resume
        }
        Some(Exception::NonMaskableInterrupt) => {
            if x86_64::lang::panicking() {
                // Nothing is logged: the frozen CPU may hold the lock of the
                // log, which the panicking CPU needs.
                x86_64::cpu::freeze();
            }
            log::warn!(
                "Unexpected non-maskable interrupt\n{}",
                ExceptionReport::capture(vector, frame)
            );
            TrapExit::Resume
        }
        _ => fault(vector, frame, thread),
    }
}

/// Handles a fault, from which the interrupted code cannot recover: returning
/// to it would execute the faulting instruction again, forever.
///
/// If the fault occurred in a kernel thread that can be killed safely (see
/// [`is_killable_thread`]), the thread is killed, and the kernel continues.
/// Otherwise, the kernel panics with a detailed report. A double fault and a
/// machine check always make the kernel panic, since the state of the kernel
/// or of the hardware can no longer be trusted.
///
/// # Panics
/// Panics if the fault cannot be recovered from, as explained above, or if
/// another fault occurs while the report of a fault is built (for example, if
/// the backtrace follows a corrupted frame pointer).
fn fault(vector: u8, frame: &InterruptFrame, thread: bool) -> TrapExit {
    let name = Exception::from_vector(vector).map_or("Reserved exception", Exception::name);
    // If the report of a first fault faulted again, only the essential
    // information is given.
    assert!(
        !HANDLING_FAULT.local().replace(true),
        "{name} at {:#x} while handling another fault",
        frame.rip.0
    );

    let report = ExceptionReport::capture(vector, frame);
    let fatal = matches!(
        Exception::from_vector(vector),
        Some(Exception::DoubleFault | Exception::MachineCheck)
    );
    assert!(!fatal && is_killable_thread(frame, thread), "{report}");

    log::error!("Kernel thread killed by an exception\n{report}");
    scheduler::change_current_task_state(TaskState::Killed);
    scheduler::set_need_reschedule(true);
    HANDLING_FAULT.local().set(false);
    TrapExit::Scheduler
}

/// Returns true if the fault saved in the frame occurred in a kernel thread
/// that can be killed without endangering the rest of the kernel:
/// - The fault interrupted a thread (`thread`) in kernel mode, not one of its
///   trap handlers: a handler only borrows the stack of the thread, and cannot
///   be abandoned (it may hold locks, or not have signaled the end of its
///   interrupt yet).
/// - The interrupts were enabled. Otherwise, the thread may hold a spinlock
///   (which disables the interrupts), or be in a section that must not be
///   interrupted: the kernel cannot know which locks would never be released,
///   nor which state would be left inconsistent.
/// - The preemption was enabled, for the same reasons. A thread killed with the
///   preemption disabled would also leave its CPU unpreemptible for good, and
///   the trap would resume it at the faulting instruction (see
///   [`trap_handler`]).
///
/// The resources owned by a killed thread (its closure, the memory it
/// allocated...) are leaked, since the kernel cannot unwind its stack.
fn is_killable_thread(frame: &InterruptFrame, thread: bool) -> bool {
    thread
        && frame.cs.0 == u64::from(gdt::Selector::KERNEL_CODE.value())
        && frame.rflags.contains(rflags::Flags::IF)
        && preempt::count() == 0
}

#[cfg(test)]
mod tests {
    use super::Exception;
    use crate::{arch::x86_64::percpu, scheduler::preempt, test::ktest};

    #[ktest]
    fn a_trap_that_resumes_a_thread_restores_its_scheduler_stack() {
        // The tests run in a thread. The preemption is disabled so that it
        // does not move to another CPU, whose scheduler has another stack.
        preempt::without(|| {
            let kstack = percpu::kstack();
            assert_ne!(kstack, 0);
            // SAFETY: A breakpoint only raises an exception, after which the
            // code resumes at the next instruction.
            unsafe { core::arch::asm!("int3") };
            assert_eq!(percpu::kstack(), kstack);
        });
    }

    #[ktest]
    fn exception_vector_round_trips() {
        for vector in 0..Exception::VECTORS {
            if let Some(exception) = Exception::from_vector(vector) {
                assert_eq!(exception.vector(), vector);
            }
        }
        assert_eq!(Exception::from_vector(14), Some(Exception::PageFault));
        assert_eq!(Exception::PageFault.vector(), 14);
    }

    #[ktest]
    fn reserved_vectors_and_interrupts_are_not_exceptions() {
        for vector in [15, 22, 23, 24, 25, 26, 27, 31, 32, 255] {
            assert_eq!(Exception::from_vector(vector), None);
        }
    }

    #[ktest]
    fn exception_names_have_their_mnemonic() {
        assert_eq!(Exception::DivideError.name(), "Divide error (#DE)");
        assert_eq!(
            alloc::format!("{}", Exception::GeneralProtection),
            "General protection (#GP)"
        );
    }
}
