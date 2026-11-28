//! Line editing and command history.
use alloc::{collections::VecDeque, string::String, vec::Vec};

/// The list of the last command lines executed, from the oldest to the newest.
#[derive(Debug, Clone)]
pub struct History {
    /// The lines, from the oldest to the newest.
    entries: VecDeque<String>,
    capacity: usize,
}

impl History {
    /// Creates an empty history that keeps at most `capacity` lines.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    /// Adds a line at the end of the history. Blank lines and lines identical
    /// to the last one are ignored, and the oldest line is forgotten when the
    /// history is full.
    pub fn push(&mut self, line: &str) {
        let line = line.trim();
        if self.capacity == 0
            || line.is_empty()
            || self.entries.back().is_some_and(|last| last == line)
        {
            return;
        }
        if self.entries.len() == self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(String::from(line));
    }

    /// Returns the number of lines in the history.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns true if the history is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the line at the given index, 0 being the oldest line.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(String::as_str)
    }

    /// Returns an iterator over the lines, from the oldest to the newest.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &str> + ExactSizeIterator {
        self.entries.iter().map(String::as_str)
    }

    /// Forgets all the lines.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// A single line editor, with a cursor and the ability to browse the history.
#[derive(Debug, Clone)]
pub struct LineEditor {
    /// The characters of the line. Characters are stored individually (and
    /// not in a `String`) so that the cursor can be moved and characters can
    /// be inserted or removed by index.
    chars: Vec<char>,

    /// The position of the cursor, in characters: the next character typed
    /// is inserted at this position.
    cursor: usize,
    max_len: usize,

    /// The index of the history line being edited, if the user is browsing
    /// the history.
    browsing: Option<usize>,

    /// The line that was being typed before starting to browse the history,
    /// restored when going past the newest line of the history.
    draft: Vec<char>,
}

impl LineEditor {
    /// Creates an empty line editor that accepts lines of at most `max_len`
    /// characters.
    #[must_use]
    pub fn new(max_len: usize) -> Self {
        Self {
            chars: Vec::with_capacity(max_len),
            cursor: 0,
            max_len,
            browsing: None,
            draft: Vec::new(),
        }
    }

    /// Returns the characters of the line.
    #[must_use]
    pub fn chars(&self) -> &[char] {
        &self.chars
    }

    /// Returns the position of the cursor, in characters.
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns the line as a string.
    #[must_use]
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    /// Returns true if the cursor is at the end of the line.
    #[must_use]
    pub fn at_end(&self) -> bool {
        self.cursor == self.chars.len()
    }

    /// Inserts a character at the cursor position. Returns false if the line
    /// is full.
    pub fn insert(&mut self, ch: char) -> bool {
        if self.chars.len() >= self.max_len {
            return false;
        }
        self.chars.insert(self.cursor, ch);
        self.cursor += 1;
        true
    }

    /// Inserts a string at the cursor position, stopping if the line is full.
    pub fn insert_str(&mut self, text: &str) {
        for ch in text.chars() {
            if !self.insert(ch) {
                break;
            }
        }
    }

    /// Removes the character before the cursor.
    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            self.chars.remove(self.cursor);
        }
    }

    /// Removes the character under the cursor.
    pub fn delete(&mut self) {
        if self.cursor < self.chars.len() {
            self.chars.remove(self.cursor);
        }
    }

    /// Moves the cursor one character to the left.
    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    /// Moves the cursor one character to the right.
    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.chars.len());
    }

    /// Moves the cursor to the beginning of the line.
    pub fn home(&mut self) {
        self.cursor = 0;
    }

    /// Moves the cursor to the end of the line.
    pub fn end(&mut self) {
        self.cursor = self.chars.len();
    }

    /// Clears the line.
    pub fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
        self.browsing = None;
    }

    /// Returns the line and clears the editor.
    pub fn take(&mut self) -> String {
        let line = self.text();
        self.clear();
        line
    }

    /// Replaces the line with the previous line of the history.
    pub fn history_previous(&mut self, history: &History) {
        let index = match self.browsing {
            None if history.is_empty() => return,
            None => {
                self.draft.clone_from(&self.chars);
                history.len() - 1
            }
            Some(0) => return,
            Some(index) => index - 1,
        };
        self.browsing = Some(index);
        self.replace(history.get(index).unwrap_or_default().chars());
    }

    /// Replaces the line with the next line of the history, or with the line
    /// that was being typed when going past the newest line.
    pub fn history_next(&mut self, history: &History) {
        let Some(index) = self.browsing else {
            return;
        };
        if index + 1 < history.len() {
            self.browsing = Some(index + 1);
            self.replace(history.get(index + 1).unwrap_or_default().chars());
        } else {
            self.browsing = None;
            let draft = core::mem::take(&mut self.draft);
            self.replace(draft.into_iter());
        }
    }

    /// Replaces the whole line with the given characters, truncated to the
    /// maximum length of the line, and moves the cursor to the end of the line.
    fn replace(&mut self, chars: impl Iterator<Item = char>) {
        self.chars.clear();
        self.chars.extend(chars.take(self.max_len));
        self.cursor = self.chars.len();
    }
}

/// Tests of the command history and the line editor.
///
/// Expected behaviors: like the history of a shell, blank lines and repeated
/// commands are not recorded and at most `capacity` lines are kept; the line
/// editor inserts and deletes at the cursor, never exceeds its maximum length,
/// and browsing the history up then down restores the line being typed.
#[cfg(test)]
mod tests {
    use super::{History, LineEditor};

    fn history(lines: &[&str], capacity: usize) -> History {
        let mut history = History::new(capacity);
        for line in lines {
            history.push(line);
        }
        history
    }

    fn entries(history: &History) -> Vec<&str> {
        history.iter().collect()
    }

    fn editor(text: &str) -> LineEditor {
        let mut editor = LineEditor::new(16);
        editor.insert_str(text);
        editor
    }

    #[test]
    fn history_keeps_lines_in_order() {
        let history = history(&["a", "b", "c"], 10);
        assert_eq!(entries(&history), ["a", "b", "c"]);
        assert_eq!(history.len(), 3);
        assert_eq!(history.get(0), Some("a"));
        assert_eq!(history.get(3), None);
    }

    #[test]
    fn history_ignores_blank_lines_and_trims_lines() {
        let history = history(&["", "   ", "  ls  ", "\t"], 10);
        assert_eq!(entries(&history), ["ls"]);
    }

    #[test]
    fn history_ignores_consecutive_duplicates_only() {
        let history = history(&["ls", "ls", " ls", "cd", "ls"], 10);
        assert_eq!(entries(&history), ["ls", "cd", "ls"]);
    }

    #[test]
    fn history_forgets_the_oldest_lines() {
        let history = history(&["1", "2", "3", "4"], 2);
        assert_eq!(entries(&history), ["3", "4"]);
    }

    #[test]
    fn history_never_exceeds_its_capacity() {
        for capacity in 0..4 {
            let history = history(&["1", "2", "3", "4", "5"], capacity);
            assert!(
                history.len() <= capacity,
                "{} lines kept with a capacity of {capacity}",
                history.len()
            );
        }
    }

    #[test]
    fn clearing_the_history() {
        let mut history = history(&["a"], 10);
        history.clear();
        assert!(history.is_empty());
    }

    #[test]
    fn characters_are_inserted_at_the_cursor() {
        let mut editor = editor("ac");
        assert_eq!(editor.cursor(), 2);
        assert!(editor.at_end());
        editor.left();
        assert!(editor.insert('b'));
        assert_eq!(editor.text(), "abc");
        assert_eq!(editor.cursor(), 2);
        editor.home();
        editor.insert_str(">>");
        assert_eq!(editor.text(), ">>abc");
    }

    #[test]
    fn line_never_exceeds_the_maximum_length() {
        let mut editor = LineEditor::new(3);
        editor.insert_str("abcdef");
        assert_eq!(editor.text(), "abc");
        assert!(!editor.insert('x'));
        assert_eq!(editor.chars().len(), 3);
    }

    #[test]
    fn backspace_and_delete() {
        let mut editor = editor("abcd");
        editor.backspace();
        assert_eq!(editor.text(), "abc");
        editor.home();
        editor.backspace();
        assert_eq!(
            editor.text(),
            "abc",
            "Backspace at the beginning removed a character"
        );
        editor.delete();
        assert_eq!(editor.text(), "bc");
        editor.end();
        editor.delete();
        assert_eq!(editor.text(), "bc", "Delete at the end removed a character");
    }

    #[test]
    fn cursor_stays_inside_the_line() {
        let mut editor = editor("ab");
        editor.right();
        assert_eq!(editor.cursor(), 2);
        editor.left();
        editor.left();
        editor.left();
        assert_eq!(editor.cursor(), 0);
        editor.end();
        assert_eq!(editor.cursor(), 2);
    }

    #[test]
    fn unicode_characters_are_single_positions() {
        let mut editor = editor("é€✓");
        assert_eq!(editor.cursor(), 3);
        editor.backspace();
        assert_eq!(editor.text(), "é€");
    }

    #[test]
    fn take_returns_the_line_and_clears_the_editor() {
        let mut editor = editor("ls -l");
        assert_eq!(editor.take(), "ls -l");
        assert_eq!(editor.text(), "");
        assert_eq!(editor.cursor(), 0);
    }

    #[test]
    fn browsing_the_history() {
        let history = history(&["first", "second"], 10);
        let mut editor = editor("draft");
        editor.history_previous(&history);
        assert_eq!(editor.text(), "second");
        assert!(editor.at_end());
        editor.history_previous(&history);
        assert_eq!(editor.text(), "first");
        editor.history_previous(&history);
        assert_eq!(editor.text(), "first", "Went past the oldest line");
        editor.history_next(&history);
        assert_eq!(editor.text(), "second");
        editor.history_next(&history);
        assert_eq!(
            editor.text(),
            "draft",
            "The line being typed was not restored"
        );
        editor.history_next(&history);
        assert_eq!(editor.text(), "draft");
    }

    #[test]
    fn browsing_an_empty_history_keeps_the_line() {
        let history = History::new(10);
        let mut editor = editor("draft");
        editor.history_previous(&history);
        editor.history_next(&history);
        assert_eq!(editor.text(), "draft");
    }

    #[test]
    fn history_lines_are_truncated_to_the_maximum_length() {
        let history = history(&["a very long command line"], 10);
        let mut editor = LineEditor::new(6);
        editor.history_previous(&history);
        assert_eq!(editor.text(), "a very");
    }
}
