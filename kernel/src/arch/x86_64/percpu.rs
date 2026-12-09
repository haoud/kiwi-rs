use core::{
    mem::offset_of,
    sync::atomic::{Ordering, compiler_fence},
};

use static_assertions::const_assert_eq;

use crate::arch::{percpu::PerCpuStorage, x86_64::msr};

/// A structure representing the per-CPU data for the `x86_64` architecture,
/// at the start of the per-CPU area of each CPU. We can use this space to
/// retrieve the base address of the per-CPU data area and to store the kernel
/// and user stack pointers during a syscall.
///
/// The assembly code reads its fields at fixed offsets from GS (`gs:0x08` in
/// `thread.asm` and `trap.asm`), so its layout is fixed with `repr(C)` and
/// checked below.
#[repr(C)]
pub struct PerCpuArchData {
    /// The base address of the per-CPU data.
    pub percpu_base: usize,

    /// The stack pointer of the scheduler, to which the CPU returns when its
    /// thread traps. It is zero unless the CPU runs a thread outside of a trap
    /// handler: a trap clears it while its handler runs (see `trap.asm`), so
    /// that a nested trap never returns to the scheduler.
    pub kstack: usize,

    /// The saved user stack pointer to restore when returning from a syscall.
    pub ustack: usize,

    /// The number of preemption guards alive on this CPU (see
    /// [`crate::scheduler::preempt`]). It is updated with a single
    /// instruction relative to GS, so that the thread cannot move to another
    /// CPU between reading the address of the counter and writing it.
    pub preempt_count: usize,

    /// The nesting of the interrupt guards of this CPU (see
    /// [`crate::arch::irq::IrqGuard`]): bit 0 ([`IRQ_STATE_ENABLED`]) is set if
    /// the interrupts were enabled before the first guard, and is stale while
    /// no guard is alive; the other bits count the guards, in units of
    /// [`IRQ_DEPTH_ONE`]. One word lets the first guard write both at once.
    pub irq_nesting: usize,
}

const_assert_eq!(offset_of!(PerCpuArchData, percpu_base), 0x00);
const_assert_eq!(offset_of!(PerCpuArchData, kstack), 0x08);
const_assert_eq!(offset_of!(PerCpuArchData, ustack), 0x10);
const_assert_eq!(offset_of!(PerCpuArchData, preempt_count), 0x18);
const_assert_eq!(offset_of!(PerCpuArchData, irq_nesting), 0x20);

/// The bit of [`PerCpuArchData::irq_nesting`] set if the interrupts were
/// enabled before the first guard.
const IRQ_STATE_ENABLED: usize = 1;

/// The value one guard adds to [`PerCpuArchData::irq_nesting`].
const IRQ_DEPTH_ONE: usize = 2;

/// Reserves the [`PerCpuArchData`] at the start of the per-CPU section. The
/// linker script places the `.data.percpu.header` section before all the
/// per-CPU variables, so the space it reserves always matches the size of the
/// structure, and its offset is 0 (which a test checks).
#[used]
#[unsafe(link_section = ".data.percpu.header")]
static HEADER: PerCpuStorage<PerCpuArchData> =
    // SAFETY: The storage is placed in the per-CPU section, at its start.
    unsafe { PerCpuStorage::new() };

/// Initializes the per-CPU data area for the current CPU: writes its header,
/// then sets up the GS segment register to point to it. The header is written
/// first, so that GS never points to an area whose `gs:0` is not its base.
///
/// # Safety
/// The caller must ensure that the `percpu` pointer points to a valid per-CPU
/// data area, accessible in both read and write mode, is properly aligned and
/// is large enough to hold the per-CPU data structure. Additionally, the caller
/// must ensure that this function is called only once per CPU.
/// If you are not the [``crate::arch::percpu::setup_at``] function, you should
/// not use this function at all, as it is intended for internal use only.
pub unsafe fn setup(percpu: *mut u8) {
    let percpu_start = percpu.addr() as u64;
    let arch_percpu = PerCpuArchData {
        percpu_base: percpu.addr(),
        kstack: 0,
        ustack: 0,
        preempt_count: 0,
        irq_nesting: 0,
    };

    // SAFETY: The pointer is valid, aligned like the per-CPU section, whose
    // alignment is at least the one of the header, and the header is at its
    // start, as checked by the tests.
    #[allow(clippy::cast_ptr_alignment)]
    unsafe {
        core::ptr::write(percpu.cast::<PerCpuArchData>(), arch_percpu);
    }

    // `msr::write` is declared as not touching the memory: without the fence,
    // the compiler could move the write of the header after it.
    compiler_fence(Ordering::SeqCst);
    msr::write(msr::Register::KERNEL_GS_BASE, percpu_start);
    msr::write(msr::Register::GS_BASE, percpu_start);
}

/// Sets the kernel stack pointer for the current CPU by writing the provided
/// `kstack` value to the GS segment register at offset 0x08.
///
/// Remember that the kernel stack pointer must be aligned at least to 16
/// bytes, and that the kernel stack grows downwards, so the `kstack` pointer
/// should point to the top of the allocated memory area for the kernel stack
///
/// # Safety
/// The caller must ensure that the `kstack` pointer points to a valid kernel
/// stack, accessible in both read and write mode, is properly aligned and is
/// large enough to hold the kernel stack. Additionally, the caller must ensure
/// that the stack pointer stays valid until another kernel stack is set, and
/// that this function is called after the per-CPU data area has been
/// initialized with [`setup`].
pub unsafe fn set_kstack(kstack: usize) {
    core::arch::asm!(
        "mov gs:0x08, {}",
        in(reg) kstack,
        options(nostack, preserves_flags)
    );
}

/// Returns the stack pointer of the scheduler saved for the current CPU (see
/// [`PerCpuArchData::kstack`]): zero unless the CPU runs a thread outside of
/// a trap handler.
///
/// The per-CPU data area must have been initialized with [`setup`].
#[must_use]
pub fn kstack() -> usize {
    let kstack: usize;
    // SAFETY: Reading the per-CPU data area after it has been initialized is
    // safe, and offset 0x08 always contains the saved kernel stack pointer.
    unsafe {
        core::arch::asm!(
            "mov {}, gs:0x08",
            out(reg) kstack,
            options(nostack, readonly, preserves_flags)
        );
    }
    kstack
}

/// Sets the user stack pointer for the current CPU by writing the provided
/// `ustack` value to the GS segment register at offset 0x10.
///
/// Remember that the user stack pointer must be aligned at least to 16
/// bytes, and that the user stack grows downwards, so the `ustack` pointer
/// should point to the top of the allocated memory area for the user stack.
///
/// # Safety
/// The caller must ensure that the `ustack` pointer points to a valid user
/// stack, accessible in both read and write mode, is properly aligned and is
/// large enough to hold the user stack. Additionally, the caller must ensure
/// that the stack pointer stay valid until another user stack is set, and
/// that this function is called after the per-CPU data area has been
/// initialized with [`setup`].
pub unsafe fn set_ustack(ustack: usize) {
    core::arch::asm!(
        "mov gs:0x10, {}",
        in(reg) ustack,
        options(nostack, preserves_flags)
    );
}

/// Increments the preemption counter of the current CPU (see
/// [`PerCpuArchData::preempt_count`]).
///
/// A single `inc` cannot be split by an interrupt, so the counter of the CPU
/// that runs the instruction is the one incremented, even if the thread moves
/// to another CPU just before or just after. The assembly is not declared as
/// leaving the memory untouched: the compiler cannot move the accesses of the
/// critical section before it.
///
/// The per-CPU data area must have been initialized with [`setup`].
pub fn preempt_increment() {
    // SAFETY: The per-CPU data area is initialized, and offset 0x18 always
    // contains the preemption counter.
    unsafe {
        core::arch::asm!("inc qword ptr gs:0x18", options(nostack));
    }
}

/// Decrements the preemption counter of the current CPU (see
/// [`preempt_increment`], whose properties it shares).
///
/// The per-CPU data area must have been initialized with [`setup`].
pub fn preempt_decrement() {
    // SAFETY: The per-CPU data area is initialized, and offset 0x18 always
    // contains the preemption counter.
    unsafe {
        core::arch::asm!("dec qword ptr gs:0x18", options(nostack));
    }
}

/// Returns the preemption counter of the current CPU (see
/// [`PerCpuArchData::preempt_count`]).
///
/// The per-CPU data area must have been initialized with [`setup`].
#[must_use]
pub fn preempt_count() -> usize {
    let count: usize;
    // SAFETY: The per-CPU data area is initialized, and offset 0x18 always
    // contains the preemption counter.
    unsafe {
        core::arch::asm!(
            "mov {}, gs:0x18",
            out(reg) count,
            options(nostack, readonly, preserves_flags)
        );
    }
    count
}

/// Counts a new interrupt guard on the current CPU (see
/// [`PerCpuArchData::irq_nesting`]), and saves `enabled`, the state of the
/// interrupts before it, if it is the first one.
///
/// A non-maskable interrupt, whose handler can take guards, cannot corrupt the
/// nesting: before the single write of the first guard, it finds no guard and
/// leaves none; after, its guards nest.
///
/// # Safety
/// The interrupts must be disabled, so that the thread stays on its CPU
/// between reading the nesting and writing it, and the per-CPU data area must
/// have been initialized with [`setup`].
pub unsafe fn irq_guard_enter(enabled: bool) {
    // SAFETY: The caller guarantees that the interrupts are disabled and that
    // the per-CPU data area is initialized.
    unsafe {
        if irq_nesting() < IRQ_DEPTH_ONE {
            set_irq_nesting(IRQ_DEPTH_ONE | usize::from(enabled));
        } else {
            core::arch::asm!(
                "add qword ptr gs:0x20, {}",
                const IRQ_DEPTH_ONE,
                options(nostack)
            );
        }
    }
}

/// Uncounts an interrupt guard of the current CPU (see
/// [`PerCpuArchData::irq_nesting`]). If it was the last one, returns whether
/// the interrupts were enabled before the first guard.
///
/// A single `xadd` reads the nesting and lowers it, so no interrupt comes in
/// between; `lock` is useless, since only this CPU accesses it.
///
/// # Safety
/// A guard must be counted, and the per-CPU data area must have been
/// initialized with [`setup`].
#[must_use = "The interrupts must be restored after the last guard"]
pub unsafe fn irq_guard_exit() -> Option<bool> {
    let mut nesting = IRQ_DEPTH_ONE.wrapping_neg();
    // SAFETY: The caller guarantees that the per-CPU data area is initialized,
    // and offset 0x20 always contains the nesting of the interrupt guards.
    unsafe {
        core::arch::asm!(
            "xadd qword ptr gs:0x20, {}",
            inout(reg) nesting,
            options(nostack)
        );
    }
    debug_assert!(
        nesting >= IRQ_DEPTH_ONE,
        "More interrupt guards dropped than created"
    );
    (nesting < 2 * IRQ_DEPTH_ONE).then_some(nesting & IRQ_STATE_ENABLED != 0)
}

/// Returns the number of interrupt guards alive on the current CPU (see
/// [`PerCpuArchData::irq_nesting`]).
///
/// The per-CPU data area must have been initialized with [`setup`].
#[must_use]
pub fn irq_guards() -> usize {
    // SAFETY: The per-CPU data area is initialized.
    unsafe { irq_nesting() / IRQ_DEPTH_ONE }
}

/// See [`crate::arch::percpu::from_offset`] for documentation.
#[must_use]
pub fn from_offset<T>(offset: usize) -> *const T {
    let percpu: usize;

    // The GS segment register points to the base of the per-CPU data area.
    // Since we cannot read the value of GS directly (we could read it using
    // MSRs, but that would be too slow), we can read the value of the first
    // 8 bytes of the per-CPU data area, which contains the value of GS itself.
    //
    // SAFETY: Reading the first 8 bytes of the per-CPU data area after it has
    // been initialized is safe, as it will always contain the value of GS.
    unsafe {
        core::arch::asm!(
            "mov {}, gs:0",
            out(reg) percpu,
            options(nostack, readonly, preserves_flags)
        );
    }
    (percpu + offset) as *const T
}

/// Reads [`PerCpuArchData::irq_nesting`] of the current CPU.
///
/// # Safety
/// The per-CPU data area must have been initialized with [`setup`].
unsafe fn irq_nesting() -> usize {
    let nesting: usize;
    // SAFETY: The per-CPU data area is initialized, and offset 0x20 always
    // contains the nesting of the interrupt guards.
    unsafe {
        core::arch::asm!(
            "mov {}, gs:0x20",
            out(reg) nesting,
            options(nostack, readonly, preserves_flags)
        );
    }
    nesting
}

/// Writes [`PerCpuArchData::irq_nesting`] of the current CPU.
///
/// # Safety
/// The per-CPU data area must have been initialized with [`setup`].
unsafe fn set_irq_nesting(nesting: usize) {
    // SAFETY: The per-CPU data area is initialized, and offset 0x20 always
    // contains the nesting of the interrupt guards.
    unsafe {
        core::arch::asm!(
            "mov gs:0x20, {}",
            in(reg) nesting,
            options(nostack, preserves_flags)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HEADER, IRQ_DEPTH_ONE, IRQ_STATE_ENABLED, PerCpuArchData, from_offset, set_irq_nesting,
    };
    use crate::{
        arch::irq::{self, IrqGuard},
        test::ktest,
    };

    /// Reads the nesting through the header rather than its offset from GS,
    /// so that the tests check that both agree.
    fn nesting() -> usize {
        // SAFETY: The header starts the initialized per-CPU area of the CPU.
        // The callers read it with no guard alive, or with the interrupts
        // disabled, so on a CPU they stay on.
        unsafe { (*from_offset::<PerCpuArchData>(0)).irq_nesting }
    }

    #[ktest]
    fn header_is_at_the_start_of_the_per_cpu_area() {
        assert_eq!(HEADER.percpu_offset(), 0);
    }

    #[ktest]
    fn interrupt_guards_are_counted_in_the_header() {
        // SAFETY: The interrupts are enabled in the test threads.
        unsafe { irq::enable() };
        let outer = IrqGuard::new();
        assert_eq!(nesting(), IRQ_DEPTH_ONE | IRQ_STATE_ENABLED);
        let inner = IrqGuard::new();
        assert_eq!(nesting(), (2 * IRQ_DEPTH_ONE) | IRQ_STATE_ENABLED);
        drop(outer);
        assert_eq!(nesting(), IRQ_DEPTH_ONE | IRQ_STATE_ENABLED);
        drop(inner);
        assert!(irq::enabled());
        assert_eq!(nesting() / IRQ_DEPTH_ONE, 0);
    }

    #[ktest]
    fn the_first_interrupt_guard_overwrites_the_state_left_by_the_last_one() {
        // The last guard leaves the state bit behind, here as if the
        // interrupts were enabled: the next first guard must overwrite it.
        let (first, after) = irq::without_noguard(|| {
            // SAFETY: The interrupts are disabled and no guard is alive.
            unsafe { set_irq_nesting(IRQ_STATE_ENABLED) };
            let guard = IrqGuard::new();
            let first = nesting();
            drop(guard);
            (first, irq::enabled())
        });
        assert_eq!(first, IRQ_DEPTH_ONE);
        assert!(!after, "The last guard enabled the interrupts");
    }
}
