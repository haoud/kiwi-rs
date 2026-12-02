//! Formatting helpers, written with integer arithmetic only since the console
//! may run in an environment without floating point support (e.g. a kernel).
use core::{fmt, time::Duration};

/// Formats a number of bytes with a binary unit and one decimal (for example
/// `12.5 MiB`).
#[derive(Debug, Clone, Copy)]
pub struct Bytes(pub u64);

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        /// The binary units, from the smallest to the largest. Values lower
        /// than 1 KiB are displayed in bytes.
        const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
        if self.0 < 1024 {
            return pad(f, format_args!("{} B", self.0));
        }

        // Find the largest unit in which the value is at least 1, then compute
        // the value in tenths of this unit to display one decimal without any
        // floating point arithmetic.
        let mut unit = 0;
        let mut divisor: u64 = 1024;
        while unit + 1 < UNITS.len() && self.0 / divisor >= 1024 {
            divisor *= 1024;
            unit += 1;
        }
        let tenths = u128::from(self.0) * 10 / u128::from(divisor);
        pad(
            f,
            format_args!("{}.{} {}", tenths / 10, tenths % 10, UNITS[unit]),
        )
    }
}

/// Formats a ratio expressed in per mille as a percentage with one decimal
/// (for example `42.7%`).
#[derive(Debug, Clone, Copy)]
pub struct Percent(pub u32);

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        pad(f, format_args!("{}.{}%", self.0 / 10, self.0 % 10))
    }
}

/// Formats a duration as `HH:MM:SS`, prefixed by the number of days if the
/// duration is longer than a day.
#[derive(Debug, Clone, Copy)]
pub struct Uptime(pub Duration);

impl fmt::Display for Uptime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.0.as_secs();
        let (days, hours, minutes, seconds) =
            (secs / 86400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
        if days > 0 {
            pad(
                f,
                format_args!("{days}d {hours:02}:{minutes:02}:{seconds:02}"),
            )
        } else {
            pad(f, format_args!("{hours:02}:{minutes:02}:{seconds:02}"))
        }
    }
}

/// Formats a short duration given in nanoseconds with the largest unit in
/// which it is at least 1, and one decimal truncated (for example `850 ns`,
/// `12.5 µs` or `3.0 ms`).
#[derive(Debug, Clone, Copy)]
pub struct Nanos(pub u64);

impl fmt::Display for Nanos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        decimal(f, self.0, 1000, &["ns", "µs", "ms", "s"], " ")
    }
}

/// Formats a count with a decimal suffix (`k`, `M`, `G`) and one decimal
/// truncated when it is at least 10 000, to keep it short (for example `9999`
/// or `12.3k`).
#[derive(Debug, Clone, Copy)]
pub struct Count(pub u64);

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 < 10_000 {
            return pad(f, format_args!("{}", self.0));
        }
        decimal(f, self.0, 1000, &["", "k", "M", "G", "T", "P", "E"], "")
    }
}

/// Writes a value with the largest of the given units in which it is at least
/// 1, each unit being `base` times larger than the previous one, and with one
/// decimal truncated except for the first unit.
fn decimal(
    f: &mut fmt::Formatter<'_>,
    value: u64,
    base: u64,
    units: &[&str],
    separator: &str,
) -> fmt::Result {
    let mut unit = 0;
    let mut divisor = 1;
    while unit + 1 < units.len() && value / divisor >= base {
        divisor *= base;
        unit += 1;
    }
    if unit == 0 {
        return pad(f, format_args!("{value}{separator}{}", units[0]));
    }
    let tenths = u128::from(value) * 10 / u128::from(divisor);
    pad(
        f,
        format_args!("{}.{}{separator}{}", tenths / 10, tenths % 10, units[unit]),
    )
}

/// Returns `part / total` in per mille, or 0 if `total` is zero.
#[must_use]
pub fn permille(part: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    let ratio = u128::from(part.min(total)) * 1000 / u128::from(total);
    u32::try_from(ratio).unwrap_or(1000)
}

/// Writes the formatted arguments while honoring the width and alignment
/// requested by the caller (e.g. `{:>9}`), which `write!` alone does not.
fn pad(f: &mut fmt::Formatter<'_>, args: fmt::Arguments<'_>) -> fmt::Result {
    let mut buffer = Buffer::<32>::new();
    if fmt::write(&mut buffer, args).is_err() {
        return f.write_fmt(args);
    }
    f.pad(buffer.as_str())
}

/// A small fixed-size buffer implementing `fmt::Write`, used to format short
/// strings without allocating.
struct Buffer<const N: usize> {
    /// The bytes written into the buffer. Only the first `len` bytes are
    /// meaningful.
    data: [u8; N],
    len: usize,
}

impl<const N: usize> Buffer<N> {
    fn new() -> Self {
        Self {
            data: [0; N],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        // Only complete UTF-8 strings are written into the buffer.
        core::str::from_utf8(&self.data[..self.len]).unwrap_or_default()
    }
}

impl<const N: usize> fmt::Write for Buffer<N> {
    /// Appends a string to the buffer, or fails without writing anything if the
    /// buffer is too small to contain it.
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        if end > N {
            return Err(fmt::Error);
        }
        self.data[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Tests of the formatting of sizes, ratios and durations without floating
/// floating point arithmetic.
///
/// Expected values: sizes use the IEC binary prefixes (1 KiB = 1024 B) with
/// one decimal truncated (never rounded up, so that a nearly full unit is not
/// displayed as the next one), ratios are given in per mille, and uptimes are
/// displayed as `[Dd ]HH:MM:SS`. The formatters honour the width and the
/// alignment requested by the caller, like the formatters of `core`.
#[cfg(test)]
mod tests {
    use core::time::Duration;

    use super::{Bytes, Count, Nanos, Percent, Uptime, permille};

    #[test]
    fn nanoseconds_use_the_largest_unit() {
        assert_eq!(Nanos(0).to_string(), "0 ns");
        assert_eq!(Nanos(999).to_string(), "999 ns");
        assert_eq!(Nanos(1_000).to_string(), "1.0 µs");
        assert_eq!(Nanos(12_590).to_string(), "12.5 µs");
        assert_eq!(Nanos(3_000_000).to_string(), "3.0 ms");
        assert_eq!(Nanos(2_500_000_000).to_string(), "2.5 s");
        assert_eq!(Nanos(u64::MAX).to_string(), "18446744073.7 s");
    }

    #[test]
    fn counts_are_shortened_from_ten_thousand() {
        assert_eq!(Count(0).to_string(), "0");
        assert_eq!(Count(9_999).to_string(), "9999");
        assert_eq!(Count(10_000).to_string(), "10.0k");
        assert_eq!(Count(123_456).to_string(), "123.4k");
        assert_eq!(Count(7_250_000).to_string(), "7.2M");
        assert_eq!(Count(u64::MAX).to_string(), "18.4E");
        assert_eq!(format!("{:>6}", Count(42)), "    42");
    }

    #[test]
    fn bytes_below_one_kibibyte() {
        assert_eq!(Bytes(0).to_string(), "0 B");
        assert_eq!(Bytes(1023).to_string(), "1023 B");
    }

    #[test]
    fn bytes_use_binary_prefixes() {
        assert_eq!(Bytes(1024).to_string(), "1.0 KiB");
        assert_eq!(Bytes(1536).to_string(), "1.5 KiB");
        assert_eq!(Bytes(1024 * 1024).to_string(), "1.0 MiB");
        assert_eq!(Bytes(5 * 1024 * 1024 * 1024).to_string(), "5.0 GiB");
        assert_eq!(Bytes(1 << 40).to_string(), "1.0 TiB");
        assert_eq!(Bytes(1 << 50).to_string(), "1.0 PiB");
    }

    #[test]
    fn bytes_decimal_is_truncated() {
        assert_eq!(Bytes(1024 * 1024 - 1).to_string(), "1023.9 KiB");
        assert_eq!(Bytes(2047).to_string(), "1.9 KiB");
    }

    #[test]
    fn bytes_larger_than_a_pebibyte_stay_in_pebibytes() {
        assert_eq!(Bytes(u64::MAX).to_string(), "16383.9 PiB");
    }

    #[test]
    fn percent_from_per_mille() {
        assert_eq!(Percent(0).to_string(), "0.0%");
        assert_eq!(Percent(427).to_string(), "42.7%");
        assert_eq!(Percent(1000).to_string(), "100.0%");
    }

    #[test]
    fn per_mille_ratio() {
        assert_eq!(permille(1, 2), 500);
        assert_eq!(permille(1, 3), 333);
        assert_eq!(permille(2, 3), 666, "Ratios are truncated");
        assert_eq!(permille(0, 10), 0);
        assert_eq!(permille(10, 10), 1000);
        assert_eq!(permille(u64::MAX, u64::MAX), 1000);
    }

    #[test]
    fn per_mille_of_nothing_is_zero() {
        assert_eq!(permille(5, 0), 0);
    }

    #[test]
    fn per_mille_is_capped_at_one_thousand() {
        assert_eq!(permille(20, 10), 1000);
    }

    // The durations are written in seconds, the unit displayed by `Uptime`.
    #[allow(clippy::duration_suboptimal_units)]
    #[test]
    fn uptime_format() {
        assert_eq!(Uptime(Duration::ZERO).to_string(), "00:00:00");
        assert_eq!(
            Uptime(Duration::from_millis(59_999)).to_string(),
            "00:00:59"
        );
        assert_eq!(
            Uptime(Duration::from_secs(3_600 + 2 * 60 + 3)).to_string(),
            "01:02:03"
        );
        assert_eq!(Uptime(Duration::from_secs(86_399)).to_string(), "23:59:59");
        assert_eq!(
            Uptime(Duration::from_secs(86_400)).to_string(),
            "1d 00:00:00"
        );
        assert_eq!(
            Uptime(Duration::from_secs(3 * 86_400 + 4 * 3_600)).to_string(),
            "3d 04:00:00"
        );
    }

    #[test]
    fn formatters_honour_width_and_alignment() {
        assert_eq!(format!("{:>9}", Bytes(1536)), "  1.5 KiB");
        assert_eq!(format!("{:<9}|", Bytes(1)), "1 B      |");
        assert_eq!(format!("{:^8}", Percent(5)), "  0.5%  ");
        assert_eq!(
            format!("{:>10}", Uptime(Duration::from_secs(1))),
            "  00:00:01"
        );
    }
}
