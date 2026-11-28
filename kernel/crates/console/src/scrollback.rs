//! The output of the console: a bounded list of lines that commands write
//! into, and that the user can scroll back through.
use core::fmt;

use alloc::{collections::VecDeque, vec::Vec};
use ratatui::style::Color;

use crate::theme;

/// A character written to the scrollback, with its color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StyledChar {
    pub ch: char,
    pub fg: Color,
    pub bold: bool,
}

/// The lines written to the console. Lines longer than the width of the
/// console are wrapped when they are written, so each line can be displayed
/// on exactly one row.
#[derive(Debug, Clone)]
pub struct Scrollback {
    /// The lines, from the oldest to the newest. The last line is the one
    /// currently being written: it is never displayed if it is empty.
    lines: VecDeque<Vec<StyledChar>>,

    /// The maximum number of characters of a line: longer lines are wrapped.
    width: usize,

    /// The maximum number of lines kept: the oldest lines are forgotten when
    /// new lines are written.
    capacity: usize,

    /// The style of the text written.
    fg: Color,
    bold: bool,
}

impl Scrollback {
    /// Creates an empty scrollback of the given width, that keeps at most
    /// `capacity` lines.
    #[must_use]
    pub fn new(width: u16, capacity: usize) -> Self {
        let mut lines = VecDeque::with_capacity(capacity + 1);
        lines.push_back(Vec::new());
        Self {
            lines,
            width: usize::from(width.max(1)),
            capacity: capacity.max(1),
            fg: theme::TEXT,
            bold: false,
        }
    }

    /// Returns the number of lines that can be displayed.
    #[must_use]
    pub fn len(&self) -> usize {
        if self.lines.back().is_some_and(Vec::is_empty) {
            self.lines.len() - 1
        } else {
            self.lines.len()
        }
    }

    /// Returns true if there is no line to display.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the line at the given index, 0 being the oldest line.
    #[must_use]
    pub fn line(&self, index: usize) -> Option<&[StyledChar]> {
        if index < self.len() {
            self.lines.get(index).map(Vec::as_slice)
        } else {
            None
        }
    }

    /// Removes all the lines.
    pub fn clear(&mut self) {
        self.lines.clear();
        self.lines.push_back(Vec::new());
    }

    /// Changes the color of the text written after this call.
    pub fn set_color(&mut self, fg: Color) {
        self.fg = fg;
    }

    /// Restores the default style of the text.
    pub fn reset_style(&mut self) {
        self.fg = theme::TEXT;
        self.bold = false;
    }

    /// Writes the formatted arguments with the given color, then restores the
    /// previous color.
    pub fn write_colored(&mut self, fg: Color, args: fmt::Arguments<'_>) {
        let previous = self.fg;
        self.fg = fg;
        _ = fmt::Write::write_fmt(self, args);
        self.fg = previous;
    }

    /// Writes the formatted arguments in bold with the given color, then
    /// restores the previous style.
    pub fn write_bold(&mut self, fg: Color, args: fmt::Arguments<'_>) {
        let previous = self.bold;
        self.bold = true;
        self.write_colored(fg, args);
        self.bold = previous;
    }

    /// Ends the current line, unless it is already empty.
    pub fn finish_line(&mut self) {
        if self.lines.back().is_some_and(|line| !line.is_empty()) {
            self.new_line();
        }
    }

    /// Writes a single character. Line feeds start a new line, tabulations
    /// are expanded to the next multiple of 8 columns, and other control
    /// characters are ignored.
    pub fn put_char(&mut self, ch: char) {
        match ch {
            '\n' => self.new_line(),
            '\t' => {
                let column = self.current().len();
                for _ in column..(column / 8 + 1) * 8 {
                    self.push(' ');
                }
            }
            ch if ch.is_control() => {}
            ch => self.push(ch),
        }
    }

    /// Appends a printable character to the current line with the current
    /// style, starting a new line if the current one is full.
    fn push(&mut self, ch: char) {
        if self.current().len() >= self.width {
            self.new_line();
        }
        // The current line is only displayed once it is not empty: forget the
        // oldest line if the current one would exceed the capacity.
        if self.current().is_empty() && self.lines.len() > self.capacity {
            self.lines.pop_front();
        }
        let styled = StyledChar {
            ch,
            fg: self.fg,
            bold: self.bold,
        };
        self.current().push(styled);
    }

    fn current(&mut self) -> &mut Vec<StyledChar> {
        // There is always at least one line in the scrollback.
        self.lines.back_mut().expect("Scrollback without lines")
    }

    /// Starts a new line, forgetting the oldest line if the scrollback is
    /// full.
    fn new_line(&mut self) {
        if self.lines.len() > self.capacity {
            self.lines.pop_front();
        }
        self.lines.push_back(Vec::new());
    }
}

impl fmt::Write for Scrollback {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        s.chars().for_each(|ch| self.put_char(ch));
        Ok(())
    }
}

/// Tests of [`Scrollback`], the bounded output of the console.
///
/// Expected behaviors, from the documentation of the type: lines longer than
/// the width are wrapped, at most `capacity` lines are kept (the oldest ones
/// are forgotten), a tabulation moves to the next multiple of 8 columns, line
/// feeds start a new line and other control characters are ignored.
#[cfg(test)]
mod tests {
    use ratatui::style::Color;

    use super::Scrollback;

    fn text(scrollback: &Scrollback) -> Vec<String> {
        (0..scrollback.len())
            .map(|i| scrollback.line(i).unwrap().iter().map(|c| c.ch).collect())
            .collect()
    }

    fn write(scrollback: &mut Scrollback, s: &str) {
        use core::fmt::Write;
        scrollback.write_str(s).unwrap();
    }

    #[test]
    fn new_scrollback_is_empty() {
        let scrollback = Scrollback::new(80, 10);
        assert!(scrollback.is_empty());
        assert_eq!(scrollback.len(), 0);
        assert!(scrollback.line(0).is_none());
    }

    #[test]
    fn lines_are_split_on_line_feeds() {
        let mut scrollback = Scrollback::new(80, 10);
        write(&mut scrollback, "hello\nworld\n");
        assert_eq!(text(&scrollback), ["hello", "world"]);
        write(&mut scrollback, "again");
        assert_eq!(text(&scrollback), ["hello", "world", "again"]);
    }

    #[test]
    fn empty_lines_are_kept() {
        let mut scrollback = Scrollback::new(80, 10);
        write(&mut scrollback, "a\n\nb");
        assert_eq!(text(&scrollback), ["a", "", "b"]);
    }

    #[test]
    fn long_lines_are_wrapped_at_the_width() {
        let mut scrollback = Scrollback::new(4, 10);
        write(&mut scrollback, "abcdefghij");
        assert_eq!(text(&scrollback), ["abcd", "efgh", "ij"]);
        assert!((0..scrollback.len()).all(|i| scrollback.line(i).unwrap().len() <= 4));
    }

    #[test]
    fn line_of_exactly_the_width_does_not_add_an_empty_line() {
        let mut scrollback = Scrollback::new(4, 10);
        write(&mut scrollback, "abcd\nef");
        assert_eq!(text(&scrollback), ["abcd", "ef"]);
    }

    #[test]
    fn at_most_capacity_lines_are_kept() {
        for (input, expected) in [
            ("1\n2\n3\n4\n", vec!["3", "4"]),
            ("1\n2\n3\n4", vec!["3", "4"]),
            ("1\n2\n3", vec!["2", "3"]),
        ] {
            let mut scrollback = Scrollback::new(80, 2);
            write(&mut scrollback, input);
            assert_eq!(text(&scrollback), expected, "After writing {input:?}");
            assert!(scrollback.len() <= 2);
        }
    }

    #[test]
    fn wrapped_lines_count_in_the_capacity() {
        let mut scrollback = Scrollback::new(2, 3);
        write(&mut scrollback, "abcdefgh\n");
        assert_eq!(text(&scrollback), ["cd", "ef", "gh"]);
    }

    #[test]
    fn tabulations_move_to_the_next_multiple_of_eight() {
        let mut scrollback = Scrollback::new(80, 10);
        write(&mut scrollback, "\tx\nabc\tx\nabcdefgh\tx");
        assert_eq!(
            text(&scrollback),
            [
                format!("{}x", " ".repeat(8)),
                format!("abc{}x", " ".repeat(5)),
                format!("abcdefgh{}x", " ".repeat(8)),
            ]
        );
    }

    #[test]
    fn control_characters_are_ignored() {
        let mut scrollback = Scrollback::new(80, 10);
        write(&mut scrollback, "a\u{7}b\rc\u{1B}d\u{0}");
        assert_eq!(text(&scrollback), ["abcd"]);
    }

    #[test]
    fn finish_line_ends_only_a_non_empty_line() {
        let mut scrollback = Scrollback::new(80, 10);
        scrollback.finish_line();
        assert!(scrollback.is_empty());
        write(&mut scrollback, "a");
        scrollback.finish_line();
        scrollback.finish_line();
        write(&mut scrollback, "b");
        assert_eq!(text(&scrollback), ["a", "b"]);
    }

    #[test]
    fn clear_removes_all_the_lines() {
        let mut scrollback = Scrollback::new(80, 10);
        write(&mut scrollback, "a\nb\nc");
        scrollback.clear();
        assert!(scrollback.is_empty());
        write(&mut scrollback, "d");
        assert_eq!(text(&scrollback), ["d"]);
    }

    #[test]
    fn characters_keep_the_style_they_were_written_with() {
        let mut scrollback = Scrollback::new(80, 10);
        write(&mut scrollback, "a");
        scrollback.set_color(Color::Red);
        write(&mut scrollback, "b");
        scrollback.write_bold(Color::Green, format_args!("c"));
        write(&mut scrollback, "d");
        scrollback.reset_style();
        write(&mut scrollback, "e");

        let line = scrollback.line(0).unwrap();
        assert_eq!(line[1].fg, Color::Red);
        assert!(!line[1].bold);
        assert_eq!(line[2].fg, Color::Green);
        assert!(line[2].bold);
        assert_eq!(
            line[3].fg,
            Color::Red,
            "write_bold did not restore the color"
        );
        assert!(!line[3].bold, "write_bold did not restore the weight");
        assert_eq!(
            line[4].fg, line[0].fg,
            "reset_style did not restore the default color"
        );
    }

    #[test]
    fn degenerate_sizes_are_usable() {
        let mut scrollback = Scrollback::new(0, 0);
        write(&mut scrollback, "abc");
        assert!(!scrollback.is_empty());
        assert!((0..scrollback.len()).all(|i| !scrollback.line(i).unwrap().is_empty()));
    }
}
