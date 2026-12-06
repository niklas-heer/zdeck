//! Grapheme-aware multiline command editor with kill ring and deterministic undo/redo.
//!
//! The editor is a pure state machine over a UTF-8 buffer and a byte cursor.
//! Every operation keeps the cursor on an extended grapheme cluster boundary,
//! groups undo steps by edit kind (never by wall-clock time), and feeds
//! Emacs-style kills into a bounded kill ring.

pub mod grapheme;
mod kill_ring;
mod undo;

use crate::proto::ByteSpan;
use grapheme::{
    Class, ceil_boundary, classify, display_width, floor_boundary, is_segment_separator, is_space,
    line_end, line_start, next_boundary, offset_for_column, prev_boundary, skip_back, skip_forward,
};
use kill_ring::{KillDirection, KillRing};
use undo::{Snapshot, UndoHistory};

pub use kill_ring::KILL_RING_CAPACITY;
pub use undo::UNDO_CAPACITY;

/// The previous command, used for undo grouping, kill merging, yank-pop, and goal columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum LastCommand {
    /// Any command that breaks grouping and chaining.
    #[default]
    Other,
    /// A typed character; `whitespace` records its class.
    Typing { whitespace: bool },
    /// A single-grapheme backward deletion.
    DeleteBackward,
    /// A single-grapheme forward deletion.
    DeleteForward,
    /// A kill that stored text in the kill ring.
    Kill,
    /// A yank of kill-ring entry `index` that inserted `start..end`.
    Yank {
        start: usize,
        end: usize,
        index: usize,
    },
    /// A vertical move that remembers its preferred display column.
    Vertical { goal: usize },
}

/// Kind of buffer edit, deciding whether it extends the current undo group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Typing { whitespace: bool },
    DeleteBackward,
    DeleteForward,
    Kill,
    Standalone,
}

impl EditKind {
    /// Returns whether this edit joins the undo group opened by `last`.
    ///
    /// Typing groups break when a word starts after whitespace, so undo removes
    /// one word (with its trailing whitespace) at a time.
    const fn merges_with(self, last: LastCommand) -> bool {
        match (self, last) {
            (
                Self::Typing { whitespace },
                LastCommand::Typing {
                    whitespace: previous,
                },
            ) => !previous || whitespace,
            (Self::DeleteBackward, LastCommand::DeleteBackward)
            | (Self::DeleteForward, LastCommand::DeleteForward)
            | (Self::Kill, LastCommand::Kill) => true,
            _ => false,
        }
    }
}

/// Pure inline editor buffer state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Editor {
    buffer: String,
    cursor: usize,
    kill_ring: KillRing,
    history: UndoHistory,
    last: LastCommand,
}

impl Editor {
    /// Creates an empty editor.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the full UTF-8 buffer contents.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.buffer
    }

    /// Returns the current cursor byte offset (always on a grapheme boundary).
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    // ----------------------------------------------------------------------
    // Insertion and replacement
    // ----------------------------------------------------------------------

    /// Inserts a character at the cursor as part of a typing undo group.
    ///
    /// A newline is inserted as its own undo group, like [`Self::insert_newline`].
    pub fn insert_char(&mut self, ch: char) {
        if ch == '\n' {
            self.insert_newline();
            return;
        }
        let whitespace = ch.is_whitespace();
        let mut encoded = [0_u8; 4];
        let text = ch.encode_utf8(&mut encoded);
        if self
            .splice(
                self.cursor,
                self.cursor,
                text,
                EditKind::Typing { whitespace },
            )
            .is_some()
        {
            self.last = LastCommand::Typing { whitespace };
        }
    }

    /// Inserts arbitrary UTF-8 text literally at the cursor as one undo group.
    pub fn insert_str(&mut self, text: &str) {
        self.splice(self.cursor, self.cursor, text, EditKind::Standalone);
        self.last = LastCommand::Other;
    }

    /// Inserts a literal newline at the cursor as one undo group.
    pub fn insert_newline(&mut self) {
        self.splice(self.cursor, self.cursor, "\n", EditKind::Standalone);
        self.last = LastCommand::Other;
    }

    /// Replaces the checked byte span with `replacement` and moves the cursor to its end.
    ///
    /// Returns `false` without changing anything when the span is reversed, out
    /// of range, or not on UTF-8 character boundaries. The cursor is snapped
    /// forward to the next grapheme boundary when the replacement joins a cluster.
    pub fn replace_span(&mut self, span: ByteSpan, replacement: &str) -> bool {
        let Some(current) = self.buffer.get(span.start..span.end) else {
            return false;
        };
        if current == replacement {
            let end = span.start.saturating_add(replacement.len());
            self.cursor = ceil_boundary(&self.buffer, end);
        } else {
            self.splice(span.start, span.end, replacement, EditKind::Standalone);
        }
        self.last = LastCommand::Other;
        true
    }

    /// Replaces the entire buffer as one undo group and places the cursor at the end.
    pub fn set_text(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.splice(0, self.buffer.len(), &text, EditKind::Standalone);
        self.cursor = self.buffer.len();
        self.last = LastCommand::Other;
    }

    /// Clears the buffer as one undo group and resets the cursor.
    pub fn clear(&mut self) {
        self.splice(0, self.buffer.len(), "", EditKind::Standalone);
        self.cursor = 0;
        self.last = LastCommand::Other;
    }

    /// Clears the buffer and the undo history for a fresh prompt, keeping the kill ring.
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.cursor = 0;
        self.history.clear();
        self.last = LastCommand::Other;
    }

    // ----------------------------------------------------------------------
    // Cursor movement
    // ----------------------------------------------------------------------

    /// Moves the cursor to the grapheme boundary at or before `offset`.
    ///
    /// Offsets past the end clamp to the end. Returns whether the cursor moved.
    pub fn set_cursor(&mut self, offset: usize) -> bool {
        let target = floor_boundary(&self.buffer, offset.min(self.buffer.len()));
        self.move_to(target)
    }

    /// Moves the cursor one grapheme left. Returns whether it moved.
    pub fn move_left(&mut self) -> bool {
        self.move_to(prev_boundary(&self.buffer, self.cursor))
    }

    /// Moves the cursor one grapheme right. Returns whether it moved.
    pub fn move_right(&mut self) -> bool {
        self.move_to(next_boundary(&self.buffer, self.cursor))
    }

    /// Moves the cursor to the start of the previous word. Returns whether it moved.
    pub fn move_word_left(&mut self) -> bool {
        let gap = skip_back(&self.buffer, self.cursor, |g| classify(g) != Class::Word);
        let start = skip_back(&self.buffer, gap, |g| classify(g) == Class::Word);
        self.move_to(start)
    }

    /// Moves the cursor to the end of the next word. Returns whether it moved.
    pub fn move_word_right(&mut self) -> bool {
        let gap = skip_forward(&self.buffer, self.cursor, |g| classify(g) != Class::Word);
        let end = skip_forward(&self.buffer, gap, |g| classify(g) == Class::Word);
        self.move_to(end)
    }

    /// Moves the cursor to the start of the current line. Returns whether it moved.
    pub fn move_line_start(&mut self) -> bool {
        self.move_to(line_start(&self.buffer, self.cursor))
    }

    /// Moves the cursor to the end of the current line. Returns whether it moved.
    pub fn move_line_end(&mut self) -> bool {
        self.move_to(line_end(&self.buffer, self.cursor))
    }

    /// Moves the cursor to the previous line, keeping the preferred display column.
    ///
    /// Returns `false` without moving on the first line so the caller can fall
    /// through to history navigation.
    pub fn move_up(&mut self) -> bool {
        let start = line_start(&self.buffer, self.cursor);
        if start == 0 {
            self.last = LastCommand::Other;
            return false;
        }
        let goal = self.goal_column();
        let previous_end = floor_boundary(&self.buffer, start.saturating_sub(1));
        let previous_start = line_start(&self.buffer, previous_end);
        self.cursor = offset_for_column(&self.buffer, previous_start, previous_end, goal);
        self.last = LastCommand::Vertical { goal };
        true
    }

    /// Moves the cursor to the next line, keeping the preferred display column.
    ///
    /// Returns `false` without moving on the last line so the caller can fall
    /// through to history navigation.
    pub fn move_down(&mut self) -> bool {
        let end = line_end(&self.buffer, self.cursor);
        if end >= self.buffer.len() {
            self.last = LastCommand::Other;
            return false;
        }
        let goal = self.goal_column();
        let next_start = next_boundary(&self.buffer, end);
        let next_end = line_end(&self.buffer, next_start);
        self.cursor = offset_for_column(&self.buffer, next_start, next_end, goal);
        self.last = LastCommand::Vertical { goal };
        true
    }

    // ----------------------------------------------------------------------
    // Deletion
    // ----------------------------------------------------------------------

    /// Deletes the grapheme before the cursor. Returns whether text changed.
    pub fn delete_backward(&mut self) -> bool {
        let start = prev_boundary(&self.buffer, self.cursor);
        self.delete_range(start, self.cursor, EditKind::DeleteBackward)
    }

    /// Deletes the grapheme at the cursor. Returns whether text changed.
    pub fn delete_forward(&mut self) -> bool {
        let end = next_boundary(&self.buffer, self.cursor);
        self.delete_range(self.cursor, end, EditKind::DeleteForward)
    }

    /// Kills back to the previous whitespace (Ctrl+W, shell word rubout).
    ///
    /// Skips whitespace before the cursor, then removes the preceding run of
    /// non-whitespace graphemes into the kill ring. Returns whether text changed.
    pub fn delete_word_backward(&mut self) -> bool {
        let gap = skip_back(&self.buffer, self.cursor, is_space);
        let start = skip_back(&self.buffer, gap, |g| !is_space(g));
        self.kill_range(start, self.cursor, KillDirection::Backward)
    }

    /// Kills back one path or word segment (Alt+Backspace).
    ///
    /// Skips separators (whitespace, `/`, and shell punctuation) before the
    /// cursor, then removes the preceding segment into the kill ring. Returns
    /// whether text changed.
    pub fn delete_path_segment_backward(&mut self) -> bool {
        let gap = skip_back(&self.buffer, self.cursor, is_segment_separator);
        let start = skip_back(&self.buffer, gap, |g| !is_segment_separator(g));
        self.kill_range(start, self.cursor, KillDirection::Backward)
    }

    // ----------------------------------------------------------------------
    // Kill ring
    // ----------------------------------------------------------------------

    /// Kills from the cursor to the end of the line (Ctrl+K).
    ///
    /// At the end of a line that is followed by another, kills the line break
    /// instead, joining the lines. Consecutive kills merge into one kill-ring
    /// entry. Returns whether text changed.
    pub fn kill_to_end(&mut self) -> bool {
        let end = line_end(&self.buffer, self.cursor);
        let end = if end == self.cursor {
            next_boundary(&self.buffer, self.cursor)
        } else {
            end
        };
        self.kill_range(self.cursor, end, KillDirection::Forward)
    }

    /// Kills from the start of the line to the cursor (Ctrl+U).
    ///
    /// At the start of a line that follows another, kills the preceding line
    /// break instead. Consecutive kills merge into one kill-ring entry. Returns
    /// whether text changed.
    pub fn kill_to_start(&mut self) -> bool {
        let start = line_start(&self.buffer, self.cursor);
        let start = if start == self.cursor {
            prev_boundary(&self.buffer, self.cursor)
        } else {
            start
        };
        self.kill_range(start, self.cursor, KillDirection::Backward)
    }

    /// Inserts the newest kill-ring entry at the cursor (Ctrl+Y). Returns whether text changed.
    pub fn yank(&mut self) -> bool {
        let Some(text) = self.kill_ring.get(0).map(str::to_owned) else {
            self.last = LastCommand::Other;
            return false;
        };
        let start = self.cursor;
        self.splice(start, start, &text, EditKind::Standalone);
        self.last = LastCommand::Yank {
            start,
            end: start.saturating_add(text.len()),
            index: 0,
        };
        true
    }

    /// Replaces the just-yanked text with the next older kill-ring entry (Alt+Y).
    ///
    /// Only acts immediately after [`Self::yank`] or another `yank_pop`; it
    /// wraps around to the newest entry after the oldest. Returns whether the
    /// yank was cycled.
    pub fn yank_pop(&mut self) -> bool {
        let LastCommand::Yank { start, end, index } = self.last else {
            self.last = LastCommand::Other;
            return false;
        };
        let next = self.kill_ring.next_index(index);
        let Some(text) = self.kill_ring.get(next).map(str::to_owned) else {
            self.last = LastCommand::Other;
            return false;
        };
        self.splice(start, end, &text, EditKind::Standalone);
        self.last = LastCommand::Yank {
            start,
            end: start.saturating_add(text.len()),
            index: next,
        };
        true
    }

    /// Iterates kill-ring entries from newest to oldest.
    pub fn kill_ring(&self) -> impl Iterator<Item = &str> {
        self.kill_ring.iter()
    }

    // ----------------------------------------------------------------------
    // Undo and redo
    // ----------------------------------------------------------------------

    /// Restores the state before the newest undo group. Returns whether anything was undone.
    pub fn undo(&mut self) -> bool {
        self.last = LastCommand::Other;
        let current = self.snapshot();
        self.history.undo(current).is_some_and(|previous| {
            self.restore(previous);
            true
        })
    }

    /// Re-applies the newest undone group. Returns whether anything was redone.
    pub fn redo(&mut self) -> bool {
        self.last = LastCommand::Other;
        let current = self.snapshot();
        self.history.redo(current).is_some_and(|next| {
            self.restore(next);
            true
        })
    }

    /// Returns whether an undo group is available.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// Returns whether a redo group is available.
    #[must_use]
    pub const fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    // ----------------------------------------------------------------------
    // Inspection
    // ----------------------------------------------------------------------

    /// Returns whether the buffer contains a line break.
    #[must_use]
    pub fn is_multiline(&self) -> bool {
        self.buffer.contains('\n')
    }

    /// Returns the number of lines (at least one, even for an empty buffer).
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.buffer.split('\n').count()
    }

    /// Returns the buffer split on `\n` (a `\r` before a `\n` stays in its line).
    #[must_use]
    pub fn lines(&self) -> Vec<&str> {
        self.buffer.split('\n').collect()
    }

    /// Returns the cursor's zero-based line and display column.
    ///
    /// The column counts terminal cells via `unicode-width`, so wide CJK and
    /// emoji graphemes advance it by two. Values saturate at `u16::MAX`.
    #[must_use]
    pub fn cursor_row_col(&self) -> (u16, u16) {
        let start = line_start(&self.buffer, self.cursor);
        let row = self
            .buffer
            .get(..start)
            .map_or(0, |prefix| prefix.matches('\n').count());
        let column = display_width(&self.buffer, start, self.cursor);
        (
            u16::try_from(row).unwrap_or(u16::MAX),
            u16::try_from(column).unwrap_or(u16::MAX),
        )
    }

    /// Returns whether the cursor is at the end of the buffer.
    #[must_use]
    pub const fn is_at_end(&self) -> bool {
        self.cursor == self.buffer.len()
    }

    /// Returns whether the buffer is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    // ----------------------------------------------------------------------
    // Internals
    // ----------------------------------------------------------------------

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.buffer.clone(),
            cursor: self.cursor,
        }
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.buffer = snapshot.text;
        self.cursor = floor_boundary(&self.buffer, snapshot.cursor.min(self.buffer.len()));
    }

    const fn move_to(&mut self, target: usize) -> bool {
        self.last = LastCommand::Other;
        let moved = target != self.cursor;
        self.cursor = target;
        moved
    }

    fn goal_column(&self) -> usize {
        match self.last {
            LastCommand::Vertical { goal } => goal,
            _ => display_width(
                &self.buffer,
                line_start(&self.buffer, self.cursor),
                self.cursor,
            ),
        }
    }

    /// Replaces `start..end` with `replacement`, recording undo, and returns the removed text.
    ///
    /// Returns `None` (changing nothing) when the range is invalid or the edit
    /// would not change the buffer. The cursor lands after the replacement,
    /// snapped to a grapheme boundary: backward for pure deletions, forward
    /// otherwise.
    fn splice(
        &mut self,
        start: usize,
        end: usize,
        replacement: &str,
        kind: EditKind,
    ) -> Option<String> {
        let removed = self.buffer.get(start..end)?.to_owned();
        if removed == replacement {
            return None;
        }
        if kind.merges_with(self.last) {
            self.history.clear_redo();
        } else {
            self.history.push(self.snapshot());
        }
        self.buffer.replace_range(start..end, replacement);
        let cursor = start.saturating_add(replacement.len());
        self.cursor = if replacement.is_empty() {
            floor_boundary(&self.buffer, cursor)
        } else {
            ceil_boundary(&self.buffer, cursor)
        };
        Some(removed)
    }

    fn delete_range(&mut self, start: usize, end: usize, kind: EditKind) -> bool {
        let deleted = self.splice(start, end, "", kind).is_some();
        self.last = match (deleted, kind) {
            (true, EditKind::DeleteBackward) => LastCommand::DeleteBackward,
            (true, EditKind::DeleteForward) => LastCommand::DeleteForward,
            _ => LastCommand::Other,
        };
        deleted
    }

    /// Removes `start..end` into the kill ring, merging with an immediately preceding kill.
    ///
    /// A kill that removes nothing keeps an ongoing kill chain alive.
    fn kill_range(&mut self, start: usize, end: usize, direction: KillDirection) -> bool {
        let chained = self.last == LastCommand::Kill;
        if let Some(removed) = self.splice(start, end, "", EditKind::Kill) {
            self.kill_ring.kill(&removed, direction, chained);
            self.last = LastCommand::Kill;
            true
        } else {
            if !chained {
                self.last = LastCommand::Other;
            }
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str) -> Editor {
        let mut editor = Editor::new();
        editor.insert_str(text);
        editor.history.clear();
        editor
    }

    fn type_str(editor: &mut Editor, text: &str) {
        for ch in text.chars() {
            editor.insert_char(ch);
        }
    }

    #[test]
    fn typing_undo_groups_follow_word_boundaries() {
        let mut ed = Editor::new();
        type_str(&mut ed, "git commit -m");
        assert!(ed.undo());
        assert_eq!(ed.text(), "git commit ");
        assert!(ed.undo());
        assert_eq!(ed.text(), "git ");
        assert!(ed.undo());
        assert_eq!(ed.text(), "");
        assert!(!ed.undo());
        assert!(ed.redo());
        assert!(ed.redo());
        assert!(ed.redo());
        assert_eq!(ed.text(), "git commit -m");
        assert!(!ed.redo());
    }

    #[test]
    fn movement_breaks_typing_groups_and_new_edits_clear_redo() {
        let mut ed = Editor::new();
        type_str(&mut ed, "ab");
        ed.move_left();
        type_str(&mut ed, "x");
        assert_eq!(ed.text(), "axb");
        assert!(ed.undo());
        assert_eq!((ed.text(), ed.cursor()), ("ab", 1));
        type_str(&mut ed, "y");
        assert!(!ed.redo());
        assert_eq!(ed.text(), "ayb");
    }

    #[test]
    fn consecutive_backspaces_form_one_group() {
        let mut ed = editor("hello");
        for _ in 0..3 {
            ed.delete_backward();
        }
        assert_eq!(ed.text(), "he");
        assert!(ed.undo());
        assert_eq!((ed.text(), ed.cursor()), ("hello", 5));
    }

    #[test]
    fn kill_and_yank_round_trip_with_merging() {
        let mut ed = editor("echo foo bar");
        ed.delete_word_backward();
        ed.delete_word_backward();
        assert_eq!(ed.text(), "echo ");
        assert_eq!(ed.kill_ring().collect::<Vec<_>>(), ["foo bar"]);
        ed.yank();
        assert_eq!(ed.text(), "echo foo bar");

        let mut ed = editor("one two");
        ed.move_line_start();
        ed.kill_to_end();
        ed.kill_to_end();
        assert_eq!(ed.kill_ring().collect::<Vec<_>>(), ["one two"]);
    }

    #[test]
    fn yank_pop_cycles_older_entries_and_wraps() {
        let mut ed = editor("alpha beta gamma");
        ed.delete_word_backward();
        ed.move_left();
        ed.delete_word_backward();
        ed.move_left();
        ed.delete_word_backward();
        assert_eq!(ed.text(), "  ");
        assert_eq!(
            ed.kill_ring().collect::<Vec<_>>(),
            ["alpha", "beta", "gamma"]
        );
        ed.move_line_end();
        assert!(ed.yank());
        assert_eq!(ed.text(), "  alpha");
        assert!(ed.yank_pop());
        assert_eq!(ed.text(), "  beta");
        assert!(ed.yank_pop());
        assert_eq!(ed.text(), "  gamma");
        assert!(ed.yank_pop());
        assert_eq!((ed.text(), ed.cursor()), ("  alpha", 7));
        ed.move_left();
        assert!(!ed.yank_pop());
    }

    #[test]
    fn kill_to_end_joins_lines_and_kill_to_start_removes_preceding_break() {
        let mut ed = editor("ab\ncd");
        ed.set_cursor(2);
        assert!(ed.kill_to_end());
        assert_eq!(ed.text(), "abcd");

        let mut ed = editor("ab\ncd");
        ed.set_cursor(3);
        assert!(ed.kill_to_start());
        assert_eq!((ed.text(), ed.cursor()), ("abcd", 2));
        ed.set_cursor(0);
        assert!(!ed.kill_to_start());
    }

    #[test]
    fn shell_word_and_path_segment_deletion_differ() {
        let mut ed = editor("cd /usr/local/bin");
        assert!(ed.delete_path_segment_backward());
        assert_eq!(ed.text(), "cd /usr/local/");
        assert!(ed.delete_path_segment_backward());
        assert_eq!(ed.text(), "cd /usr/");
        assert!(ed.delete_word_backward());
        assert_eq!(ed.text(), "cd ");
        assert!(ed.delete_word_backward());
        assert_eq!(ed.text(), "");
        assert!(!ed.delete_word_backward());

        let mut ed = editor("git log --format=oneline|less");
        ed.delete_path_segment_backward();
        assert_eq!(ed.text(), "git log --format=oneline|");
        ed.delete_path_segment_backward();
        assert_eq!(ed.text(), "git log --format=");
        ed.delete_path_segment_backward();
        assert_eq!(ed.text(), "git log ");
    }

    #[test]
    fn vertical_movement_keeps_goal_column_across_short_lines() {
        let mut ed = editor("abcdef\nx\nabcdef");
        assert!(ed.move_up());
        assert_eq!(ed.cursor_row_col(), (1, 1));
        assert!(ed.move_up());
        assert_eq!(ed.cursor_row_col(), (0, 6));
        assert!(!ed.move_up());
        assert!(ed.move_down());
        assert_eq!(ed.cursor_row_col(), (1, 1));
        assert!(ed.move_down());
        assert_eq!(ed.cursor_row_col(), (2, 6));
        assert!(!ed.move_down());
    }

    #[test]
    fn vertical_movement_respects_wide_graphemes() {
        let mut ed = editor("中文字\nabcdef");
        ed.set_cursor(ed.text().len().saturating_sub(3));
        assert_eq!(ed.cursor_row_col(), (1, 3));
        assert!(ed.move_up());
        assert_eq!(ed.cursor(), 3);
        assert_eq!(ed.cursor_row_col(), (0, 2));
    }

    #[test]
    fn replace_span_rejects_unsafe_spans_without_mutation() {
        let mut ed = editor("é中");
        let before = ed.clone();
        assert!(!ed.replace_span(ByteSpan { start: 1, end: 2 }, "x"));
        assert!(!ed.replace_span(ByteSpan { start: 3, end: 2 }, "x"));
        assert!(!ed.replace_span(ByteSpan { start: 0, end: 99 }, "x"));
        assert!(!ed.replace_span(ByteSpan { start: 2, end: 3 }, "x"));
        assert_eq!(ed, before);
        assert!(ed.replace_span(ByteSpan { start: 0, end: 2 }, "e"));
        assert_eq!((ed.text(), ed.cursor()), ("e中", 1));
    }

    #[test]
    fn replace_span_snaps_cursor_out_of_joined_cluster() {
        let mut ed = editor("ab");
        assert!(ed.replace_span(ByteSpan { start: 1, end: 1 }, "\u{301}"));
        assert_eq!(ed.cursor(), 3);
        let mut ed = editor("e\u{301}");
        assert!(ed.replace_span(ByteSpan { start: 0, end: 1 }, "a"));
        assert_eq!(ed.cursor(), 3);
    }

    #[test]
    fn inserting_joiners_never_leaves_cursor_inside_a_cluster() {
        let mut ed = editor("👨👩");
        ed.set_cursor(4);
        ed.insert_char('\u{200d}');
        assert_eq!(ed.text(), "👨\u{200d}👩");
        assert_eq!(ed.cursor(), ed.text().len());

        let mut ed = editor("🇩X🇪");
        ed.set_cursor(4);
        ed.delete_forward();
        assert_eq!(ed.text(), "🇩🇪");
        assert!(grapheme::is_boundary(ed.text(), ed.cursor()));
        assert_eq!(ed.cursor(), 0);
    }

    #[test]
    fn crlf_lines_are_navigated_as_single_breaks() {
        let mut ed = editor("ab\r\ncd");
        assert_eq!(ed.cursor_row_col(), (1, 2));
        assert!(ed.move_up());
        assert_eq!(ed.cursor(), 2);
        ed.move_line_end();
        assert_eq!(ed.cursor(), 2);
        ed.move_right();
        assert_eq!(ed.cursor(), 4);
        ed.move_left();
        ed.delete_forward();
        assert_eq!(ed.text(), "abcd");
    }

    #[test]
    fn inspection_helpers_report_lines_and_state() {
        let ed = Editor::new();
        assert!(ed.is_empty() && ed.is_at_end() && !ed.is_multiline());
        assert_eq!(ed.line_count(), 1);
        assert_eq!(ed.lines(), [""]);
        let mut ed = editor("a\nb\n");
        assert!(ed.is_multiline());
        assert_eq!(ed.lines(), ["a", "b", ""]);
        assert_eq!(ed.line_count(), 3);
        ed.move_left();
        assert!(!ed.is_at_end());
    }

    #[test]
    fn set_text_and_clear_are_undoable_but_reset_drops_history() {
        let mut ed = editor("draft");
        ed.set_text("history entry");
        ed.clear();
        assert!(ed.undo());
        assert_eq!(ed.text(), "history entry");
        assert!(ed.undo());
        assert_eq!(ed.text(), "draft");
        ed.kill_to_start();
        ed.reset();
        assert!(!ed.can_undo());
        assert_eq!(ed.kill_ring().count(), 1);
    }
}
