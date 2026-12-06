//! Byte-deterministic Ratatui [`ratatui::backend::Backend`] over any [`std::io::Write`].

use std::io::Write;
use zdeck_core::{CursorPos, Size};

/// Custom ANSI backend that writes directly to `W` without crossterm.
#[derive(Debug)]
pub struct DeckBackend<W: Write> {
    writer: W,
    size: Size,
    cursor: CursorPos,
}

impl<W: Write> DeckBackend<W> {
    /// Creates a new backend writing ANSI sequences into `writer`.
    #[must_use]
    pub const fn new(writer: W, size: Size, cursor: CursorPos) -> Self {
        Self {
            writer,
            size,
            cursor,
        }
    }

    /// Returns a reference to the underlying writer.
    #[must_use]
    pub const fn writer(&self) -> &W {
        &self.writer
    }

    /// Returns a mutable reference to the underlying writer.
    #[must_use]
    pub const fn writer_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    /// Returns the configured outer terminal size.
    #[must_use]
    pub const fn terminal_size(&self) -> Size {
        self.size
    }

    /// Returns the tracked zero-based cursor position.
    #[must_use]
    pub const fn cursor_pos(&self) -> CursorPos {
        self.cursor
    }
}
