use std::collections::VecDeque;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Undo steps kept before the oldest is dropped.
const UNDO_STEPS: usize = 100;
/// Bytes the undo and redo stacks may hold between them.
const UNDO_BYTES: usize = 512 * 1024;

/// One step the composer can return to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    text: String,
    cursor: usize,
}

/// Which run of edits is in progress, so a burst of keystrokes undoes once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Run {
    #[default]
    None,
    Typing,
    Deleting,
}

/// The multi-line prompt at the bottom of the screen.
///
/// The cursor is a character index, not a byte offset, so a prompt with
/// non-ASCII text edits and renders the way the person typed it.
///
/// Undo keeps whole runs: a word typed in one go comes back in one `Ctrl+Z`,
/// and so does a run of backspaces. A paste or a completion is its own step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Composer {
    text: String,
    cursor: usize,
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
    run: Run,
}

impl Composer {
    /// The text as typed.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The caret as a character index into the text.
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Replace the text and place the caret, as one undo step.
    ///
    /// Used when a parked draft is recalled: the previous composer text is one
    /// `Ctrl+Z` away, and the restored caret cannot point past the new text.
    pub fn restore_draft(&mut self, text: &str, cursor: usize) {
        self.record(Run::None);
        self.text = text.to_owned();
        self.cursor = cursor.min(text.chars().count());
    }

    /// Whether there is anything to send.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// How many lines the text occupies.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.text.split('\n').count()
    }

    /// The cursor as a zero-based line and a zero-based column.
    #[must_use]
    pub fn row_col(&self) -> (usize, usize) {
        let mut row = 0;
        let mut column = 0;
        for (index, character) in self.text.chars().enumerate() {
            if index == self.cursor {
                break;
            }
            if character == '\n' {
                row += 1;
                column = 0;
            } else {
                column += 1;
            }
        }
        (row, column)
    }

    /// The cursor as a zero-based line and zero-based terminal cell column.
    ///
    /// Unlike [`Self::row_col`], which counts characters for editing, this
    /// measures what the terminal paints: a combining mark adds no cell, a
    /// wide character adds two, and a joined emoji sequence is one grapheme.
    #[must_use]
    pub fn display_row_col(&self) -> (usize, usize) {
        let mut row = 0;
        let mut seen = 0;
        for line in self.text.split('\n') {
            let chars = line.chars().count();
            if self.cursor <= seen + chars {
                let offset = self.cursor - seen;
                let byte = line
                    .char_indices()
                    .nth(offset)
                    .map_or(line.len(), |(index, _)| index);
                let column = line[..byte]
                    .graphemes(true)
                    .map(UnicodeWidthStr::width)
                    .sum();
                return (row, column);
            }
            seen += chars + 1;
            row += 1;
        }
        (row, 0)
    }

    /// The lines to draw, and the first line of that slice, keeping the cursor
    /// line inside a box of at most `max_rows` rows.
    #[must_use]
    pub fn window(&self, max_rows: usize) -> (Vec<&str>, usize) {
        let lines: Vec<&str> = self.text.split('\n').collect();
        let max_rows = max_rows.max(1);
        if lines.len() <= max_rows {
            return (lines, 0);
        }
        let (row, _) = self.row_col();
        let first = row.saturating_add(1).saturating_sub(max_rows);
        (
            lines[first..(first + max_rows).min(lines.len())].to_vec(),
            first,
        )
    }

    /// Insert one character at the cursor.
    pub fn insert_char(&mut self, character: char) {
        self.record(Run::Typing);
        let at = self.byte_index();
        self.text.insert(at, character);
        self.cursor += 1;
    }

    /// Insert text, newlines included, at the cursor.
    ///
    /// A paste or a completion lands as its own undo step.
    pub fn insert_str(&mut self, text: &str) {
        self.record(Run::None);
        let at = self.byte_index();
        self.text.insert_str(at, text);
        self.cursor += text.chars().count();
    }

    /// Remove one exact run of text, if the draft still holds it.
    ///
    /// The prompt receipt drops an attached reference this way. The match is
    /// exact so an edited reference is refused rather than half-deleted; the
    /// whole removal is one undo step and the caret moves to where the run
    /// began.
    #[must_use]
    pub fn remove(&mut self, text: &str) -> bool {
        let Some(at) = self.text.find(text) else {
            return false;
        };
        self.record(Run::None);
        let start = self.text[..at].chars().count();
        self.text.replace_range(at..at + text.len(), "");
        self.cursor = start.min(self.text.chars().count());
        true
    }

    /// Break the line at the cursor.
    pub fn newline(&mut self) {
        self.record(Run::None);
        let at = self.byte_index();
        self.text.insert(at, '\n');
        self.cursor += 1;
    }

    /// Remove the grapheme before the cursor.
    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.record(Run::Deleting);
        let end = self.byte_index();
        let start = self.text[..end]
            .graphemes(true)
            .next_back()
            .map_or(end, |grapheme| end - grapheme.len());
        self.text.replace_range(start..end, "");
        self.cursor = self.text[..start].chars().count();
    }

    /// Remove the grapheme under the cursor.
    pub fn delete(&mut self) {
        if self.cursor >= self.text.chars().count() {
            return;
        }
        self.record(Run::Deleting);
        let start = self.byte_index();
        let end = self.text[start..]
            .graphemes(true)
            .next()
            .map_or(start, |grapheme| start + grapheme.len());
        self.text.replace_range(start..end, "");
    }

    /// Move one grapheme left.
    pub fn left(&mut self) {
        self.run = Run::None;
        if self.cursor == 0 {
            return;
        }
        let end = self.byte_index();
        let start = self.text[..end]
            .graphemes(true)
            .next_back()
            .map_or(end, |grapheme| end - grapheme.len());
        self.cursor = self.text[..start].chars().count();
    }

    /// Move one grapheme right.
    pub fn right(&mut self) {
        self.run = Run::None;
        if self.cursor >= self.text.chars().count() {
            return;
        }
        let start = self.byte_index();
        let end = self.text[start..]
            .graphemes(true)
            .next()
            .map_or(start, |grapheme| start + grapheme.len());
        self.cursor = self.text[..end].chars().count();
    }

    /// Move to the same column of the previous line, or to the start of the
    /// text from the first line.
    pub fn up(&mut self) {
        self.run = Run::None;
        let (row, column) = self.row_col();
        if row == 0 {
            self.cursor = 0;
            return;
        }
        let start = self.row_start(row - 1);
        let width = self.row_width(row - 1);
        self.cursor = start + column.min(width);
    }

    /// Move to the same column of the next line, or to the end of the text from
    /// the last line.
    pub fn down(&mut self) {
        self.run = Run::None;
        let (row, column) = self.row_col();
        if row + 1 >= self.line_count() {
            self.cursor = self.text.chars().count();
            return;
        }
        let start = self.row_start(row + 1);
        let width = self.row_width(row + 1);
        self.cursor = start + column.min(width);
    }

    /// Move to the start of the current line.
    pub fn home(&mut self) {
        self.run = Run::None;
        let (row, _) = self.row_col();
        self.cursor = self.row_start(row);
    }

    /// Move to the end of the current line.
    pub fn end(&mut self) {
        self.run = Run::None;
        let (row, _) = self.row_col();
        self.cursor = self.row_start(row) + self.row_width(row);
    }

    /// Empty the composer and return what it held.
    ///
    /// The undo stacks go with the text: what was sent is in the history, not
    /// behind `Ctrl+Z`.
    pub fn take(&mut self) -> String {
        self.forget();
        std::mem::take(&mut self.text)
    }

    /// Empty the composer.
    pub fn clear(&mut self) {
        self.forget();
        self.text.clear();
    }

    /// Step back to the state before the last run of edits.
    ///
    /// Returns whether anything changed, so a caller can leave a notice when
    /// there is nothing left to undo.
    pub fn undo(&mut self) -> bool {
        self.run = Run::None;
        let Some(previous) = self.undo.pop_back() else {
            return false;
        };
        self.redo.push(self.snapshot());
        self.restore(previous);
        true
    }

    /// Step forward again after [`Self::undo`].
    pub fn redo(&mut self) -> bool {
        self.run = Run::None;
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.push_undo(self.snapshot());
        self.restore(next);
        true
    }

    /// Whether `Ctrl+Z` has anywhere to go.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Whether redo has anywhere to go.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
        }
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.text = snapshot.text;
        self.cursor = snapshot.cursor.min(self.text.chars().count());
    }

    /// Take a snapshot unless this edit continues the run already open.
    fn record(&mut self, run: Run) {
        if self.run != Run::None && self.run == run {
            return;
        }
        // A new edit invalidates the redo branch, but a redo step itself does
        // not: `Self::redo` pushes through [`Self::push_undo`] directly.
        self.redo.clear();
        self.push_undo(self.snapshot());
        self.run = run;
    }

    fn push_undo(&mut self, snapshot: Snapshot) {
        self.undo.push_back(snapshot);
        while self.undo.len() > UNDO_STEPS {
            self.undo.pop_front();
        }
        while self.undo.len() > 1 && self.bytes() > UNDO_BYTES {
            self.undo.pop_front();
        }
    }

    fn bytes(&self) -> usize {
        self.undo
            .iter()
            .chain(self.redo.iter())
            .map(|snapshot| snapshot.text.len())
            .sum()
    }

    fn forget(&mut self) {
        self.cursor = 0;
        self.undo.clear();
        self.redo.clear();
        self.run = Run::None;
    }

    fn byte_index(&self) -> usize {
        self.text
            .char_indices()
            .nth(self.cursor)
            .map_or(self.text.len(), |(index, _)| index)
    }

    fn row_start(&self, row: usize) -> usize {
        let mut current = 0;
        for (index, character) in self.text.chars().enumerate() {
            if current == row {
                return index;
            }
            if character == '\n' {
                current += 1;
            }
        }
        self.text.chars().count()
    }

    fn row_width(&self, row: usize) -> usize {
        let mut current = 0;
        let mut width = 0;
        for character in self.text.chars() {
            if current == row {
                if character == '\n' {
                    return width;
                }
                width += 1;
            } else if character == '\n' {
                current += 1;
            }
        }
        width
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_appends_and_the_cursor_follows() {
        let mut composer = Composer::default();
        for character in "hello".chars() {
            composer.insert_char(character);
        }
        assert_eq!(composer.text(), "hello");
        assert_eq!(composer.row_col(), (0, 5));
        composer.left();
        composer.left();
        composer.insert_char('!');
        assert_eq!(composer.text(), "hel!lo");
        assert_eq!(composer.row_col(), (0, 4));
        composer.delete();
        assert_eq!(composer.text(), "hel!o");
        composer.right();
        assert_eq!(composer.row_col(), (0, 5), "the end of the text");
    }

    #[test]
    fn backspace_removes_the_character_before_the_cursor() {
        let mut composer = Composer::default();
        composer.insert_str("abc");
        composer.backspace();
        assert_eq!(composer.text(), "ab");
        composer.home();
        composer.backspace();
        assert_eq!(composer.text(), "ab");
        composer.delete();
        assert_eq!(composer.text(), "b");
    }

    #[test]
    fn a_newline_starts_a_second_row() {
        let mut composer = Composer::default();
        composer.insert_str("first");
        composer.newline();
        composer.insert_str("second");
        assert_eq!(composer.line_count(), 2);
        assert_eq!(composer.row_col(), (1, 6));
        composer.up();
        assert_eq!(composer.row_col(), (0, 5));
        composer.end();
        assert_eq!(composer.row_col(), (0, 5));
        composer.home();
        assert_eq!(composer.row_col(), (0, 0));
        composer.down();
        assert_eq!(composer.row_col(), (1, 0));
        composer.end();
        composer.down();
        assert_eq!(composer.row_col(), (1, 6), "the last row is the end");
        composer.up();
        composer.up();
        assert_eq!(composer.row_col(), (0, 0), "the first row is the start");
    }

    #[test]
    fn moving_between_rows_keeps_the_column_when_it_fits() {
        let mut composer = Composer::default();
        composer.insert_str("abcdef\nxy\nlonger line");
        assert_eq!(composer.row_col(), (2, 11));
        composer.up();
        assert_eq!(composer.row_col(), (1, 2), "the row is only two wide");
        composer.up();
        assert_eq!(composer.row_col(), (0, 2));
        composer.left();
        composer.left();
        assert_eq!(composer.row_col(), (0, 0));
    }

    #[test]
    fn the_window_follows_the_cursor_inside_a_small_box() {
        let mut composer = Composer::default();
        composer.insert_str("one\ntwo\nthree");
        let (lines, first) = composer.window(5);
        assert_eq!(lines, vec!["one", "two", "three"]);
        assert_eq!(first, 0);

        let (lines, first) = composer.window(1);
        assert_eq!(lines, vec!["three"]);
        assert_eq!(first, 2);

        composer.up();
        let (lines, first) = composer.window(1);
        assert_eq!(lines, vec!["two"]);
        assert_eq!(first, 1);
    }

    #[test]
    fn non_ascii_text_edits_at_the_cursor() {
        let mut composer = Composer::default();
        composer.insert_str("héllo");
        assert_eq!(composer.row_col(), (0, 5));
        composer.left();
        composer.left();
        composer.insert_char('ô');
        assert_eq!(composer.text(), "hélôlo");
        composer.backspace();
        assert_eq!(composer.text(), "héllo");
        composer.clear();
        assert!(composer.is_empty());
        assert_eq!(composer.row_col(), (0, 0));
    }

    #[test]
    fn pasted_unicode_keeps_graphemes_and_cursor_cells() {
        let mut composer = Composer::default();
        let gujarati = "ગુજરાતી";
        composer.insert_str(gujarati);
        assert_eq!(composer.text(), gujarati);
        let (row, column) = composer.display_row_col();
        assert_eq!(row, 0);
        assert_eq!(column, UnicodeWidthStr::width(gujarati));
        assert!(
            column < gujarati.chars().count(),
            "combining marks add no cells"
        );

        let family = "👨‍👩‍👧‍👦";
        composer.clear();
        composer.insert_str(family);
        assert_eq!(composer.text(), family, "a paste never splits a grapheme");
        assert_eq!(composer.display_row_col(), (0, 2));
        composer.left();
        assert_eq!(composer.cursor(), 0, "one arrow crosses the whole emoji");
        composer.right();
        assert_eq!(composer.cursor(), family.chars().count());
        composer.backspace();
        assert_eq!(composer.text(), "", "one backspace removes the whole emoji");

        let combining = "cafe\u{301}";
        composer.insert_str(combining);
        assert_eq!(composer.display_row_col(), (0, 4));
        composer.backspace();
        assert_eq!(composer.text(), "caf", "the accent goes with its base");
    }

    #[test]
    fn take_returns_the_text_and_resets() {
        let mut composer = Composer::default();
        composer.insert_str("send me");
        assert_eq!(composer.take(), "send me");
        assert!(composer.is_empty());
        assert_eq!(composer.take(), "");
    }

    #[test]
    fn a_typing_run_undoes_in_one_step_and_redoes_whole() {
        let mut composer = Composer::default();
        composer.insert_str("fix the ");
        for character in "auth".chars() {
            composer.insert_char(character);
        }
        assert!(composer.undo());
        assert_eq!(composer.text(), "fix the ");
        assert!(composer.undo());
        assert_eq!(composer.text(), "");
        assert!(!composer.undo(), "nothing is left behind the first edit");
        assert!(composer.redo());
        assert_eq!(composer.text(), "fix the ");
        assert!(composer.redo());
        assert_eq!(composer.text(), "fix the auth");
        assert_eq!(composer.row_col(), (0, 12));
    }

    #[test]
    fn a_paste_is_its_own_step_and_a_later_run_undoes_separately() {
        let mut composer = Composer::default();
        composer.insert_str("one\ntwo");
        composer.insert_char('!');
        assert!(composer.undo());
        assert_eq!(composer.text(), "one\ntwo");
        assert!(composer.undo());
        assert_eq!(composer.text(), "");
    }

    #[test]
    fn backspaces_undo_as_one_run() {
        let mut composer = Composer::default();
        composer.insert_str("abc");
        composer.backspace();
        composer.backspace();
        composer.backspace();
        assert_eq!(composer.text(), "");
        assert!(composer.undo());
        assert_eq!(composer.text(), "abc");
    }

    #[test]
    fn a_cursor_move_breaks_the_typing_run() {
        let mut composer = Composer::default();
        composer.insert_str("ab");
        composer.left();
        composer.insert_char('X');
        assert_eq!(composer.text(), "aXb");
        assert!(composer.undo());
        assert_eq!(composer.text(), "ab");
        assert_eq!(composer.row_col(), (0, 1), "the cursor returns with it");
    }

    #[test]
    fn undo_restores_non_ascii_text_and_its_cursor() {
        let mut composer = Composer::default();
        composer.insert_str("héllo");
        composer.left();
        composer.insert_str("ô");
        assert_eq!(composer.text(), "héllôo");
        assert!(composer.undo());
        assert_eq!(composer.text(), "héllo");
        assert_eq!(composer.row_col(), (0, 4));
    }

    #[test]
    fn the_undo_stack_is_bounded_and_costs_no_more_than_its_budget() {
        let mut composer = Composer::default();
        for index in 0..250 {
            composer.insert_str(&index.to_string());
        }
        let mut steps = 0;
        while composer.undo() {
            steps += 1;
            assert!(steps <= UNDO_STEPS, "the stack kept more than its cap");
        }
        assert!(steps > 0);
        assert!(composer.text().len() < 1000, "old text falls off the front");
    }

    #[test]
    fn sending_or_clearing_drops_what_undo_could_bring_back() {
        let mut composer = Composer::default();
        composer.insert_str("sent");
        composer.take();
        assert!(!composer.undo());
        composer.insert_str("dropped");
        composer.clear();
        assert!(!composer.undo());
        assert!(composer.is_empty());
    }
}
