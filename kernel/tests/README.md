# Kiwi tests

Kiwi follows the usual organization of the Rust tests:

- **Unit tests** are next to the code they test, in a `#[cfg(test)] mod tests`
  module at the end of each source file.
- **Integration tests** are in this directory (`kernel/tests/`), one file per
  feature, and only use the public API of the kernel.

Since the kernel cannot run on the host, both kinds of tests run in the real
kernel, booted in QEMU without any graphical interface. Only the crates that do
not depend on the kernel, such as the debug console (`kernel/crates/console`)
and the ring buffers (`kernel/crates/ring`), are tested on the host with the
standard test harness.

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
| `make test-crates`         | The tests of all these crates (`make test-console`, `make test-ring`) |
| `make test-console`        | Unit tests of the console crate, on the host (`scripts/test-crate.sh console`) |
| `make test-ring`           | Unit tests of the ring buffer crate, on the host (`scripts/test-crate.sh ring --all-features`) |

`make test-kernel` runs `scripts/test-kernel.sh`: it builds all the test
binaries without displaying the output of Cargo (only shown if the build
fails), then runs each binary (a *suite*: the unit tests, then one per file of
`kernel/tests/`) with its position, and ends with a summary of all the suites.
Each suite runs even if a previous one failed. Likewise, `make test-console`
only displays a summary line (`test-console: all the 58 tests passed`), unless
the build or a test fails; `KIWI_TEST_OUTPUT=full` displays the whole output of
Cargo.

The usual Cargo options also work in the `kernel` directory, where Cargo runs
each test binary itself, with its own output and without the numbering of the
suites:

```sh
cargo test --lib                  # unit tests only
cargo test --test scheduler       # one integration test file
cargo test --release --lib        # unit tests of the optimized kernel
cargo test --lib -- buddy heap    # unit tests whose name contains `buddy` or `heap`
```

From the root of the repository, the same filter is given with
`make test-kernel KIWI_TEST_FILTER=buddy,heap`.

Every command exits with a non-zero code if a test fails, so they can be used
as is in a CI pipeline (no display or human interaction is needed).

### Output

By default, only the essentials are displayed: the summary of each suite,
and the output of the tests that did not pass, limited to their last 60 lines
(the panic is at the end). In an interactive terminal, a spinner on a single
line shows the suite being run and its progress:

```text
[1/7 kernel] ⠹ 42/220 tests, 1 failed (12 s)
```

Once a suite has run, the spinner is replaced by its summary, and
`make test-kernel` ends with the summary of all the suites:

```text
qemu-test: [1/7 kernel] all the 220 tests passed
qemu-test: [2/7 boot] all the 7 tests passed
...
qemu-test: [7/7 scheduler] all the 8 tests passed
test-kernel: 7 suites, 261 tests passed
```

The level of detail is chosen with `KIWI_TEST_OUTPUT`:

| `KIWI_TEST_OUTPUT`  | Displayed                                                          |
|---------------------|--------------------------------------------------------------------|
| `pretty`            | Like `summary`, with the spinner and the number of tests finished out of the total, and without the seed when all the tests pass. Default in an interactive terminal |
| `summary`           | The seed, the tests that did not pass and the summary. Default when the standard error is not a terminal, in a CI pipeline (`CI` is set, as most CI services do) or with `TERM=dumb` |
| `tests`             | The result line of every test as well, without the logs of the kernel |
| `full`              | The whole output of the tests, with the logs of the kernel         |

```sh
make test-kernel KIWI_TEST_OUTPUT=tests
KIWI_TEST_OUTPUT=full KIWI_TEST_MAX_LINES=200 cargo test --test scheduler
```

The whole serial output of each boot is always kept in
`kernel/target/ktest/<test binary>/<shard>-boot<n>.log`, emptied at the start
of each run of the binary. When a test fails, the summary gives this path.

### Order of the tests

The tests are shuffled at each run, so that a test that depends on the tests
run before it is noticed. The seed is printed in the summary of a suite that
failed, and at the beginning of each suite with the levels other than
`pretty`:

```text
qemu-test: [5/7 heap] seed 2263601814 (replay this order with KIWI_TEST_SEED=2263601814), 1 job(s)
```

To investigate a failure, run the tests again in the same order with
`KIWI_TEST_SEED=2263601814`, or in the order of the compiler with
`KIWI_TEST_SEED=none`.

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
enabled and the timers ticking. Each test is a function that panics when it
fails.

Since a test runs in a kernel thread with the interrupts enabled, a CPU fault
in a test (an invalid opcode, a page fault...) kills the test thread instead of
making the kernel panic (see [docs/exceptions.md](../../docs/exceptions.md)),
and the test fails with a timeout. To check that a fault makes the kernel
panic, raise it with the interrupts disabled, under `arch::irq::without`.

By default, a test runs alone on the machine: while it runs, the other
processors are parked in their timer interrupt (`src/test/exclusive.rs`), and
only one processor runs the test and the threads it spawns. The global state
of the kernel (free pages, usage of the heap, threads) can therefore only be
changed by the test itself, and a test can compare it exactly before and
after. A test that needs several processors (a lock contended between
processors, threads spread over the processors) is declared with
`#[ktest(smp)]`: the other processors keep running while it runs. When all the tests have run,
the kernel writes a code to the `isa-debug-exit` device of QEMU, which stops
the virtual machine with this code.

The kernel aborts on panic, so a failing test stops the virtual machine. Its
index and the panic message are written on the serial port, and the runner
boots the kernel again, asking it to skip the tests already run (with
`ktest.skip=<index>` on the command line of the kernel). Every test is thus run
and reported, even after a failure or a hang.

The options of the attribute, separated by commas:

| Option                              | Effect                                                         |
|-------------------------------------|----------------------------------------------------------------|
| `should_panic`                      | The test passes only if it panics                              |
| `should_panic(expected = "text")`   | The test passes only if it panics with a message containing `text` |
| `ignore`                            | The test is compiled but not run                               |
| `fresh_boot`                        | The test is run alone, in a kernel booted only for it, after the other tests |
| `timeout = <seconds>`               | The test fails if it runs longer (30 s by default, multiplied by `KIWI_TEST_TIME_SCALE`) |
| `smp`                               | The other processors keep running while the test runs          |

Besides `assert!`, which stops the test, `expect!`, `expect_eq!` and
`expect_ne!` (in `kernel::test`) report a failure without stopping it: the
test continues, and fails once it ends, with all its failures reported. Use
them for independent checks, and `assert!` when the rest of the test depends
on the condition.

A test that fails without panicking (a failed expectation, a `should_panic`
test that returns) does not stop the kernel: the next tests run in the same
boot. The timeout is checked by the kernel at each tick of the timers: a
test that exceeds it is reported, then the kernel is booted again for the
next tests.

The timeouts only detect a test that is stuck. On a slow machine, such as the
runners of the CI, they are multiplied by `KIWI_TEST_TIME_SCALE` (3 in the
CI): the timeout of each test, the timeouts of `test::wait::until`, and the
watchdog of the runner (`KIWI_TEST_TIMEOUT`). A duration that a test measures
or expects, such as a timer that must not fire too early, or a delay of
`test::wait::for_duration`, is not multiplied.

The runner reads its options on the command line of the kernel
(`src/test/options.rs`): `ktest.filter`, `ktest.seed`, `ktest.skip` (the
tests already run by the previous boots), `ktest.shard` (the part of the
tests run by this virtual machine), `ktest.only` (a single test, for the
tests that need a fresh boot) and `ktest.time_scale` (the factor of the
timeouts).

### Runner

Each test binary is run by `scripts/qemu-test.sh`, with the filters as
arguments: either by `scripts/test-kernel.sh` (`make test-kernel`), which
gives the position of the suite in `KIWI_TEST_SUITE` and collects the numbers
of tests passed and failed in the file named by `KIWI_TEST_RESULTS`, or by
Cargo through `scripts/runner.sh` (the runner of the kernel target), with the
arguments given to `cargo test`. The test scripts draw their spinner with
`scripts/progress.sh`, and share their checks with `scripts/common.sh`: the
commands they need, the output level and the numbers given in the environment
are checked before anything is run. The filters can only contain the
characters of the names of the tests (letters, digits, `_`, `:`, `.` and `-`),
since they are written on the command line of the kernel. This script builds a bootable ISO in a
temporary directory (with the Limine configuration of `iso/boot/limine.conf`
and the options of the runner on the command line of the kernel, without
touching the files used by `make run`), boots it with `-display none`, the
serial port saved to a file and the `isa-debug-exit` device at port `0xf4`,
and displays the output of the tests (without the boot log). It exits with 0
if all the tests passed, 1 otherwise, after a summary of the failed tests.

The tests are split between `KIWI_TEST_JOBS` virtual machines run in parallel
(shards), then the tests declared with `fresh_boot` are run, each one in its
own virtual machine, also in parallel.

| Code written by the kernel | QEMU exit code | Meaning                                           |
|----------------------------|----------------|---------------------------------------------------|
| `0x10`                     | 33             | All the tests have run (the failed ones are reported on the serial port) |
| `0x11`                     | 35             | A test panicked or timed out: boot again after it |
| `0x12`                     | 37             | A test panicked as expected: boot again after it  |
| none (no output)           | 124            | The kernel hangs: reported as failed, boot again after the test |
| none (triple fault)        | 0              | Reported as failed, boot again after the test     |

Environment variables:

| Variable            | Default                            | Meaning                                       |
|---------------------|------------------------------------|-----------------------------------------------|
| `KIWI_TEST_FILTER`  | none                               | Filters separated by commas, added to the arguments of `cargo test` |
| `KIWI_TEST_SEED`    | random                             | Seed of the order of the tests, or `none` for the order of the compiler |
| `KIWI_TEST_JOBS`    | host processors / `KIWI_TEST_SMP`  | Virtual machines run in parallel              |
| `KIWI_TEST_TIMEOUT` | 60                                 | Seconds without any output before a boot is considered stuck |
| `KIWI_TEST_TIME_SCALE` | 1                               | Factor (1 to 100) by which the timeouts are multiplied on a slow machine (3 in the CI) |
| `KIWI_TEST_SMP`     | 4                                  | Processors of each virtual machine            |
| `KIWI_TEST_MEMORY`  | 128                                | Memory of each virtual machine, in MiB        |
| `KIWI_TEST_ACCEL`   | `tcg`                              | QEMU accelerator (`tcg` for reproducibility, `kvm` is faster) |
| `KIWI_TEST_OUTPUT`  | `pretty` or `summary`              | What is displayed: `pretty`, `summary`, `tests` or `full` (see [Output](#output)) |
| `KIWI_TEST_MAX_LINES` | 60                               | Lines displayed for a test that did not pass (the last ones) |
| `KIWI_TEST_VERBOSE` | unset                              | Display the whole serial output, boot log included, while the kernel runs (implies `full`) |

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

`crate::scheduler::spawn` runs code in another thread (on another processor
with `smp`) and returns a handle, like `std::thread::spawn`. `join` waits for
the thread and returns its value, or the reason why it did not return one:

```rust
assert_eq!(scheduler::spawn(|| 6 * 7).join(), Ok(42));

let faulty = scheduler::spawn(raise_a_cpu_fault);
assert_eq!(faulty.join(), Err(JoinError::Killed));
```

`crate::test::thread::spawn_many` spawns several threads running the same code
with their index, and joins them all:

```rust
let values = thread::spawn_many(4, |index| index * 2).join();
assert_eq!(values, [0, 2, 4, 6]);
```

Join the threads rather than waiting for a flag or a counter that they set:
once `join` returns, the thread no longer exists. `crate::test::wait` provides
helpers to wait for any other condition with a timeout.

The state of the kernel is shared by all the tests of a binary: a test must
not rely on the order of the tests (which is shuffled), and must give back
what it takes (threads, memory, framebuffer...). In the console crate, the
tests are standard host tests using `#[test]`.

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
- A test that hangs with the interrupts disabled is only detected by the
  watchdog of the runner (`KIWI_TEST_TIMEOUT`), which must therefore be
  longer than the timeouts of the tests.
- The virtual machines run in parallel share the processors of the host: a
  time-related test may be slower than alone.
