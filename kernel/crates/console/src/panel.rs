//! The panels of the sidebar.
//!
//! The sidebar on the right of the shell is a vertical stack of panels, each
//! one displaying some information about the system inside a bordered block.
//! New panels can be added to the console by implementing the [`Panel`] trait.
use alloc::{format, vec::Vec};

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, LineGauge, RenderDirection, Sparkline, SparklineBar, Widget},
};

use crate::{
    format::{Bytes, Count, Nanos, Percent},
    system::{HeapActivity, MemoryUsage, Stats},
    theme,
};

/// A panel of the sidebar.
pub trait Panel: Send {
    /// Returns the title of the panel.
    fn title(&self) -> &'static str;

    /// Returns the number of rows needed by the content of the panel (without
    /// its borders) for the given width.
    fn height(&self, stats: &Stats, width: u16) -> u16;

    /// Draws the content of the panel in the given area of the buffer. The
    /// area has the width given to [`Panel::height`] and the height returned
    /// by it, or all the remaining height of the sidebar for a flexible panel.
    fn render(&self, stats: &Stats, area: Rect, buf: &mut Buffer);

    /// Returns true if the panel takes all the height left in the sidebar
    /// below the previous panels, instead of the height it requests.
    fn is_flexible(&self) -> bool {
        false
    }

    /// Called at every tick of the console with the time elapsed since the
    /// boot, to animate the panel.
    fn update(&mut self, _uptime: core::time::Duration) {}
}

/// A height for [`split_rows`] meaning "all the remaining rows".
pub const FILL: u16 = u16::MAX;

/// Splits an area into rows of the given heights, from top to bottom. A
/// height of [`FILL`] takes all the rows left, and the rows that do not fit
/// in the area are empty.
///
/// This is used instead of Ratatui's `Layout`, whose constraint solver is
/// overkill for stacking fixed heights and expensive without a floating point
/// unit (the kernel is compiled with soft-float).
#[must_use]
pub fn split_rows<const N: usize>(area: Rect, heights: [u16; N]) -> [Rect; N] {
    let mut y = area.top();
    heights.map(|height| {
        let height = height.min(area.bottom() - y);
        let row = Rect::new(area.x, y, area.width, height);
        y += height;
        row
    })
}

/// Splits an area into columns of the given widths, from left to right. A
/// width of [`FILL`] takes all the columns left minus the fixed widths of the
/// following columns.
#[must_use]
pub fn split_columns<const N: usize>(area: Rect, widths: [u16; N]) -> [Rect; N] {
    let fixed: u16 = widths
        .iter()
        .filter(|&&w| w != FILL)
        .fold(0, |a, &w| a.saturating_add(w));
    let mut x = area.left();
    widths.map(|width| {
        let width = if width == FILL {
            area.width.saturating_sub(fixed)
        } else {
            width
        }
        .min(area.right() - x);
        let column = Rect::new(x, area.y, width, area.height);
        x += width;
        column
    })
}

/// The height of the sparklines, in rows.
const SPARKLINE_HEIGHT: u16 = 4;

/// Draws a sparkline of the most recent samples of a history that fit in the
/// given area, `max` being the value of a full column. The color of each
/// sample is given by `color`.
fn render_history(
    history: &[u64],
    max: u64,
    area: Rect,
    color: impl Fn(u64) -> ratatui::style::Color,
    buf: &mut Buffer,
) {
    // Fill the background of the whole area, since the sparkline only draws
    // the columns that have a sample, and draw the newest sample on the right.
    Block::new()
        .style(Style::new().bg(theme::SURFACE))
        .render(area, buf);
    let width = usize::from(area.width);
    let recent: Vec<SparklineBar> = history
        .iter()
        .rev()
        .take(width)
        .map(|&sample| SparklineBar::from(sample).style(Style::new().fg(color(sample))))
        .collect();
    Sparkline::default()
        .data(recent)
        .max(max)
        .direction(RenderDirection::RightToLeft)
        .style(Style::new().bg(theme::SURFACE))
        .render(area, buf);
}

/// Draws a thin gauge with a label on its left.
fn render_gauge(label: Line<'_>, permille: u32, area: Rect, buf: &mut Buffer) {
    LineGauge::default()
        .ratio(f64::from(permille.min(1000)) / 1000.0)
        .label(label)
        .filled_symbol("━")
        .unfilled_symbol("─")
        .filled_style(Style::new().fg(theme::usage(permille)))
        .unfilled_style(Style::new().fg(theme::BORDER))
        .render(area, buf);
}

/// Draws a line with a label on the left and a value on the right.
fn render_key_value(key: &str, value: &Line<'_>, area: Rect, buf: &mut Buffer) {
    // The row may not fit in the panel if the screen is too small.
    if area.is_empty() {
        return;
    }
    buf.set_span(
        area.x,
        area.y,
        &Span::styled(key, theme::muted()),
        area.width,
    );
    let width = u16::try_from(value.width())
        .unwrap_or(u16::MAX)
        .min(area.width);
    buf.set_line(area.right() - width, area.y, value, width);
}

/// Displays the average load of the CPUs with its recent history, and the
/// load of each CPU.
#[derive(Debug, Clone, Copy, Default)]
pub struct CpuPanel;

impl Panel for CpuPanel {
    fn title(&self) -> &'static str {
        "CPU"
    }

    /// The panel needs one row for the average load, the rows of the
    /// sparkline, an empty row, and one row per CPU.
    fn height(&self, stats: &Stats, _: u16) -> u16 {
        let cpus = u16::try_from(stats.cpus.len()).unwrap_or(u16::MAX);
        1 + SPARKLINE_HEIGHT + 1 + cpus
    }

    /// Draws the average load and the number of CPUs, the history of the
    /// average load, and a gauge with the load of each CPU.
    fn render(&self, stats: &Stats, area: Rect, buf: &mut Buffer) {
        let load = stats.total_load();
        let [summary, history, _, cpus] = split_rows(area, [1, SPARKLINE_HEIGHT, 1, FILL]);

        let value = Line::from(vec_spans([
            Span::styled(
                format!("{}", Percent(load)),
                Style::new()
                    .fg(theme::usage(load))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("  {} cores", stats.cpus.len()), theme::muted()),
        ]));
        render_key_value("average load", &value, summary, buf);

        let samples: Vec<u64> = stats.load_history.iter().copied().collect();
        render_history(&samples, 1000, history, |_| theme::TEAL, buf);

        for (row, cpu) in cpus.rows().zip(&stats.cpus) {
            let label = Line::from(vec_spans([
                Span::styled(format!("cpu{:<2} ", cpu.id), theme::muted()),
                Span::styled(
                    format!("{:>6} ", Percent(cpu.permille)),
                    Style::new().fg(theme::TEXT),
                ),
            ]));
            render_gauge(label, cpu.permille, row, buf);
        }
    }
}

/// Displays the usage of the physical memory, and the part used by the kernel.
#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryPanel;

impl MemoryPanel {
    /// Draws the heading: the usage ratio, colored by its level, and the size
    /// of the physical memory.
    fn render_heading(usage: MemoryUsage, area: Rect, buf: &mut Buffer) {
        let permille = usage.permille();
        let value = Line::from(vec_spans([
            Span::styled(
                format!("{}", Percent(permille)),
                Style::new()
                    .fg(theme::usage(permille))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("  {}", Bytes(usage.total)), theme::muted()),
        ]));
        render_key_value("Memory usage", &value, area, buf);
    }

    /// Draws the memory used on one row, in bytes.
    fn render_physical(usage: MemoryUsage, area: Rect, buf: &mut Buffer) {
        let value = Line::from(Span::styled(
            format!("{}", Bytes(usage.used)),
            Style::new().fg(theme::TEXT),
        ));
        render_key_value("physical", &value, area, buf);
    }

    /// Draws the memory used by the kernel on one row: the share of the
    /// physical memory that it represents, then the number of bytes,
    /// aligned with the one of the physical memory.
    fn render_kernel(usage: MemoryUsage, area: Rect, buf: &mut Buffer) {
        let value = Line::from(vec_spans([
            Span::styled(
                format!("({}) ", Percent(usage.kernel_permille())),
                theme::muted(),
            ),
            Span::styled(
                format!("{}", Bytes(usage.kernel)),
                Style::new().fg(theme::TEXT),
            ),
        ]));
        render_key_value("kernel", &value, area, buf);
    }
}

impl Panel for MemoryPanel {
    fn title(&self) -> &'static str {
        "Memory"
    }

    /// The panel needs one row for its heading, the rows of the sparkline, an
    /// empty row, and one row each for the physical memory and the kernel.
    fn height(&self, _: &Stats, _: u16) -> u16 {
        1 + SPARKLINE_HEIGHT + 1 + 1 + 1
    }

    /// Draws the usage ratio and the size of the physical memory, the history
    /// of its usage colored by its level, then the memory used in total and by
    /// the kernel.
    fn render(&self, stats: &Stats, area: Rect, buf: &mut Buffer) {
        let [heading, history, _, physical, kernel] =
            split_rows(area, [1, SPARKLINE_HEIGHT, 1, 1, 1]);

        Self::render_heading(stats.memory, heading, buf);

        // A row of the sparkline has 8 levels: raise the samples that are not
        // zero to the lowest one, so that a small usage is still visible.
        let levels = 8 * u64::from(SPARKLINE_HEIGHT);
        let lowest = 1000u64.div_ceil(levels);
        let samples: Vec<u64> = stats
            .memory_history
            .iter()
            .map(|&sample| if sample == 0 { 0 } else { sample.max(lowest) })
            .collect();
        let color = |sample| theme::usage(u32::try_from(sample).unwrap_or(u32::MAX));
        render_history(&samples, 1000, history, color, buf);

        Self::render_physical(stats.memory, physical, buf);
        Self::render_kernel(stats.memory, kernel, buf);
    }
}

/// Draws an auto-scaled sparkline of the most recent samples of a history: a
/// full column is the largest sample displayed, so that the variations stay
/// visible whatever the order of magnitude of the samples.
fn render_scaled_history(history: &[u64], area: Rect, buf: &mut Buffer) {
    let width = usize::from(area.width);
    let visible = history.iter().rev().take(width);
    let max = visible.max().copied().unwrap_or(0).max(1);
    render_history(history, max, area, |_| theme::INFO, buf);
}

/// Displays the number of interrupts per second with its recent history, and
/// for each source of interrupts its line, if it has one, its rate and the
/// average and longest durations of its handlers, then the jitter of the timer.
#[derive(Debug, Clone, Copy, Default)]
pub struct InterruptsPanel;

impl InterruptsPanel {
    /// The widths of the columns of the table of the sources, after the
    /// column of the name of the source: its line, its rate, and the average
    /// and longest durations of its handlers.
    const COLUMNS: [u16; 4] = [5, 7, 9, 9];

    /// Draws a row of the table of the sources: the name on the left, and the
    /// values right-aligned in their columns.
    fn render_row(name: &Span<'_>, values: [Span<'_>; 4], area: Rect, buf: &mut Buffer) {
        if area.is_empty() {
            return;
        }
        let [name_area, line, rate, average, max] = split_columns(
            area,
            [
                FILL,
                Self::COLUMNS[0],
                Self::COLUMNS[1],
                Self::COLUMNS[2],
                Self::COLUMNS[3],
            ],
        );
        buf.set_span(name_area.x, name_area.y, name, name_area.width);
        for (column, value) in [line, rate, average, max].into_iter().zip(values) {
            let width = u16::try_from(value.width())
                .unwrap_or(u16::MAX)
                .min(column.width);
            buf.set_span(column.right() - width, column.y, &value, width);
        }
    }
}

impl Panel for InterruptsPanel {
    fn title(&self) -> &'static str {
        "Interrupts"
    }

    /// The panel needs one row for the total rate, the rows of the sparkline,
    /// an empty row, a header, one row per source, an empty row and one row
    /// for the jitter of the timer.
    fn height(&self, stats: &Stats, _: u16) -> u16 {
        if stats.interrupts.is_empty() {
            return 1;
        }
        let sources = u16::try_from(stats.interrupts.len()).unwrap_or(u16::MAX);
        let jitter = if stats.timer_jitter_ns.is_some() {
            2
        } else {
            0
        };
        (1 + SPARKLINE_HEIGHT + 1 + 1 + jitter).saturating_add(sources)
    }

    fn render(&self, stats: &Stats, area: Rect, buf: &mut Buffer) {
        if stats.interrupts.is_empty() {
            buf.set_span(
                area.x,
                area.y,
                &Span::styled("not available", theme::muted()),
                area.width,
            );
            return;
        }

        let sources = u16::try_from(stats.interrupts.len()).unwrap_or(u16::MAX);
        let [summary, history, _, header, table, _, jitter] =
            split_rows(area, [1, SPARKLINE_HEIGHT, 1, 1, sources, 1, 1]);

        let value = Line::from(vec_spans([
            Span::styled(
                format!("{}", Count(stats.total_interrupts())),
                Style::new().fg(theme::TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" /s", theme::muted()),
        ]));
        render_key_value("total", &value, summary, buf);

        let samples: Vec<u64> = stats.irq_history.iter().copied().collect();
        render_scaled_history(&samples, history, buf);

        Self::render_row(
            &Span::styled("source", theme::muted()),
            [
                Span::styled("line", theme::muted()),
                Span::styled("/s", theme::muted()),
                Span::styled("avg", theme::muted()),
                Span::styled("max", theme::muted()),
            ],
            header,
            buf,
        );
        for (row, irq) in table.rows().zip(&stats.interrupts) {
            // A source without any interrupt during the period has no
            // duration: a dash is clearer than "0 ns".
            let (average, max) = if irq.per_second == 0 {
                (
                    Span::styled("-", theme::muted()),
                    Span::styled("-", theme::muted()),
                )
            } else {
                (
                    Span::styled(format!("{}", Nanos(irq.average_ns)), theme::text()),
                    Span::styled(
                        format!("{}", Nanos(irq.max_ns)),
                        Style::new().fg(latency_color(irq.max_ns)),
                    ),
                )
            };
            Self::render_row(
                &Span::styled(irq.source.name(), Style::new().fg(theme::TEXT)),
                [
                    irq.source.line().map_or_else(
                        || Span::styled("-", theme::muted()),
                        |line| Span::styled(format!("{line}"), theme::text()),
                    ),
                    Span::styled(format!("{}", Count(irq.per_second)), theme::text()),
                    average,
                    max,
                ],
                row,
                buf,
            );
        }

        if let Some(ns) = stats.timer_jitter_ns {
            let value = Line::from(Span::styled(
                format!("{}", Nanos(ns)),
                Style::new().fg(latency_color(ns)),
            ));
            render_key_value("timer jitter", &value, jitter, buf);
        }
    }
}

/// Returns the color of a latency: green below 50 µs, yellow below 1 ms, and
/// red above, when it becomes noticeable at the 1 kHz rate of a timer.
fn latency_color(ns: u64) -> ratatui::style::Color {
    match ns {
        0..50_000 => theme::SUCCESS,
        50_000..1_000_000 => theme::WARNING,
        _ => theme::ERROR,
    }
}

/// Displays the usage of the kernel heap, and the number of allocations and
/// frees per second with the recent history of the allocations.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeapPanel;

impl HeapPanel {
    /// Draws the heading: the memory allocated, the size of the heap and the
    /// usage ratio between them, colored by its level.
    fn render_heading(heap: &HeapActivity, area: Rect, buf: &mut Buffer) {
        let permille = crate::format::permille(heap.used, heap.size);
        let value = Line::from(vec_spans([
            Span::styled(
                format!("{}", Bytes(heap.used)),
                Style::new().fg(theme::TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" / {}", Bytes(heap.size)), theme::muted()),
            Span::styled(
                format!("  {}", Percent(permille)),
                Style::new().fg(theme::usage(permille)),
            ),
        ]));
        render_key_value("used", &value, area, buf);
    }
}

impl Panel for HeapPanel {
    fn title(&self) -> &'static str {
        "Kernel heap"
    }

    /// The panel needs one row for its heading, the rows of the sparkline, an
    /// empty row and three rows of counters.
    fn height(&self, stats: &Stats, _: u16) -> u16 {
        if stats.heap.is_none() {
            return 1;
        }
        1 + SPARKLINE_HEIGHT + 1 + 3
    }

    fn render(&self, stats: &Stats, area: Rect, buf: &mut Buffer) {
        let Some(heap) = &stats.heap else {
            buf.set_span(
                area.x,
                area.y,
                &Span::styled("not available", theme::muted()),
                area.width,
            );
            return;
        };

        let [heading, history, _, allocations, frees, live] =
            split_rows(area, [1, SPARKLINE_HEIGHT, 1, 1, 1, 1]);
        Self::render_heading(heap, heading, buf);

        let samples: Vec<u64> = stats.allocation_history.iter().copied().collect();
        render_scaled_history(&samples, history, buf);

        let rate = |count: u64| {
            Line::from(vec_spans([
                Span::styled(format!("{}", Count(count)), theme::text()),
                Span::styled(" /s", theme::muted()),
            ]))
        };
        render_key_value(
            "allocations",
            &rate(heap.allocations_per_second),
            allocations,
            buf,
        );
        render_key_value("frees", &rate(heap.frees_per_second), frees, buf);
        let value = Line::from(Span::styled(format!("{}", Count(heap.live)), theme::text()));
        render_key_value("live objects", &value, live, buf);
    }
}

/// Builds a vector of spans from an array, to build a [`Line`].
fn vec_spans<const N: usize>(spans: [Span<'static>; N]) -> Vec<Span<'static>> {
    Vec::from(spans)
}

/// Tests of the memory panel.
///
/// The expectations come from its specification: from top to bottom, a heading
/// with the usage and the size of the memory, the history colored by the usage,
/// an empty row, the memory used, then the memory used by the kernel with its
/// share of the physical memory.
#[cfg(test)]
mod tests {
    use ratatui::{buffer::Buffer, layout::Rect};

    use super::{MemoryPanel, Panel};
    use crate::{
        system::{MemoryUsage, Stats},
        theme,
    };

    const MIB: u64 = 1024 * 1024;

    fn stats(total: u64, used: u64, kernel: u64) -> Stats {
        Stats {
            memory: MemoryUsage {
                total,
                used,
                kernel,
            },
            ..Stats::default()
        }
    }

    fn draw(stats: &Stats, width: u16) -> Buffer {
        let area = Rect::new(0, 0, width, MemoryPanel.height(stats, width));
        let mut buf = Buffer::empty(area);
        MemoryPanel.render(stats, area, &mut buf);
        buf
    }

    fn rows(buf: &Buffer) -> Vec<String> {
        let area = buf.area;
        (area.top()..area.bottom())
            .map(|y| {
                (area.left()..area.right())
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect()
    }

    fn row_of(rows: &[String], text: &str) -> usize {
        rows.iter()
            .position(|row| row.contains(text))
            .unwrap_or_else(|| panic!("{text:?} not found in {rows:#?}"))
    }

    #[test]
    fn rows_are_in_the_expected_order() {
        let rows = rows(&draw(&stats(128 * MIB, 64 * MIB, 32 * MIB), 44));
        assert_eq!(row_of(&rows, "Memory usage"), 0);
        let physical = row_of(&rows, "physical");
        assert!(rows[physical - 1].trim().is_empty(), "No empty row");
        assert_eq!(row_of(&rows, "kernel"), physical + 1);
        assert_eq!(rows.len(), physical + 2, "Useless rows");
    }

    #[test]
    fn values_are_displayed() {
        let rows = rows(&draw(&stats(128 * MIB, 64 * MIB, 32 * MIB), 44));
        assert!(rows[0].contains("50.0%") && rows[0].trim_end().ends_with("128.0 MiB"));
        assert!(rows[row_of(&rows, "physical")].contains("64.0 MiB"));
        let kernel = &rows[row_of(&rows, "kernel")];
        assert!(kernel.contains("32.0 MiB") && kernel.contains("25.0%"));
    }

    #[test]
    fn bytes_are_aligned_on_the_right() {
        let rows = rows(&draw(&stats(128 * MIB, 64 * MIB, 32 * MIB), 44));
        assert!(rows[row_of(&rows, "physical")].ends_with("64.0 MiB"));
        assert!(rows[row_of(&rows, "kernel")].ends_with("32.0 MiB"));
    }

    #[test]
    fn usage_is_colored_by_its_level() {
        for (used, color) in [
            (20 * MIB, theme::SUCCESS),
            (90 * MIB, theme::WARNING),
            (125 * MIB, theme::ERROR),
        ] {
            let buf = draw(&stats(128 * MIB, used, MIB), 44);
            let percent = (0..44).find(|&x| buf[(x, 0)].symbol() == "%").unwrap();
            assert_eq!(buf[(percent, 0)].fg, color, "{used} bytes used");
        }
    }

    #[test]
    fn history_is_drawn_between_the_heading_and_the_values() {
        let mut stats = stats(128 * MIB, 64 * MIB, 32 * MIB);
        stats.memory_history.extend([1000; 128]);
        let rows = rows(&draw(&stats, 44));
        let end = row_of(&rows, "physical") - 1;
        let history: Vec<_> = (0..end).filter(|&y| rows[y].contains('█')).collect();
        assert!(history.len() >= 4, "The history is too small");
        assert!(history.iter().all(|&y| y > 0 && y < end));
    }

    #[test]
    fn samples_of_the_history_are_colored_by_their_level() {
        // From the oldest to the newest, on the right.
        let mut stats = stats(128 * MIB, 64 * MIB, 32 * MIB);
        stats.memory_history.extend([100, 700, 950]);
        let buf = draw(&stats, 44);
        let bottom = buf.area.height - 4;
        for (x, color) in [
            (41, theme::SUCCESS),
            (42, theme::WARNING),
            (43, theme::ERROR),
        ] {
            assert_ne!(buf[(x, bottom)].symbol(), " ");
            assert_eq!(buf[(x, bottom)].fg, color, "Column {x}");
        }
    }

    #[test]
    fn small_usage_is_visible_in_the_history() {
        let mut stats = stats(128 * MIB, 3 * MIB, 3 * MIB);
        stats.memory_history.extend([25; 128]);
        let rows = rows(&draw(&stats, 44));
        let end = row_of(&rows, "physical") - 1;
        assert!(
            rows[1..end].iter().any(|row| !row.trim().is_empty()),
            "A usage of 2.5 % is not visible"
        );
    }

    #[test]
    fn labels_stay_readable_with_huge_values() {
        let stats = stats(u64::MAX, u64::MAX, u64::MAX);
        let rows = rows(&draw(&stats, 44));
        row_of(&rows, "physical");
        row_of(&rows, "kernel");
    }

    #[test]
    fn degenerate_statistics_do_not_panic() {
        for (total, used, kernel) in [(0, 0, 0), (0, MIB, MIB), (MIB, 2 * MIB, 3 * MIB)] {
            draw(&stats(total, used, kernel), 44);
        }
    }

    #[test]
    fn any_size_can_be_drawn() {
        let stats = stats(128 * MIB, 64 * MIB, 32 * MIB);
        for width in 1..60 {
            for height in 0..12 {
                let area = Rect::new(0, 0, width, height);
                MemoryPanel.render(&stats, area, &mut Buffer::empty(area));
            }
        }
    }
}

/// Tests of the interrupts and kernel heap panels.
///
/// Expected behaviors: both panels display "not available" on a single row
/// when the system does not provide their statistics; otherwise the
/// interrupts panel displays the total rate, one row per source with its
/// rate and durations (a dash instead of the durations of a source without
/// interrupts), and the jitter of the timer, and the heap panel displays its
/// usage and its rates. Any size can be drawn without panicking.
#[cfg(test)]
mod activity_tests {
    use ratatui::{buffer::Buffer, layout::Rect};

    use super::{HeapPanel, InterruptsPanel, Panel};
    use crate::system::{HeapActivity, IrqRate, IrqSource, Stats};

    fn rows(panel: &dyn Panel, stats: &Stats, width: u16) -> Vec<String> {
        let area = Rect::new(0, 0, width, panel.height(stats, width));
        let mut buf = Buffer::empty(area);
        panel.render(stats, area, &mut buf);
        (0..area.height)
            .map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    fn stats() -> Stats {
        Stats {
            interrupts: alloc::vec![
                IrqRate {
                    source: IrqSource::Named("timer"),
                    per_second: 4000,
                    average_ns: 3_500,
                    max_ns: 120_000,
                },
                IrqRate {
                    source: IrqSource::Line {
                        number: 1,
                        name: "ps2-keyboard".into(),
                    },
                    per_second: 0,
                    average_ns: 0,
                    max_ns: 0,
                },
            ],
            timer_jitter_ns: Some(2_300_000),
            heap: Some(HeapActivity {
                size: 2 * 1024 * 1024,
                used: 1024 * 1024,
                allocations_per_second: 123_456,
                frees_per_second: 1000,
                live: 60,
            }),
            ..Stats::default()
        }
    }

    #[test]
    fn missing_statistics_are_not_available() {
        for panel in [&InterruptsPanel as &dyn Panel, &HeapPanel] {
            let rows = rows(panel, &Stats::default(), 42);
            assert_eq!(rows.len(), 1);
            assert!(rows[0].contains("not available"));
        }
    }

    #[test]
    fn interrupts_are_displayed_by_source() {
        let rows = rows(&InterruptsPanel, &stats(), 42);
        assert!(rows[0].contains("total") && rows[0].contains("4000"));
        // At 42 columns, the name takes 12 columns, then the line 5.
        let line_of = |row: &String| row.chars().skip(12).take(5).collect::<String>();
        let header = rows.iter().find(|row| row.contains("source")).unwrap();
        assert_eq!(line_of(header).trim(), "line");
        let timer = rows.iter().find(|row| row.contains("timer ")).unwrap();
        assert!(timer.contains("4000") && timer.contains("3.5 µs") && timer.contains("120.0 µs"));
        assert_eq!(line_of(timer).trim(), "-");
        let keyboard = rows
            .iter()
            .find(|row| row.contains("ps2-keyboard"))
            .unwrap();
        assert_eq!(line_of(keyboard).trim(), "1");
        assert!(keyboard.contains('-') && !keyboard.contains("ns"));
        let jitter = rows.last().unwrap();
        assert!(jitter.contains("timer jitter") && jitter.contains("2.3 ms"));
    }

    #[test]
    fn heap_activity_is_displayed() {
        let rows = rows(&HeapPanel, &stats(), 42);
        assert!(rows[0].contains("1.0 MiB") && rows[0].contains("2.0 MiB"));
        assert!(rows[0].contains("50.0%"));
        assert!(
            rows.iter()
                .any(|row| row.contains("allocations") && row.contains("123.4k"))
        );
        assert!(
            rows.iter()
                .any(|row| row.contains("frees") && row.contains("1000"))
        );
        assert!(
            rows.iter()
                .any(|row| row.contains("live objects") && row.contains("60"))
        );
    }

    #[test]
    fn any_size_can_be_drawn() {
        let stats = stats();
        for panel in [&InterruptsPanel as &dyn Panel, &HeapPanel] {
            for width in 1..60 {
                for height in 0..16 {
                    let area = Rect::new(0, 0, width, height);
                    panel.render(&stats, area, &mut Buffer::empty(area));
                }
            }
        }
    }
}
