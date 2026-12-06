//! The options of the test runner, given by `scripts/qemu-test.sh` on the
//! command line of the kernel.
use alloc::vec::Vec;
use core::fmt;

use super::{Test, select, shuffle};

/// The largest factor accepted by `ktest.time_scale`. A larger one is ignored,
/// so that a scaled timeout cannot overflow.
pub const MAX_TIME_SCALE: u32 = 100;

/// Asks the bootloader for the command line of the kernel.
static CMDLINE_REQUEST: limine::request::ExecutableCmdlineRequest =
    limine::request::ExecutableCmdlineRequest::new();

/// The options of the test runner. Each one is read from an argument of the
/// command line of the kernel, and has a default value when it is absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// `ktest.skip=<position>`: the number of tests of the plan already run
    /// by the previous boots, which ended with a panic.
    pub skip: usize,

    /// `ktest.filter=<text>[,<text>...]`: only the tests whose name contains
    /// one of the texts are run.
    pub filter: Option<&'static str>,

    /// `ktest.seed=<number>`: the seed used to shuffle the tests. They are
    /// run in the order of the compiler without it.
    pub seed: Option<u64>,

    /// `ktest.only=<index>`: runs only the test with this index in the list
    /// of all the tests, even if it is ignored or needs a fresh boot. This is
    /// how the tests that need a fresh boot are run.
    pub only: Option<usize>,

    /// `ktest.shard=<index>/<count>`: runs only one test out of `count` of
    /// the plan, starting with the test at `index`, so that `count` virtual
    /// machines can share the tests.
    pub shard: (usize, usize),

    /// `ktest.time_scale=<factor>`: the factor by which the timeouts of the
    /// tests are multiplied (see [`super::scaled`]), for slow machines such as
    /// the runners of a CI pipeline. It is 1 by default, and a value of 0 or
    /// above [`MAX_TIME_SCALE`] is ignored.
    pub time_scale: u32,
}

impl Options {
    /// Reads the options on the command line of the kernel.
    #[must_use]
    pub fn from_cmdline() -> Self {
        let cmdline = CMDLINE_REQUEST
            .get_response()
            .and_then(|response| response.cmdline().to_str().ok())
            .unwrap_or_default();
        Self::parse(cmdline)
    }

    /// Reads the options in the given command line. An invalid value is
    /// ignored, like an absent one.
    #[must_use]
    pub fn parse(cmdline: &'static str) -> Self {
        let argument = |name: &str| {
            cmdline
                .split_whitespace()
                .find_map(|argument| argument.strip_prefix(name)?.strip_prefix('='))
        };
        let shard = argument("ktest.shard")
            .and_then(|shard| shard.split_once('/'))
            .and_then(|(index, count)| Some((index.parse().ok()?, count.parse().ok()?)))
            .filter(|&(index, count)| index < count)
            .unwrap_or((0, 1));
        Self {
            skip: argument("ktest.skip")
                .and_then(|skip| skip.parse().ok())
                .unwrap_or(0),
            filter: argument("ktest.filter").filter(|filter| !filter.is_empty()),
            seed: argument("ktest.seed").and_then(|seed| seed.parse().ok()),
            only: argument("ktest.only").and_then(|only| only.parse().ok()),
            shard,
            time_scale: argument("ktest.time_scale")
                .and_then(|scale| scale.parse().ok())
                .filter(|scale| (1..=MAX_TIME_SCALE).contains(scale))
                .unwrap_or(1),
        }
    }

    /// Whether a test with the given name is selected by the filter.
    #[must_use]
    pub fn matches(&self, name: &str) -> bool {
        self.filter.is_none_or(|filter| {
            filter
                .split(',')
                .filter(|text| !text.is_empty())
                .any(|text| name.contains(text))
        })
    }

    /// Returns the indices of the tests to run, in the order to run them.
    #[must_use]
    pub fn plan(&self, tests: &[&Test]) -> Vec<usize> {
        if let Some(only) = self.only {
            return if only < tests.len() {
                alloc::vec![only]
            } else {
                Vec::new()
            };
        }
        let mut plan = select(tests, |test| {
            !test.ignore && !test.fresh_boot && self.matches(test.name)
        });
        if let Some(seed) = self.seed {
            shuffle(&mut plan, seed);
        }
        let (index, count) = self.shard;
        plan.into_iter().skip(index).step_by(count).collect()
    }
}

impl fmt::Display for Options {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(only) = self.only {
            return write!(f, "only test {only}");
        }
        match self.seed {
            Some(seed) => write!(f, "seed {seed}")?,
            None => write!(f, "in order")?,
        }
        if let Some(filter) = self.filter {
            write!(f, ", filter {filter}")?;
        }
        if self.shard.1 > 1 {
            write!(f, ", shard {}/{}", self.shard.0, self.shard.1)?;
        }
        if self.time_scale != 1 {
            write!(f, ", time scale {}", self.time_scale)?;
        }
        Ok(())
    }
}

/// Tests of the options of the runner, whose syntax is the one written by
/// `scripts/qemu-test.sh`.
#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::{MAX_TIME_SCALE, Options};
    use crate::{
        test::{ShouldPanic, Test, ktest},
        time::duration::Duration,
    };

    fn test(name: &'static str, ignore: bool, fresh_boot: bool) -> Test {
        Test {
            name,
            function: || {},
            should_panic: ShouldPanic::No,
            ignore,
            fresh_boot,
            timeout: Duration::from_secs(1),
            smp: false,
        }
    }

    #[ktest]
    fn options_default_to_running_everything_in_order() {
        let options = Options::parse("quiet");
        assert_eq!(options.skip, 0);
        assert_eq!(options.filter, None);
        assert_eq!(options.seed, None);
        assert_eq!(options.only, None);
        assert_eq!(options.shard, (0, 1));
        assert_eq!(options.time_scale, 1);
    }

    #[ktest]
    fn options_are_parsed() {
        let options =
            Options::parse("ktest.skip=3 ktest.filter=buddy,heap ktest.seed=42 ktest.shard=1/4");
        assert_eq!(options.skip, 3);
        assert_eq!(options.filter, Some("buddy,heap"));
        assert_eq!(options.seed, Some(42));
        assert_eq!(options.shard, (1, 4));
        assert_eq!(Options::parse("ktest.only=7").only, Some(7));
        assert_eq!(Options::parse("ktest.time_scale=3").time_scale, 3);
    }

    #[ktest]
    fn time_scale_out_of_range_is_ignored() {
        assert_eq!(Options::parse("ktest.time_scale=0").time_scale, 1);
        assert_eq!(Options::parse("ktest.time_scale=abc").time_scale, 1);
        assert_eq!(Options::parse("ktest.time_scale=-2").time_scale, 1);
        let largest = alloc::format!("ktest.time_scale={MAX_TIME_SCALE}");
        let above = alloc::format!("ktest.time_scale={}", MAX_TIME_SCALE + 1);
        let parse = |cmdline: alloc::string::String| {
            Options::parse(alloc::boxed::Box::leak(cmdline.into_boxed_str())).time_scale
        };
        assert_eq!(parse(largest), MAX_TIME_SCALE);
        assert_eq!(parse(above), 1);
    }

    #[ktest]
    fn time_scale_is_displayed_when_it_is_not_one() {
        let display = |cmdline| alloc::format!("{}", Options::parse(cmdline));
        assert_eq!(display("ktest.seed=7"), "seed 7");
        assert_eq!(
            display("ktest.seed=7 ktest.time_scale=3"),
            "seed 7, time scale 3"
        );
    }

    #[ktest]
    fn invalid_options_are_ignored() {
        let options = Options::parse("ktest.skip=x ktest.seed= ktest.shard=4/4 ktest.skipper=2");
        assert_eq!(options, Options::parse(""));
        assert_eq!(Options::parse("ktest.shard=1-4").shard, (0, 1));
    }

    #[ktest]
    fn filter_matches_any_of_its_texts() {
        let options = Options::parse("ktest.filter=buddy,,heap");
        assert!(options.matches("kernel::mm::buddy::tests::merge"));
        assert!(options.matches("heap::large"));
        assert!(!options.matches("kernel::time::tests::tick"));
        assert!(Options::parse("").matches("anything"));
    }

    #[ktest]
    fn plan_skips_ignored_fresh_and_filtered_tests() {
        let (a, b, c, d) = (
            test("a::one", false, false),
            test("a::ignored", true, false),
            test("a::fresh", false, true),
            test("b::two", false, false),
        );
        let tests = [&a, &b, &c, &d];
        assert_eq!(Options::parse("").plan(&tests), [0, 3]);
        assert_eq!(Options::parse("ktest.filter=b::").plan(&tests), [3]);
        // A test run alone is run even if it is ignored or needs a fresh boot.
        assert_eq!(Options::parse("ktest.only=1").plan(&tests), [1]);
        assert_eq!(Options::parse("ktest.only=2").plan(&tests), [2]);
        assert!(Options::parse("ktest.only=4").plan(&tests).is_empty());
    }

    #[ktest]
    fn shards_split_the_shuffled_plan() {
        let all: Vec<Test> = (0..10).map(|_| test("t", false, false)).collect();
        let tests: Vec<&Test> = all.iter().collect();

        let shuffled = Options::parse("ktest.seed=5").plan(&tests);
        assert_ne!(shuffled, (0..10).collect::<Vec<_>>());

        let mut union = Vec::new();
        for shard in 0..3 {
            let cmdline = alloc::format!("ktest.seed=5 ktest.shard={shard}/3");
            let plan =
                Options::parse(alloc::boxed::Box::leak(cmdline.into_boxed_str())).plan(&tests);
            // Each shard keeps the shuffled order.
            assert!(plan.iter().all(|index| shuffled.contains(index)));
            union.extend(plan);
        }
        union.sort_unstable();
        assert_eq!(
            union,
            (0..10).collect::<Vec<_>>(),
            "Shards must split the plan exactly"
        );
    }
}
