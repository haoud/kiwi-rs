use macros::{init, per_cpu};

use crate::{
    arch::{self, x86_64},
    library::{align::PageAligned, lock::spin::Spinlock, stack::Stack},
};

/// The stacks of the Interrupt Stack Table (IST): the CPU switches to one of
/// them, whatever the current stack is, when an exception whose IDT descriptor
/// names it occurs. They are used for the exceptions that can occur when the
/// current stack is unusable (a kernel stack overflow causes a double fault)
/// or at any time, even in the middle of a stack switch (NMI, machine check).
///
/// The values are the indexes written in the IDT descriptors: the IST entries
/// are numbered from 1, 0 meaning that the current stack is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum InterruptStack {
    /// The stack of the double fault exception (#DF).
    DoubleFault = 1,

    /// The stack of the non-maskable interrupt (NMI).
    Nmi = 2,

    /// The stack of the machine check exception (#MC).
    MachineCheck = 3,
}

impl InterruptStack {
    /// All the interrupt stacks, allocated for each CPU core.
    pub const ALL: [Self; 3] = [Self::DoubleFault, Self::Nmi, Self::MachineCheck];

    /// The size of each interrupt stack, in bytes. The handlers only build and
    /// log a report before panicking, but unoptimized builds use much more
    /// stack than optimized ones.
    #[cfg(debug_assertions)]
    pub const SIZE: usize = 16 * 4096; // 64 KiB
    #[cfg(not(debug_assertions))]
    pub const SIZE: usize = 4 * 4096; // 16 KiB

    /// Returns the index of the stack in the IST, as written in an IDT
    /// descriptor (from 1 to 7).
    #[must_use]
    pub const fn index(self) -> u8 {
        self as u8
    }
}

/// The type of an interrupt stack.
type IstStack = Stack<u8, { InterruptStack::SIZE }, PageAligned>;

/// Represents the Task State Segment (TSS) structure. It is used by the
/// interrupt to determine which stack to use when handling an interrupt and
/// to determine which I/O ports are available to the running process.
/// See Intel Vol. 3A §7.2 for more details.
#[repr(C, packed)]
pub struct TaskStateSegment {
    reserved_1: u32,
    stacks: [u64; 3],
    reserved_2: u64,
    ist: [u64; 7],
    reserved_3: u64,
    reserved_4: u16,
    iomap_base: u16,
}

impl TaskStateSegment {
    /// Creates an empty TSS, without stacks and without I/O permission map.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub const fn new() -> Self {
        Self {
            reserved_1: 0,
            stacks: [0; 3],
            reserved_2: 0,
            ist: [0; 7],
            reserved_3: 0,
            reserved_4: 0,
            iomap_base: core::mem::size_of::<Self>() as u16,
        }
    }
}

impl Default for TaskStateSegment {
    fn default() -> Self {
        Self::new()
    }
}

/// The TSS used by the kernel. Each CPU core has its own TSS, so this structure
/// is not shared between CPU cores.
#[per_cpu]
static TSS: Spinlock<TaskStateSegment> = Spinlock::new(TaskStateSegment::new());

/// Initialize the TSS for the current CPU core.
///
/// # Safety
/// The caller must call this function only once during the initialization of
/// the kernel and after the per-CPU data has been initialized as well as the
/// GDT structure.
///
/// # Panics
/// Panics if the boot allocator cannot allocate the interrupt stacks of the
/// current CPU core (see [`arch::boot::allocate`]).
#[init]
pub unsafe fn setup() {
    TSS.local().with_lock(|tss| {
        for stack in InterruptStack::ALL {
            // The interrupt stacks are allocated with the boot allocator, like
            // the per-CPU data, because the heap is not available yet when the
            // first CPU core is initialized. They are never freed.
            // The memory is allocated with the alignment of a stack.
            #[allow(clippy::cast_ptr_alignment)]
            let memory = arch::boot::allocate(
                core::mem::size_of::<IstStack>(),
                core::mem::align_of::<IstStack>(),
            )
            .cast::<IstStack>();

            // SAFETY: The memory is valid for reads and writes, properly
            // aligned and large enough for a stack, and nothing else uses it.
            // A stack only contains uninitialized bytes, so the memory does
            // not need to be initialized to be a valid stack.
            let memory: &'static IstStack = unsafe { &*memory };
            tss.ist[usize::from(stack.index() - 1)] = memory.top().addr() as u64;
        }
        x86_64::gdt::load_tss(core::ptr::from_ref(&*tss));
    });

    x86_64::opcode::ltr(x86_64::gdt::Selector::TSS.value());
}

/// Set the kernel stack for the current CPU core. This will be used by the
/// interrupt handler when a trap occurs in user mode and the CPU needs to
/// switch to the kernel stack before pushing the interrupt frame on the stack.
///
/// # Safety
/// The caller must ensure that the provided stack is valid and will remain
/// valid until another stack is set for the current CPU core. The stack
/// should be properly aligned, big enough and accessible from both read and
/// write operations.
pub unsafe fn set_kernel_stack(rsp: u64) {
    TSS.local().lock().stacks[0] = rsp;
}
