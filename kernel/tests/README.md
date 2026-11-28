# Kiwi tests

Kiwi follows the usual organization of the Rust tests:

- **Unit tests** are next to the code they test, in a `#[cfg(test)] mod tests`
  module at the end of each source file.
- **Integration tests** are in this directory (`kernel/tests/`), one file per
  feature, and only use the public API of the kernel.

Since the kernel cannot run on the host, both kinds of tests run in the real
kernel, booted in QEMU without any graphical interface. Only the debug console
crate (`kernel/crates/console`), which does not depend on the kernel, is tested
on the host with the standard test harness.

## Running the tests

Prerequisites: `qemu-system-x86_64` and `xorriso`. Limine is downloaded and
built on the first run if `bin/src/limine` does not exist yet, like for
`make run`.

From the root of the repository:

| Command                    | What it runs                                              |
|----------------------------|-----------------------------------------------------------|
| `make test`                | All the tests below, except the release build             |
| `make test-kernel`         | Unit and integration tests of the kernel in QEMU, unoptimized, with overflow checks and debug assertions |
| `make test-kernel-release` | The same tests with the optimizations of the real kernel  |
| `make test-console`        | Unit tests of the console crate, on the host               |

The usual Cargo options work in the `kernel` directory:

```sh
cargo test --lib              # unit tests only
cargo test --test scheduler   # one integration test file
cargo test --release --lib    # unit tests of the optimized kernel
```

Every command exits with a non-zero code if a test fails, so they can be used
as is in a CI pipeline (no display or human interaction is needed).

## How it works

### Boot sequence

The kernel is split into a library (`src/lib.rs`, the whole kernel and its
boot sequence) and a thin binary (`src/main.rs`). Once the kernel is
initialized (memory, timers, scheduler, interrupts, application processors,
drivers), the boot sequence calls the function given by the binary with the
`kernel::entry_point!` macro: the kernel binary starts the scheduler, while a
test binary runs its tests. The panic handler also belongs to the binary.

### Test framework

The test framework is in `src/test/`, compiled only for the tests (unit tests,
or the `testing` feature, enabled for the integration tests by the
dev-dependency of the kernel on itself). It relies on the unstable
`custom_test_frameworks` feature: the `#[ktest]` attribute (a procedural macro
of the `macros` crate) describes each test with a `kernel::test::Test`, which
the compiler collects and gives to `kernel::test::runner`.

The runner is started in a kernel thread, while the bootstrap processor runs
the scheduler like in the real kernel: the tests run with the interrupts
enabled, the timers ticking and all the processors scheduling threads. Each
test is a function that panics when it fails. When all the tests have run,
the kernel writes a code to the `isa-debug-exit` device of QEMU, which stops
the virtual machine with this code.

The kernel aborts on panic, so a failing test stops the virtual machine. Its
index and the panic message are written on the serial port, and the runner
boots the kernel again, asking it to skip the tests already run (with
`ktest.skip=<index>` on the command line of the kernel). Every test is thus run
and reported, even after a failure or a hang.

A test that passes only if it panics is declared with `#[ktest(should_panic)]`.

### Runner

Cargo runs the test binaries with `scripts/runner.sh` (the runner of the
kernel target), which hands them to `scripts/qemu-test.sh`. This script builds
a bootable ISO in a temporary directory (with the Limine configuration of
`iso/boot/limine.conf`, without touching the files used by `make run`), boots
it with `-display none`, the serial port saved to a file and the
`isa-debug-exit` device at port `0xf4`, and displays the output of the tests
(without the boot log). It exits with 0 if all the tests passed, 1 otherwise.

| Code written by the kernel | QEMU exit code | Meaning                                           |
|----------------------------|----------------|---------------------------------------------------|
| `0x10`                     | 33             | All the tests have run                            |
| `0x11`                     | 35             | A test failed: boot again after it                |
| `0x12`                     | 37             | A test panicked as expected: boot again after it  |
| none (timeout)             | 124            | A test hangs: reported as failed, boot again after it |
| none (triple fault)        | 0              | Reported as failed, boot again after the test     |

Environment variables: `KIWI_TEST_TIMEOUT` (seconds per boot, 60 by default),
`KIWI_TEST_SMP` (processors, 4), `KIWI_TEST_MEMORY` (MiB, 128),
`KIWI_TEST_ACCEL` (`tcg` by default for reproducibility, `kvm` is faster) and
`KIWI_TEST_VERBOSE` (display the whole serial output, boot log included, while
the kernel runs).

## Adding tests

**Rules for all tests.** The expected results must come from a specification
(Intel/AMD manuals, file format documentation, Unicode, the documented
contract of the kernel API, the usual semantics of the equivalent `std` type),
never from what the code currently does. The documentation comment of each
`tests` module states where its expectations come from. A failing test is
first investigated (kernel, test or environment); an assertion is never
weakened to make a test pass without a technical reason written next to it.

**A unit test.** Add a test to the `tests` module at the end of the file of
the code to test (or create the module), and use `#[ktest]` instead of
`#[test]`:

```rust
#[cfg(test)]
mod tests {
    use super::Duration;
    use crate::test::ktest;

    #[ktest]
    fn conversions_round_down() {
        assert_eq!(Duration::from_nanos(1_999).as_micros(), 1);
    }

    #[ktest(should_panic)]
    fn division_by_zero_panics() {
        let _ = Duration::from_secs(1) / 0;
    }
}
```

`crate::test::wait` provides helpers to wait for a condition with a timeout,
and `crate::scheduler::spawn` runs code in other threads (on other
processors). The state of the kernel is shared by all the unit tests: a test
must not rely on the order of the tests, and must give back what it takes
(memory, framebuffer...). In the console crate, the tests are standard host
tests using `#[test]`.

**An integration test.** Add a file in `kernel/tests/` with this header:

```rust
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(kernel::test::runner)]
#![reexport_test_harness_main = "test_main"]

use kernel::test::ktest;

kernel::test_harness!();

#[ktest]
fn threads_run() { /* ... */ }
```

Each file boots QEMU once (or once more after each failure), in about 2 to 5
seconds: group the tests of a feature in the same file.

## Limitations

- The tests use TCG by default: timings are reproducible but not those of
  real hardware, so the time-related assertions keep a margin of one tick.
- A hang of the kernel is only detected by the timeout of the runner.
- The tests run in order of their name (the order chosen by the compiler).
