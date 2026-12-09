//! Per-CPU variables.
//!
//! A static annotated with `#[per_cpu]` has one copy per CPU. The linker
//! gathers the variables in the `.percpu` section, a template that is never
//! read nor written: each CPU has its own per-CPU area, as large and as
//! aligned as the template, and finds a variable in it at the same offset as
//! in the template. The area of the bootstrap processor is reserved by the
//! linker, so that it can be set up as the first action of the kernel, and the
//! one of each application processor is allocated by the bootstrap processor
//! before starting it.
//!
//! Each variable has a constructor, run on each CPU when its area is set up,
//! which writes the initial value of the variable. The initializer of the
//! variable is evaluated at compile time, so a constructor cannot read another
//! per-CPU variable, and the order of the constructors does not matter.
use core::{marker::PhantomData, mem::MaybeUninit, ops::Deref};

use crate::arch::{self, addr::PAGE_SIZE, irq::IrqGuard};

unsafe extern "C" {
    static __percpu_start: [u64; 0];
    static __percpu_end: [u64; 0];

    static __percpu_ctors_start: [u64; 0];
    static __percpu_ctors_end: [u64; 0];

    /// The per-CPU area of the bootstrap processor, reserved by the linker.
    static mut __percpu_bsp: [u64; 0];

    /// The alignment of the `.percpu` section: its address is the value.
    static __percpu_align: [u8; 0];
}

/// Represents uninitialized storage for a per-CPU variable of type `T`. This
/// should only be used internally by the `#[per_cpu]` macro but is public to
/// allow the macro to create instances of it for the variables annotated with
/// `#[per_cpu]` anywhere in the kernel.
///
/// It is transparent: the variable is at the address of the storage, which is
/// what [`PerCpu::local_unchecked`] relies on.
#[repr(transparent)]
pub struct PerCpuStorage<T> {
    inner: MaybeUninit<T>,
}

/// SAFETY: `PerCpuStorage<T>` is safe to be shared between threads because its
/// role is only to reserve memory in the `.percpu` section. It is never read
/// or written and does not hold any meaningful data.
unsafe impl<T> Sync for PerCpuStorage<T> {}

impl<T> PerCpuStorage<T> {
    /// Checks at compile time that `T` can be a per-CPU variable. It is
    /// evaluated by [`PerCpuStorage::new`], so the check fails at the
    /// compilation of the variable.
    const VALID: () = assert!(
        align_of::<T>() <= PAGE_SIZE,
        "A per-CPU variable cannot be aligned on more than a page"
    );

    /// Creates a new `PerCpuStorage<T>` that contains uninitialized memory for
    /// a value of type `T`.
    ///
    /// It does not compile if `T` is aligned on more than a page, the largest
    /// alignment of the per-CPU areas.
    ///
    /// # Safety
    /// The caller must ensure that the created `PerCpuStorage<T>` is properly
    /// placed in the `.percpu` section of the kernel.
    ///
    /// This function should only be used by the `#[per_cpu]` macro internally
    /// to create instances of `PerCpuStorage<T>` for the variables annotated
    /// with `#[per_cpu]`.
    #[must_use]
    pub const unsafe fn new() -> Self {
        let () = Self::VALID;
        Self {
            inner: MaybeUninit::uninit(),
        }
    }

    /// Returns the offset of the per-CPU variable in this `PerCpuStorage<T>`
    /// from the start of the per-CPU section.
    #[must_use]
    pub fn percpu_offset(&'static self) -> usize {
        // SAFETY: The pointer is a valid pointer to a location in the per-CPU
        // section of the kernel that contains a properly aligned value of type
        // `T` (as guaranteed by the `#[per_cpu]` macro that creates instances
        // of `PerCpuStorage<T>`).
        unsafe { get_offset(self.inner.as_ptr()) }
    }
}

/// Represents a per-CPU variable of type `T`. This struct provides methods to
/// safely access the per-CPU variable for the current CPU.
///
/// # Note
/// Do not use this struct directly, instead use the `#[per_cpu]` macro on a
/// static variable to create a per-CPU variable and access it through the
/// generated API.
pub struct PerCpu<T> {
    storage: *const PerCpuStorage<T>,
}

/// SAFETY: `PerCpu<T>` can be shared between threads, because each CPU only
/// accesses its own copy of the variable:
/// - While a [`PerCpuGuard`] is alive, the interrupts of the CPU are disabled,
///   so the thread cannot be preempted and moved to another CPU: only the CPU
///   that owns the copy uses the reference of the guard.
/// - A value can leave the guard, though: cloned (an `Rc` that shares its
///   counter with the copy) or moved (`RefCell::replace`, `Cell::take`). The
///   thread can then move to another CPU with it, while the copy stays on the
///   first one. This is why `T` must be [`Send`].
///
/// NOTE: Synchronous traps can still break aliasing rules in unexpected ways,
/// therefore the caller must ensure that no synchronous traps can occur while
/// accessing the variable. Failing to do so will lead to undefined behavior.
unsafe impl<T: Send> Sync for PerCpu<T> {}

impl<T> PerCpu<T> {
    /// Creates a new `PerCpu<T>` that provides access to the per-CPU variable.
    ///
    /// # Safety
    /// This function should only be used by the `#[per_cpu]` macro internally
    /// to ensure that the following conditions are met:
    /// - The pointer provided to this function must be a valid pointer to a
    ///   `PerCpuStorage<T>` instance that is properly placed in the `.percpu`
    ///   section of the kernel.
    /// - The `PerCpuStorage<T>` instance pointed to by the provided pointer
    ///   must contain a properly aligned value of type `T`.
    #[must_use]
    pub const unsafe fn new(storage: *const PerCpuStorage<T>) -> Self {
        Self { storage }
    }

    /// Returns a guard that provides access to the per-CPU variable for the
    /// current CPU.
    ///
    /// The per-CPU area of each CPU is set up by its first action ([`setup`]
    /// on the bootstrap processor, [`setup_at`] on the others), and the
    /// variable is constructed when it returns: no code can call this function
    /// before.
    #[must_use]
    pub fn local(&'static self) -> PerCpuGuard<'static, T> {
        // The interrupts must be disabled before getting the address of the
        // variable. Otherwise, the thread could be preempted in between and
        // resumed on another CPU, with a reference to the variable of the
        // previous CPU. `irq::without` cannot be used here, since the interrupts
        // must stay disabled until the returned guard is dropped.
        let irq_guard = IrqGuard::new();

        // SAFETY: The pointer is not null and can be converted to a reference:
        // - The pointer is properly aligned for `T`
        // - The pointer points to a valid value of type `T`
        // - We don't violate any aliasing rules by creating a reference to it
        // We encapsulate the reference into a `PerCpuGuard` to ensure that
        // the interrupts, and therefore the preemption, are disabled while
        // the reference is alive.
        let inner = unsafe { self.local_unchecked().as_ref().unwrap_unchecked() };
        PerCpuGuard::new(irq_guard, inner)
    }

    /// Get a raw pointer to the per-CPU variable for the current CPU without
    /// any safety checks.
    ///
    /// # Safety
    /// The caller must ensure that the per-CPU storage has been properly
    /// initialized before calling this function. The caller must be careful
    /// to not break aliasing rules when using the returned pointer (be aware
    /// of preemption, interruptions and exceptions that can break aliasing
    /// rules in unexpected ways !).
    #[must_use]
    pub unsafe fn local_unchecked(&'static self) -> *const T {
        from_offset(get_offset(self.storage))
    }
}

/// A guard giving access to the copy of a per-CPU variable of the current CPU,
/// with the interrupts of the CPU disabled while it is alive.
///
/// It is neither [`Send`] nor [`Sync`]: its reference is only valid on the CPU
/// that created it, and dropping it restores the interrupts of the CPU that
/// runs it.
pub struct PerCpuGuard<'a, T> {
    /// A reference to the per-CPU variable for the current CPU.
    inner: &'a T,

    /// A guard that disables the interrupts while the per-CPU variable is
    /// accessed, and restores their previous state when the guard is dropped.
    /// It also prevents the preemption: no trap can return to the scheduler.
    /// A `PreemptGuard` alone would not be enough, since some variables are
    /// also used by the interrupt handlers.
    _irq_guard: IrqGuard,

    /// Makes the guard neither [`Send`] nor [`Sync`], whatever `T` and the
    /// interrupt guard are.
    _cpu: PhantomData<*const ()>,
}

impl<'a, T> PerCpuGuard<'a, T> {
    #[must_use]
    fn new(irq_guard: IrqGuard, inner: &'a T) -> Self {
        Self {
            inner,
            _irq_guard: irq_guard,
            _cpu: PhantomData,
        }
    }
}

impl<T> Deref for PerCpuGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.inner
    }
}

/// Sets up the per-CPU area of the bootstrap processor, in the memory reserved
/// for it by the linker. It does not need any allocator, nor takes any lock.
///
/// # Safety
/// It must be called once, by the bootstrap processor, as the first action of
/// the kernel: before any access to a per-CPU variable, and therefore before
/// any lock or interrupt guard is taken (they use the per-CPU variables).
pub unsafe fn setup() {
    // SAFETY: The area is reserved by the linker for the bootstrap processor,
    // with the size of the per-CPU section and its alignment (the `.bss`
    // section is aligned on a page, which is at least the alignment of the
    // per-CPU section). The caller guarantees that it is only set up once.
    unsafe { setup_at((&raw mut __percpu_bsp).cast::<u8>()) };
}

/// Allocates the per-CPU areas of `count` CPUs from the boot allocator, in a
/// single block, and returns them. The bootstrap processor allocates the area
/// of each CPU it starts, because a CPU cannot take a lock (which uses its
/// per-CPU variables to nest the interrupt guards) before its own per-CPU area
/// is set up.
///
/// The areas are as large as the per-CPU section and aligned like it, so that
/// a single block holds them all without padding between them, unless a
/// per-CPU variable requires a larger alignment.
///
/// # Panics
/// Panics if the boot allocator cannot allocate the areas.
pub fn allocate(count: usize) -> impl Iterator<Item = *mut u8> {
    let stride = size().next_multiple_of(align());
    let base = if count == 0 {
        core::ptr::null_mut()
    } else {
        arch::boot::allocate(stride * count, align())
    };
    (0..count).map(move |cpu| base.wrapping_add(cpu * stride))
}

/// Sets up the per-CPU area of the current CPU: writes its architecture header,
/// points the CPU to it, then constructs all the per-CPU variables in it. The
/// per-CPU variables of the CPU can be used once it returns.
///
/// It takes no lock and no interrupt guard: the header is written directly,
/// and the constructors only write the values of the initializers, which are
/// evaluated at compile time.
///
/// A non-maskable interrupt or a panic before it returns would take a guard on
/// an area that is not set up yet. This window of a few instructions is a
/// known gap, considered negligible (see `docs/percpu.md`).
///
/// # Safety
/// - `percpu` must point to memory that only this CPU uses, writable, at least
///   as large as the per-CPU section and aligned like it, such as an area
///   returned by [`allocate`].
/// - It must be called once per CPU, as its first action: before any access to
///   a per-CPU variable, and therefore before any lock or interrupt guard is
///   taken.
pub unsafe fn setup_at(percpu: *mut u8) {
    debug_assert!(percpu.addr().is_multiple_of(align()));

    // SAFETY: The caller provides a pointer to a memory region of the correct
    // size and alignment for the per-CPU section, used by this CPU only, and
    // sets it up once.
    unsafe {
        arch::target::percpu::setup(percpu);
    }

    let percpu_ctor_start = (&raw const __percpu_ctors_start).cast::<fn()>();
    let percpu_ctor_end = (&raw const __percpu_ctors_end).cast::<fn()>();

    // SAFETY: All conditions required for `from_raw_parts` are satisfied (I'm
    // not going to list them all here, check the documentation for
    // `from_raw_parts` for details). Furthermore, we can guarantee that
    // `percpu_ctor_end` is greater than or equal to `percpu_ctor_start` (as
    // defined in the linker script) as required by `offset_from_unsigned`.
    let ctors = unsafe {
        core::slice::from_raw_parts(
            percpu_ctor_start,
            percpu_ctor_end.offset_from_unsigned(percpu_ctor_start),
        )
    };

    for constructor in ctors {
        constructor();
    }
}

/// Returns a pointer to a per-CPU variable at the given offset into the per-CPU
/// section.
///
/// # Safety
/// This function only computes a pointer and does not dereference it, so it is
/// not unsafe by itself and not marked as such.
///
/// However, If the offset is not in the per-CPU section or if the data at the
/// offset is not properly aligned for the type `T` or does not contain a valid
/// value of type `T`, then dereferencing the returned pointer is UB.
#[must_use]
pub fn from_offset<T>(offset: usize) -> *const T {
    crate::arch::target::percpu::from_offset(offset)
}

/// # Safety
/// The pointer provided to this function must be a valid pointer to a
/// location in the per-CPU section of the kernel (.percpu) that
/// contains a properly aligned value of type `T`.
#[must_use]
pub unsafe fn get_offset<T>(ptr: *const T) -> usize {
    ptr.addr() - core::ptr::addr_of!(__percpu_start).addr()
}

/// Returns the size of the per-CPU section, and of the per-CPU area of each
/// CPU.
#[must_use]
pub fn size() -> usize {
    core::ptr::addr_of!(__percpu_end).addr() - core::ptr::addr_of!(__percpu_start).addr()
}

/// Returns the alignment of the per-CPU section, and of the per-CPU area of
/// each CPU: the largest alignment of the per-CPU variables, at most a page.
#[must_use]
pub fn align() -> usize {
    core::ptr::addr_of!(__percpu_align).addr()
}

#[cfg(test)]
mod tests {
    use alloc::{collections::BTreeMap, rc::Rc, sync::Arc};
    use core::{
        cell::Cell,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use macros::per_cpu;
    use static_assertions::{assert_impl_all, assert_not_impl_any};

    use super::{PerCpu, PerCpuGuard, align, size};
    use crate::{
        arch::{addr::PAGE_SIZE, smp},
        library::lock::spin::Spinlock,
        scheduler,
        test::{ktest, wait},
        time::duration::Duration,
    };

    // The reference of a guard is only valid on the CPU that created it.
    assert_not_impl_any!(PerCpuGuard<'static, u32>: Send, Sync);

    // A value that leaves the guard can move to another CPU: an `Rc` would
    // then share its counter between two CPUs.
    assert_not_impl_any!(PerCpu<Rc<u8>>: Sync);
    assert_impl_all!(PerCpu<Cell<u8>>: Sync);

    /// A per-CPU variable more aligned than the others of the kernel, so that
    /// the per-CPU section and areas take its alignment.
    #[repr(C, align(64))]
    struct Aligned {
        value: Cell<u64>,
    }

    /// The initial value of [`ALIGNED`] on each CPU, not zero so that a CPU
    /// whose constructors did not run would be noticed.
    const INITIAL: u64 = 0x6b69_7769_0000_0000;

    /// Marks a value written by a CPU, with its identifier in the low bits.
    const MARK: u64 = 0x6370_7500_0000_0000;

    #[per_cpu]
    static ALIGNED: Aligned = Aligned {
        value: Cell::new(INITIAL),
    };

    #[ktest]
    fn the_per_cpu_section_is_aligned_on_at_most_a_page() {
        assert!(align().is_power_of_two());
        assert!(align() <= PAGE_SIZE);
        assert!(align() >= align_of::<Aligned>());
        assert!(size() > 0);
    }

    #[ktest]
    fn a_per_cpu_variable_is_aligned_in_the_area_of_its_cpu() {
        let aligned = ALIGNED.local();
        let address = core::ptr::from_ref(&*aligned).addr();
        assert!(address.is_multiple_of(align_of::<Aligned>()));
    }

    #[ktest(smp)]
    fn each_cpu_has_its_own_initialized_copy() {
        const ITERATIONS: usize = 2_000;
        let threads = 2 * smp::cpu_count();
        let copies = Arc::new(Spinlock::new(BTreeMap::new()));
        let done = Arc::new(AtomicUsize::new(0));
        for _ in 0..threads {
            let (copies, done) = (Arc::clone(&copies), Arc::clone(&done));
            scheduler::spawn(move || {
                for _ in 0..ITERATIONS {
                    let aligned = ALIGNED.local();
                    let cpu = smp::cpu_identifier();
                    let mark = MARK | u64::from(cpu);

                    // Only this CPU writes its copy: it holds the initial
                    // value, or the mark of this CPU.
                    let value = aligned.value.get();
                    assert!(
                        value == INITIAL || value == mark,
                        "CPU {cpu} found {value:#x} in its copy"
                    );
                    aligned.value.set(mark);
                    assert_eq!(core::hint::black_box(aligned.value.get()), mark);

                    let address = core::ptr::from_ref(&*aligned).addr();
                    assert!(address.is_multiple_of(align_of::<Aligned>()));
                    let known = *copies.lock().entry(cpu).or_insert(address);
                    assert_eq!(known, address, "The copy of CPU {cpu} moved");
                }
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        assert!(wait::until(Duration::from_secs(30), || done
            .load(Ordering::SeqCst)
            == threads));

        // The copies of different CPUs are at different addresses.
        let copies = copies.lock();
        let mut addresses: alloc::vec::Vec<_> = copies.values().copied().collect();
        addresses.sort_unstable();
        addresses.dedup();
        assert_eq!(addresses.len(), copies.len());
        if smp::cpu_count() > 1 {
            assert!(copies.len() > 1, "The threads all ran on the same CPU");
        }
    }
}
