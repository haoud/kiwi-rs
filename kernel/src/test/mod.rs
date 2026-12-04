//! The test framework of the kernel, used by the unit tests (the `tests`
//! modules of the kernel sources, run with `cargo test --lib`) and by the
//! integration tests (`kernel/tests/`). It is only compiled for the tests (or
//! with the `testing` feature for the integration tests).
//!
//! The tests run in the real kernel, booted in QEMU by `scripts/qemu-test.sh`:
//! once the kernel is initialized, a kernel thread runs the tests one after
//! the other while the processors run the scheduler, then reports the result
//! to QEMU through the `isa-debug-exit` device (see [`qemu`]).
//!
//! A test is a function annotated with `#[ktest]`, which fails when it panics
//! or when one of its expectations ([`expect!`](crate::expect),
//! [`expect_eq!`](crate::expect_eq), [`expect_ne!`](crate::expect_ne)) does
//! not hold. The options of the attribute are documented on `macros::ktest`.
//!
//! The runner reads its options on the command line of the kernel, written by
//! `scripts/qemu-test.sh` (see [`options::Options`]): which tests to run (a
//! filter on their names, or a single test), in which order (shuffled with a
//! seed), and which part of them (a shard, when several virtual machines run
//! the tests in parallel).
//!
//! Since the kernel aborts on panic, a panicking test stops the virtual
//! machine. Its position is reported on the serial port, and the runner boots
//! the kernel again, asking it to skip the tests already run. Every test is
//! therefore run, and reported, even after a failure. A failed expectation or
//! a timeout does not need a new boot when the kernel can still report it.
//!
//! A test runs alone on the machine: the other CPUs are parked while it runs
//! (see [`exclusive`]), unless it is declared with `#[ktest(smp)]`.
//!
//! The timeouts of the tests (the timeout of each test, and the ones given to
//! [`wait::until`]) only detect a test that is stuck. On a slow machine, they
//! are all multiplied by the factor given with `ktest.time_scale` (see
//! [`scaled`]), without changing what the tests check.
//!
//! TODO: Audit the tests with mutation testing (e.g. `cargo-mutants`, which
//! works with this runner since `cargo test` fails when a test fails): a test
//! that still passes when the code it tests is broken does not test it.
use alloc::vec::Vec;
use core::{
    fmt::Write,
    ptr,
    sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

use crate::time::{duration::Duration, jiffies};

pub use macros::ktest;

pub use crate::{expect, expect_eq, expect_ne};

pub mod exclusive;
pub mod options;
pub mod qemu;
pub mod wait;

/// The time after which a test is considered stuck, unless it sets another
/// one with `#[ktest(timeout = <seconds>)]`. It is generous, since the tests
/// run without hardware acceleration on some hosts, and multiplied by the
/// factor of `ktest.time_scale` (see [`scaled`]).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// A test, registered by the `#[ktest]` attribute.
#[derive(Debug, Clone, Copy)]
pub struct Test {
    /// The name of the test, with the path of its module.
    pub name: &'static str,

    /// The function running the test, which panics if the test fails.
    pub function: fn(),

    /// Whether the test passes only if its function panics.
    pub should_panic: ShouldPanic,

    /// Whether the test is skipped, unless it is run alone on request.
    pub ignore: bool,

    /// Whether the test is run alone, in a kernel booted only for it.
    pub fresh_boot: bool,

    /// The time after which the test is considered stuck.
    pub timeout: Duration,

    /// Whether the test needs the other CPUs. Otherwise, they are parked
    /// while it runs (see [`exclusive`]).
    pub smp: bool,
}

/// Whether a test must panic to pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShouldPanic {
    /// The test fails if it panics.
    No,

    /// The test passes only if it panics.
    Yes,

    /// The test passes only if it panics with a message that contains the
    /// given text.
    WithMessage(&'static str),
}

/// Defines the entry point and the panic handler of an integration test
/// binary, which must also use the following attributes:
///
/// ```ignore
/// #![no_std]
/// #![no_main]
/// #![feature(custom_test_frameworks)]
/// #![test_runner(kernel::test::runner)]
/// #![reexport_test_harness_main = "test_main"]
///
/// kernel::test_harness!();
/// ```
#[macro_export]
macro_rules! test_harness {
    () => {
        $crate::entry_point!(__kiwi_test_entry);

        fn __kiwi_test_entry() -> ! {
            $crate::test::start(test_main)
        }

        #[panic_handler]
        fn panic(info: &core::panic::PanicInfo) -> ! {
            $crate::test::panic(info)
        }
    };
}

/// Checks that a condition holds, like `assert!`, but without stopping the
/// test: the failure is reported, the test continues and is marked as failed
/// when it ends. Use `assert!` when the rest of the test depends on the
/// condition.
#[macro_export]
macro_rules! expect {
    ($condition:expr $(,)?) => {
        if !$condition {
            $crate::test::expectation_failed(
                format_args!("expected `{}`", stringify!($condition)),
                file!(),
                line!(),
            );
        }
    };
    ($condition:expr, $($message:tt)+) => {
        if !$condition {
            $crate::test::expectation_failed(format_args!($($message)+), file!(), line!());
        }
    };
}

/// Checks that two values are equal, like `assert_eq!`, but without stopping
/// the test (see [`expect!`](crate::expect)).
#[macro_export]
macro_rules! expect_eq {
    ($left:expr, $right:expr $(,)?) => {
        match (&$left, &$right) {
            (left, right) => {
                if !(*left == *right) {
                    $crate::test::expectation_failed(
                        format_args!(
                            "expected `{} == {}`\n  left: {:?}\n right: {:?}",
                            stringify!($left),
                            stringify!($right),
                            left,
                            right
                        ),
                        file!(),
                        line!(),
                    );
                }
            }
        }
    };
    ($left:expr, $right:expr, $($message:tt)+) => {
        match (&$left, &$right) {
            (left, right) => {
                if !(*left == *right) {
                    $crate::test::expectation_failed(
                        format_args!(
                            "{}\n  left: {:?}\n right: {:?}",
                            format_args!($($message)+),
                            left,
                            right
                        ),
                        file!(),
                        line!(),
                    );
                }
            }
        }
    };
}

/// Checks that two values are different, like `assert_ne!`, but without
/// stopping the test (see [`expect!`](crate::expect)).
#[macro_export]
macro_rules! expect_ne {
    ($left:expr, $right:expr $(,)?) => {
        match (&$left, &$right) {
            (left, right) => {
                if *left == *right {
                    $crate::test::expectation_failed(
                        format_args!(
                            "expected `{} != {}`\n  both: {:?}",
                            stringify!($left),
                            stringify!($right),
                            left
                        ),
                        file!(),
                        line!(),
                    );
                }
            }
        }
    };
    ($left:expr, $right:expr, $($message:tt)+) => {
        match (&$left, &$right) {
            (left, right) => {
                if *left == *right {
                    $crate::test::expectation_failed(
                        format_args!("{}\n  both: {:?}", format_args!($($message)+), left),
                        file!(),
                        line!(),
                    );
                }
            }
        }
    };
}

/// The test being run, or null outside of a test.
static CURRENT: AtomicPtr<Test> = AtomicPtr::new(ptr::null_mut());

/// The position of the test being run in the list of tests to run.
static POSITION: AtomicUsize = AtomicUsize::new(0);

/// The number of expectations of the test being run that did not hold.
static FAILED_EXPECTATIONS: AtomicUsize = AtomicUsize::new(0);

/// The jiffies at which the test being run is considered stuck, or
/// `u64::MAX` outside of a test.
static DEADLINE: AtomicU64 = AtomicU64::new(u64::MAX);

/// Set by the first CPU that reports a timeout, so that it is reported once.
static TIMED_OUT: AtomicBool = AtomicBool::new(false);

/// The factor by which the timeouts of the tests are multiplied, read from
/// `ktest.time_scale` by the runner before the first test.
static TIME_SCALE: AtomicU32 = AtomicU32::new(1);

/// Returns the given timeout multiplied by the factor given with
/// `ktest.time_scale` (1 by default, see [`options::Options::time_scale`]).
///
/// It is applied to the timeout of each test and to the timeouts of
/// [`wait::until`]: a timeout only detects a test that is stuck, so it can be
/// longer on a slow machine. A duration that a test measures or expects (a
/// timer that must not fire too early, for example) must not be scaled.
#[must_use]
pub fn scaled(timeout: Duration) -> Duration {
    // The factor is at most `options::MAX_TIME_SCALE`, and the timeouts of
    // the tests are a few seconds: the product cannot overflow.
    timeout * TIME_SCALE.load(Ordering::Relaxed)
}

/// Reports an expectation that does not hold. Called by the `expect!` macros.
pub fn expectation_failed(message: core::fmt::Arguments, file: &str, line: u32) {
    let cpu = crate::arch::smp::cpu_identifier();
    log::error!("[CPU {cpu}] {file}:{line}: {message}");
    FAILED_EXPECTATIONS.fetch_add(1, Ordering::SeqCst);
}

/// Runs the test harness (`test_main`, generated by the compiler) in a kernel
/// thread, while the bootstrap processor runs the scheduler like in the real
/// kernel.
pub fn start(test_main: fn()) -> ! {
    crate::scheduler::spawn(move || {
        test_main();
        // The runner never returns, but `test_main` does if there is no test.
        qemu::exit(qemu::ExitCode::Success);
    });
    crate::scheduler::run();
}

/// Runs the tests selected by the options given on the command line of the
/// kernel, and stops QEMU once they have all run. The tests that do not panic
/// are all run during the same boot, even if some of them fail.
pub fn runner(tests: &[&Test]) {
    let options = options::Options::from_cmdline();
    TIME_SCALE.store(options.time_scale, Ordering::Relaxed);
    let plan = options.plan(tests);
    if options.skip == 0 {
        announce(tests, &options, plan.len());
    }

    for (position, &index) in plan.iter().enumerate().skip(options.skip) {
        run(tests[index], position);
    }
    CURRENT.store(ptr::null_mut(), Ordering::SeqCst);
    log::info!("ktest: done ({} tests)", plan.len());
    qemu::exit(qemu::ExitCode::Success);
}

/// Lists the tests that this run does not include: the ignored tests, and the
/// tests that need a fresh boot, that the runner of QEMU runs afterwards.
fn announce(tests: &[&Test], options: &options::Options, count: usize) {
    log::info!("ktest: running {count} tests ({options})");
    if options.only.is_some() || options.shard.0 != 0 {
        return;
    }
    for (index, test) in tests.iter().enumerate() {
        if !options.matches(test.name) {
            continue;
        }
        if test.ignore {
            log::info!("ktest: ignored {}", test.name);
        } else if test.fresh_boot {
            log::info!("ktest: fresh={index} {}", test.name);
        }
    }
}

/// Runs a test at the given position of the list of tests to run, and reports
/// its result. A test that panics does not return.
fn run(test: &Test, position: usize) {
    FAILED_EXPECTATIONS.store(0, Ordering::SeqCst);
    POSITION.store(position, Ordering::SeqCst);
    CURRENT.store(ptr::from_ref(test).cast_mut(), Ordering::SeqCst);
    log::info!("ktest: test {position} {} ...", test.name);

    if !test.smp {
        exclusive::begin();
    }
    let start = jiffies::jiffies();
    let timeout = jiffies::Tick::from(scaled(test.timeout)).as_u64();
    DEADLINE.store(start.as_u64().saturating_add(timeout), Ordering::SeqCst);
    (test.function)();
    DEADLINE.store(u64::MAX, Ordering::SeqCst);
    if !test.smp {
        exclusive::end();
    }
    let elapsed = Duration::from(jiffies::jiffies() - start.as_u64());

    let failed = FAILED_EXPECTATIONS.load(Ordering::SeqCst);
    if failed != 0 {
        log::error!(
            "ktest: test {position} {} ... FAILED: {failed} expectation(s) did not hold",
            test.name
        );
    } else if test.should_panic != ShouldPanic::No {
        log::error!(
            "ktest: test {position} {} ... FAILED: did not panic",
            test.name
        );
    } else {
        log::info!(
            "ktest: test {position} {} ... ok ({} ms)",
            test.name,
            elapsed.as_millis()
        );
    }
}

/// Called by every CPU at each tick of its timer: stops QEMU if the test being
/// run has exceeded its timeout. A test that disables the interrupts forever
/// is only caught by the watchdog of `scripts/qemu-test.sh`.
pub fn check_timeout() {
    let deadline = DEADLINE.load(Ordering::Relaxed);
    if jiffies::jiffies().as_u64() < deadline || TIMED_OUT.swap(true, Ordering::SeqCst) {
        return;
    }
    let position = POSITION.load(Ordering::SeqCst);
    let name = current().map_or("<unknown>", |test| test.name);
    let timeout = scaled(current().map_or(DEFAULT_TIMEOUT, |test| test.timeout));
    log::error!(
        "ktest: test {position} {name} ... FAILED: timeout after {} s",
        timeout.as_secs()
    );
    qemu::exit(qemu::ExitCode::Failure);
}

/// Returns the test being run, if any.
fn current() -> Option<&'static Test> {
    // SAFETY: `CURRENT` is either null or points to a `Test` given to the
    // runner: the tests registered by `#[ktest]` are statics.
    unsafe { CURRENT.load(Ordering::SeqCst).as_ref() }
}

/// Reports the panic of a test, then stops QEMU: with the code asking the
/// runner to continue with the next test if the test was expected to panic
/// (with the expected message), or with the failure code otherwise.
pub fn panic(info: &core::panic::PanicInfo) -> ! {
    let cpu = crate::arch::smp::cpu_identifier();
    let position = POSITION.load(Ordering::SeqCst);
    let Some(test) = current() else {
        log::error!("ktest: [CPU {cpu}] panic outside of a test: {info}");
        qemu::exit(qemu::ExitCode::Failure);
    };

    // The message is formatted in a fixed buffer: the heap may be in an
    // inconsistent state, or locked by the panicking code.
    let mut message = Truncated::new();
    let _ = write!(message, "{}", info.message());
    let message = message.as_str();
    let name = test.name;

    match test.should_panic {
        ShouldPanic::Yes => {
            log::info!("ktest: test {position} {name} ... ok (panicked: {message})");
            qemu::exit(qemu::ExitCode::Continue);
        }
        ShouldPanic::WithMessage(expected) if message.contains(expected) => {
            log::info!("ktest: test {position} {name} ... ok (panicked: {message})");
            qemu::exit(qemu::ExitCode::Continue);
        }
        ShouldPanic::WithMessage(expected) => {
            log::error!(
                "ktest: test {position} {name} ... FAILED: panicked without the expected \
                 message `{expected}`"
            );
        }
        ShouldPanic::No => log::error!("ktest: test {position} {name} ... FAILED"),
    }
    if let Some(location) = info.location() {
        log::error!("[CPU {cpu}] {message} at {location}");
    } else {
        log::error!("[CPU {cpu}] {message}");
    }
    qemu::exit(qemu::ExitCode::Failure);
}

/// A buffer that keeps the beginning of what is written to it, without
/// allocating: the rest is silently dropped.
struct Truncated {
    buffer: [u8; 512],
    length: usize,
}

impl Truncated {
    const fn new() -> Self {
        Self {
            buffer: [0; 512],
            length: 0,
        }
    }

    fn as_str(&self) -> &str {
        let bytes = &self.buffer[..self.length];
        match core::str::from_utf8(bytes) {
            Ok(text) => text,
            // The buffer may end in the middle of a character.
            Err(error) => core::str::from_utf8(&bytes[..error.valid_up_to()]).unwrap_or_default(),
        }
    }
}

impl Write for Truncated {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let free = self.buffer.len() - self.length;
        let count = text.len().min(free);
        self.buffer[self.length..self.length + count].copy_from_slice(&text.as_bytes()[..count]);
        self.length += count;
        Ok(())
    }
}

/// Shuffles the slice in place with the Fisher-Yates algorithm, driven by a
/// `SplitMix64` generator: the same seed always gives the same order.
fn shuffle<T>(items: &mut [T], seed: u64) {
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    for i in (1..items.len()).rev() {
        let bound = u64::try_from(i + 1).unwrap_or(u64::MAX);
        let j = usize::try_from(next() % bound).unwrap_or(0);
        items.swap(i, j);
    }
}

/// Collects the indices of the tests selected by a predicate, in order.
fn select(tests: &[&Test], mut keep: impl FnMut(&Test) -> bool) -> Vec<usize> {
    tests
        .iter()
        .enumerate()
        .filter(|(_, test)| keep(test))
        .map(|(index, _)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Truncated, scaled, shuffle};
    use crate::test::ktest;
    use crate::time::duration::Duration;
    use alloc::vec::Vec;
    use core::fmt::Write;

    /// The factor is 1 unless the tests are run with `ktest.time_scale`: the
    /// expected value follows it, without changing it for the other tests.
    #[ktest]
    fn scaled_multiplies_by_the_time_scale() {
        let scale = super::TIME_SCALE.load(core::sync::atomic::Ordering::Relaxed);
        assert!(scale >= 1);
        assert_eq!(
            scaled(Duration::from_millis(1500)),
            Duration::from_millis(1500 * u64::from(scale))
        );
        assert_eq!(scaled(Duration::ZERO), Duration::ZERO);
    }

    #[ktest]
    fn shuffle_is_a_permutation_that_depends_on_the_seed() {
        let original: Vec<usize> = (0..100).collect();
        let mut a = original.clone();
        let mut b = original.clone();
        let mut c = original.clone();
        shuffle(&mut a, 42);
        shuffle(&mut b, 42);
        shuffle(&mut c, 43);

        assert_eq!(a, b, "The same seed must give the same order");
        assert_ne!(a, original, "The order must change");
        assert_ne!(a, c, "Another seed must give another order");
        a.sort_unstable();
        assert_eq!(a, original, "Shuffling must keep every element once");
    }

    #[ktest]
    fn truncated_buffer_keeps_the_beginning() {
        let mut buffer = Truncated::new();
        for _ in 0..100 {
            write!(buffer, "0123456789").unwrap();
        }
        expect_eq!(buffer.as_str().len(), 512);
        expect_eq!(&buffer.as_str()[..10], "0123456789");

        // A character cut by the end of the buffer is dropped.
        let mut buffer = Truncated::new();
        write!(buffer, "{}é", "a".repeat(511)).unwrap();
        expect_eq!(buffer.as_str().len(), 511);
    }

    #[ktest]
    fn other_cpus_are_parked_during_a_test() {
        use crate::{
            arch::{irq, smp},
            scheduler,
            test::wait,
            time::{duration::Duration, instant::Instant},
        };
        use alloc::sync::Arc;
        use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

        // Busy threads, more than processors: they can only run on the CPU
        // that stays awake.
        let threads = 2 * smp::cpu_count();
        let seen = Arc::new(AtomicU64::new(0));
        let done = Arc::new(AtomicUsize::new(0));
        for _ in 0..threads {
            let (seen, done) = (Arc::clone(&seen), Arc::clone(&done));
            scheduler::spawn(move || {
                wait::for_duration(Duration::from_millis(20));
                seen.fetch_or(1 << irq::without(smp::cpu_identifier), Ordering::SeqCst);
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        assert!(wait::until(Duration::from_secs(10), || done
            .load(Ordering::SeqCst)
            == threads));
        assert_eq!(
            seen.load(Ordering::SeqCst).count_ones(),
            1,
            "Threads ran on several CPUs"
        );

        // The time still goes on, even if the bootstrap processor is parked.
        let start = Instant::now();
        assert!(wait::until(Duration::from_secs(1), || start.elapsed()
            >= Duration::from_millis(10)));
    }

    #[ktest(should_panic(expected = "the expected message"))]
    fn should_panic_accepts_the_expected_message() {
        panic!("this is the expected message, with some context");
    }
}
