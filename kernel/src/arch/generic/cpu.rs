/// The size of a cache line of the CPU, in bytes. Aligning data used by
/// different CPUs on a cache line avoids false sharing.
pub const CACHE_LINE_SIZE: usize = crate::arch::target::cpu::CACHE_LINE_SIZE;

/// Halt the current CPU core forever. This function will stop the CPU
/// core and will not return. This function is useful when the kernel
/// encounters a critical error and cannot recover from it.
pub fn freeze() -> ! {
    crate::arch::target::cpu::freeze()
}
