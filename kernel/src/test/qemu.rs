//! The interface between the tests and the QEMU runner (`scripts/qemu-test.sh`):
//! the `isa-debug-exit` device to stop the virtual machine with an exit code,
//! and the command line of the kernel to know which test to start with.

/// Asks the bootloader for the command line of the kernel, which contains
/// `ktest.skip=<index>` when the runner restarts the tests after a panic.
static CMDLINE_REQUEST: limine::request::ExecutableCmdlineRequest =
    limine::request::ExecutableCmdlineRequest::new();

/// The I/O port of the `isa-debug-exit` device.
const PORT: u16 = 0xF4;

/// The values written to the device: QEMU exits with `(value << 1) | 1`. They
/// must match the ones expected by `scripts/qemu-test.sh`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ExitCode {
    /// All the tests have passed.
    Success = 0x10,

    /// A test has failed (its index is written on the serial port).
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

/// Returns the index of the first test to run, given by the runner on the
/// command line of the kernel (`ktest.skip=<index>`), or 0.
#[must_use]
pub fn first_test() -> usize {
    let Some(response) = CMDLINE_REQUEST.get_response() else {
        return 0;
    };
    let cmdline = response.cmdline().to_str().unwrap_or_default();
    cmdline
        .split_whitespace()
        .find_map(|argument| argument.strip_prefix("ktest.skip="))
        .and_then(|index| index.parse().ok())
        .unwrap_or(0)
}
