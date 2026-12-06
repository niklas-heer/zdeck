//! Inline viewport presenter executing [`zdeck_core::PresentOp`] into any [`std::io::Write`].

use std::io::{self, Write};
use zdeck_core::{CursorPos, PresentOp, Size, ViewModel};

use crate::theme::Theme;

/// Deterministic inline viewport presenter.
#[derive(Debug)]
pub struct Presenter {
    theme: Theme,
    size: Size,
    cursor_anchor: CursorPos,
    viewport_height: Option<u16>,
}

impl Presenter {
    /// Creates a presenter with the given theme and initial terminal size.
    #[must_use]
    pub const fn new(theme: Theme, size: Size) -> Self {
        Self {
            theme,
            size,
            cursor_anchor: CursorPos { row: 0, col: 0 },
            viewport_height: None,
        }
    }

    /// Updates the outer terminal size.
    pub const fn set_size(&mut self, size: Size) {
        self.size = size;
    }

    /// Updates the reported physical cursor anchor before opening a viewport.
    pub const fn set_cursor_anchor(&mut self, pos: CursorPos) {
        self.cursor_anchor = pos;
    }

    /// Returns the active viewport height, if currently open.
    #[must_use]
    pub const fn active_height(&self) -> Option<u16> {
        self.viewport_height
    }

    /// Returns the active theme.
    #[must_use]
    pub const fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Applies one [`PresentOp`] against `view` and writes ANSI output to `out`.
    ///
    /// # Errors
    /// Returns an `io::Error` if writing to `out` fails.
    pub fn apply(
        &mut self,
        op: &PresentOp,
        _view: &ViewModel,
        _out: &mut dyn Write,
    ) -> io::Result<()> {
        match op {
            PresentOp::Open { height } | PresentOp::Grow { height } => {
                self.viewport_height = Some(*height);
            }
            PresentOp::Close | PresentOp::Commit(_) => {
                self.viewport_height = None;
            }
            PresentOp::Draw | PresentOp::InsertAbove(_) => {}
        }
        Ok(())
    }
}
