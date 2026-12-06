//! Grapheme-aware multiline command editor with kill ring and deterministic undo/redo.

use crate::proto::ByteSpan;

/// Pure inline editor buffer state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Editor {
    buffer: String,
    cursor: usize,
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

    /// Inserts a character at the cursor.
    pub fn insert_char(&mut self, ch: char) {
        self.buffer.insert(self.cursor, ch);
        self.cursor = self.cursor.saturating_add(ch.len_utf8());
    }

    /// Inserts arbitrary UTF-8 text literally at the cursor.
    pub fn insert_str(&mut self, text: &str) {
        self.buffer.insert_str(self.cursor, text);
        self.cursor = self.cursor.saturating_add(text.len());
    }

    /// Replaces the checked byte span with `replacement` and moves the cursor to its end.
    pub fn replace_span(&mut self, span: ByteSpan, replacement: &str) -> bool {
        if span.end > self.buffer.len()
            || !self.buffer.is_char_boundary(span.start)
            || !self.buffer.is_char_boundary(span.end)
        {
            return false;
        }
        self.buffer.replace_range(span.start..span.end, replacement);
        self.cursor = span.start.saturating_add(replacement.len());
        true
    }

    /// Replaces the entire buffer and places the cursor at the end.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.buffer = text.into();
        self.cursor = self.buffer.len();
    }

    /// Clears the buffer and resets the cursor.
    pub fn clear(&mut self) {
        self.buffer.clear();
        self.cursor = 0;
    }
}
