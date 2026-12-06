//! The interface between the tests and the QEMU runner
//! (`scripts/qemu-test.sh`): the `isa-debug-exit` device to stop the virtual
//! machine with an exit code. The options of the runner are on the command line
//! of the kernel (see [`super::options`]).

/// The I/O port of the `isa-debug-exit` device.
const PORT: u16 = 0xF4;

/// The values written to the device: QEMU exits with `(value << 1) | 1`. They
/// must match the ones expected by `scripts/qemu-test.sh`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ExitCode {
    /// All the tests of the plan have run. Some of them may have failed
    /// without panicking: they are reported on the serial port.
    Success = 0x10,

    /// A test has failed and the kernel cannot run the next tests (it has
    /// panicked or is stuck): the runner must boot the kernel again to run
    /// the next tests.
    Failure = 0x11,

    /// A test that must panic has panicked: the runner must restart the
    /// kernel to run the next tests: the kernel could be in an inconsistent
    /// state after a panic.
    Continue = 0x12,
}

/// Stops the virtual machine with the given exit code.
pub fn exit(code: ExitCode) -> ! {
    // SAFETY: Writing to the port of the `isa-debug-exit` device stops QEMU
    // immediately. Without this device, the write to this unused port is
    // ignored, and the CPU is frozen below.
    unsafe {
        core::arch::asm!(
            "out dx, eax",
            in("dx") PORT,
            in("eax") code as u32,
            options(nomem, nostack, preserves_flags)
        );
    }
    crate::arch::cpu::freeze()
}
