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
    format::{Bytes, Percent},
    system::{MemoryUsage, Stats},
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
/// given area. The color of each sample is given by `color`.
fn render_history(
    history: &[u64],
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
        .max(1000)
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
        render_history(&samples, history, |_| theme::TEAL, buf);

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

    /// Draws the memory used by the kernel on one row: the share of the physical
    /// memory that it represents, then the number of bytes, aligned with the
    /// one of the physical memory.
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
        render_history(&samples, history, color, buf);

        Self::render_physical(stats.memory, physical, buf);
        Self::render_kernel(stats.memory, kernel, buf);
    }
}

/// Builds a vector of spans from an array, to build a [`Line`].
fn vec_spans<const N: usize>(spans: [Span<'static>; N]) -> Vec<Span<'static>> {
    Vec::from(spans)
}

/// A hexadecimal dump of a memory region that scrolls continuously, looping
/// back to the start of the region when its end is reached.
#[derive(Debug, Clone, Copy)]
pub struct HexDumpPanel {
    title: &'static str,
    memory: &'static [u8],

    /// The offset of the first byte displayed when the console starts.
    start: usize,

    /// The number of lines scrolled since the console started.
    scrolled: usize,
}

impl HexDumpPanel {
    /// The time between two lines of the dump.
    pub const LINE_PERIOD: core::time::Duration = core::time::Duration::from_millis(100);

    /// The width of the address column, followed by a space.
    const ADDRESS_WIDTH: u16 = 9;

    /// Creates a panel dumping the given memory, which must never be modified
    /// since it is read without any synchronization (e.g. read-only data).
    #[must_use]
    pub const fn new(title: &'static str, memory: &'static [u8]) -> Self {
        Self {
            title,
            memory,
            start: 0,
            scrolled: 0,
        }
    }

    /// Starts the dump at the given offset in the memory, for example to skip
    /// a dull beginning.
    #[must_use]
    pub const fn starting_at(mut self, offset: usize) -> Self {
        self.start = offset;
        self
    }

    /// Returns the number of bytes displayed per line for the given width:
    /// each byte needs 3 columns in hexadecimal and 1 column in ASCII.
    fn bytes_per_line(width: u16) -> usize {
        let available = usize::from(width.saturating_sub(Self::ADDRESS_WIDTH)) / 4;
        [16, 8, 4, 2, 1]
            .into_iter()
            .find(|&n| n <= available)
            .unwrap_or(1)
    }

    /// Returns the color of a byte, depending on its kind.
    fn color(byte: u8) -> ratatui::style::Color {
        match byte {
            0 => theme::BORDER,
            b' '..=b'~' => theme::TEXT,
            0xFF => theme::WARNING,
            0x80..=0xFE => theme::TEAL,
            _ => theme::INFO,
        }
    }
}

impl Panel for HexDumpPanel {
    fn title(&self) -> &'static str {
        self.title
    }

    fn height(&self, _: &Stats, _: u16) -> u16 {
        3
    }

    fn is_flexible(&self) -> bool {
        true
    }

    fn update(&mut self, uptime: core::time::Duration) {
        let lines = uptime.as_millis() / Self::LINE_PERIOD.as_millis();
        self.scrolled = usize::try_from(lines).unwrap_or(0);
    }

    fn render(&self, _: &Stats, area: Rect, buf: &mut Buffer) {
        let per_line = Self::bytes_per_line(area.width);
        let lines = self.memory.len().div_ceil(per_line);
        if lines == 0 {
            return;
        }

        let rows = usize::from(area.height);
        let current = (self.start / per_line + self.scrolled) % lines;
        for (row, y) in (area.top()..area.bottom()).enumerate() {
            // The last row displays the current line, and the rows above it
            // the previous lines, wrapping around the region.
            let line = (current + lines * rows - (rows - 1 - row)) % lines;
            let offset = line * per_line;
            let bytes = &self.memory[offset..(offset + per_line).min(self.memory.len())];

            let current = row + 1 == rows;
            let background = if current {
                theme::SURFACE
            } else {
                theme::BACKGROUND
            };
            buf.set_style(
                Rect::new(area.x, y, area.width, 1),
                Style::new().bg(background),
            );

            let address = bytes.as_ptr() as usize;
            let address_style = if current {
                Style::new().fg(theme::ACCENT)
            } else {
                theme::muted()
            };
            // Only display the low 32 bits of the address, which are enough
            // to follow the progression of the dump in a narrow panel.
            #[allow(clippy::cast_possible_truncation)]
            buf.set_string(area.x, y, format!("{:08x}", address as u32), address_style);

            let mut x = area.x + Self::ADDRESS_WIDTH;
            let ascii_x = x + u16::try_from(per_line * 3).unwrap_or(u16::MAX);
            for (i, &byte) in bytes.iter().enumerate() {
                let style = Style::new().fg(Self::color(byte));
                buf.set_string(x, y, format!("{byte:02x}"), style);
                let ch = if byte.is_ascii_graphic() || byte == b' ' {
                    char::from(byte)
                } else {
                    '·'
                };
                let column = ascii_x + u16::try_from(i).unwrap_or(u16::MAX);
                buf.set_string(column, y, ch.encode_utf8(&mut [0; 4]), style);
                x += 3;
            }
        }
    }
}
