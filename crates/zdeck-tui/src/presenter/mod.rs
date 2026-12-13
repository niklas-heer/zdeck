//! Inline viewport presenter executing [`zdeck_core::PresentOp`] into any [`std::io::Write`].
//!
//! The presenter owns a band of rows `[viewport_top, viewport_top + height)` at the bottom of
//! the shell's output. Every operation only ever writes inside that band or below it. When the
//! band needs more room than the screen has left, the presenter scrolls the whole screen with
//! newlines from the bottom row, so rows above the band move into scrollback intact instead of
//! being overwritten.

use std::io::{self, Write};

use ratatui::layout::Rect;
use ratatui::{Terminal, TerminalOptions, Viewport};
use unicode_width::UnicodeWidthChar;
use zdeck_core::{CursorPos, PresentOp, Size, StyledLine, ViewModel};

use crate::backend::{
    DeckBackend, ERASE_LINE, ERASE_TO_EOL, SGR_RESET, SHOW_CURSOR, SgrState, write_cup,
};
use crate::theme::Theme;
use crate::widgets::render_deck;

/// Ratatui terminal rendering the deck into an in-memory byte buffer.
type DeckTerminal = Terminal<DeckBackend<Vec<u8>>>;

/// Begins a synchronized update (`CSI ? 2026 h`): terminals defer drawing until the end marker.
const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
/// Ends a synchronized update (`CSI ? 2026 l`), letting the terminal paint the whole frame.
const SYNC_END: &[u8] = b"\x1b[?2026l";

/// Deterministic inline viewport presenter.
#[derive(Debug)]
pub struct Presenter {
    theme: Theme,
    size: Size,
    cursor_anchor: CursorPos,
    viewport_top: u16,
    viewport_height: Option<u16>,
    /// Persistent Ratatui terminal for the current viewport geometry, so consecutive
    /// [`PresentOp::Draw`]s only emit changed cells. Dropped whenever the viewport moves.
    terminal: Option<DeckTerminal>,
}

impl Presenter {
    /// Creates a presenter with the given theme and initial terminal size.
    #[must_use]
    pub const fn new(theme: Theme, size: Size) -> Self {
        Self {
            theme,
            size,
            cursor_anchor: CursorPos { row: 0, col: 0 },
            viewport_top: 0,
            viewport_height: None,
            terminal: None,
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

    /// Returns the zero-based screen row of the viewport's first line.
    ///
    /// While no viewport is open this is the row where the last one started.
    #[must_use]
    pub const fn viewport_top(&self) -> u16 {
        self.viewport_top
    }

    /// Returns the cursor anchor where the next viewport opens.
    ///
    /// [`PresentOp::Commit`] and [`PresentOp::Close`] advance it to where they leave the cursor.
    #[must_use]
    pub const fn cursor_anchor(&self) -> CursorPos {
        self.cursor_anchor
    }

    /// Returns the active theme.
    #[must_use]
    pub const fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Replaces the theme used for every later operation.
    ///
    /// Writes nothing. A changed theme drops the diff cache, so the next
    /// [`PresentOp::Draw`] repaints every cell of the open viewport with the new
    /// palette instead of diffing against cells styled by the old one. Callers
    /// should only follow up with a draw in `Mode::Prompt`, so running command
    /// output is never touched.
    pub fn set_theme(&mut self, theme: Theme) {
        if self.theme != theme {
            self.theme = theme;
            self.terminal = None;
        }
    }

    /// Applies one [`PresentOp`] against `view` and writes ANSI output to `out`.
    ///
    /// All bytes for one operation are written with a single `write_all` call.
    ///
    /// # Errors
    /// Returns an `io::Error` if writing to `out` fails.
    pub fn apply(
        &mut self,
        op: &PresentOp,
        view: &ViewModel,
        out: &mut dyn Write,
    ) -> io::Result<()> {
        let mut buf = Vec::new();
        self.clamp_geometry(&mut buf)?;
        match op {
            PresentOp::Open { height, anchor } => {
                if let Some(pos) = anchor {
                    self.cursor_anchor = *pos;
                }
                self.open(*height, view, &mut buf)?;
            }
            PresentOp::Draw => {
                if self.viewport_height.is_some() {
                    self.render(view, &mut buf)?;
                }
            }
            PresentOp::Grow { height } => self.grow(*height, view, &mut buf)?,
            PresentOp::InsertAbove(lines) => self.insert_above(lines, view, &mut buf)?,
            PresentOp::Commit(lines) => self.commit(lines, &mut buf)?,
            PresentOp::Close => self.close(&mut buf)?,
        }
        if !buf.is_empty() {
            // Synchronized output (DEC private mode 2026): supporting terminals hold the
            // screen until the closing sequence, so each frame appears atomically.
            let capacity = buf
                .len()
                .saturating_add(SYNC_BEGIN.len())
                .saturating_add(SYNC_END.len());
            let mut framed = Vec::with_capacity(capacity);
            framed.extend_from_slice(SYNC_BEGIN);
            framed.append(&mut buf);
            framed.extend_from_slice(SYNC_END);
            buf = framed;
        }
        out.write_all(&buf)?;
        out.flush()
    }

    /// Largest viewport height that still leaves one row for scrollback context.
    const fn max_height(&self) -> u16 {
        let max = self.size.rows.saturating_sub(1);
        if max == 0 { 1 } else { max }
    }

    /// Clamps a requested height into `1..=max_height()`.
    fn clamp_height(&self, height: u16) -> u16 {
        height.clamp(1, self.max_height())
    }

    /// Re-fits the open viewport after a terminal resize.
    fn clamp_geometry(&mut self, buf: &mut Vec<u8>) -> io::Result<()> {
        let size_changed = self
            .terminal
            .as_ref()
            .is_some_and(|terminal| terminal.backend().terminal_size() != self.size);
        if size_changed {
            self.terminal = None;
        }
        if let Some(height) = self.viewport_height {
            let height = self.clamp_height(height);
            self.viewport_height = Some(height);
            // Clamping the top upward would erase transcript lines above
            // the old band. Scroll them into history before repainting.
            let start = self.viewport_top.min(self.size.rows.saturating_sub(1));
            self.viewport_top = self.reserve(buf, u32::from(start), height)?;
        }
        Ok(())
    }

    /// First free row at or below the cursor anchor (may equal `rows` when off-screen).
    fn anchor_start_row(&self) -> u32 {
        let row = u32::from(self.cursor_anchor.row.min(self.size.rows.saturating_sub(1)));
        if self.cursor_anchor.col > 0 {
            row.saturating_add(1)
        } else {
            row
        }
    }

    /// Makes room for `height` rows starting at virtual row `start`, scrolling the screen with
    /// newlines from the bottom row if needed. Returns the band's resulting top row.
    fn reserve(&self, buf: &mut Vec<u8>, start: u32, height: u16) -> io::Result<u16> {
        let rows = u32::from(self.size.rows);
        let overflow = start.saturating_add(u32::from(height)).saturating_sub(rows);
        if overflow > 0 {
            buf.extend_from_slice(SGR_RESET);
            write_cup(buf, self.size, self.size.rows.saturating_sub(1), 0)?;
            let newlines = usize::try_from(overflow).unwrap_or(usize::MAX);
            buf.extend(std::iter::repeat_n(b'\n', newlines));
        }
        let top = start
            .saturating_sub(overflow)
            .min(rows.saturating_sub(u32::from(height)));
        Ok(u16::try_from(top).unwrap_or(0))
    }

    /// Erases `height` rows starting at `top`, leaving SGR attributes reset.
    fn erase_rows(&self, buf: &mut Vec<u8>, top: u16, height: u16) -> io::Result<()> {
        buf.extend_from_slice(SGR_RESET);
        let bottom = top.saturating_add(height).min(self.size.rows);
        for row in top..bottom {
            write_cup(buf, self.size, row, 0)?;
            buf.extend_from_slice(ERASE_LINE);
        }
        Ok(())
    }

    /// Erases the open viewport (if any) and forgets its Ratatui terminal.
    fn erase_viewport(&mut self, buf: &mut Vec<u8>) -> io::Result<()> {
        self.terminal = None;
        if let Some(height) = self.viewport_height {
            self.erase_rows(buf, self.viewport_top, height)?;
        }
        Ok(())
    }

    /// Opens (or re-opens) the viewport.
    fn open(&mut self, height: u16, view: &ViewModel, buf: &mut Vec<u8>) -> io::Result<()> {
        let height = self.clamp_height(height);
        let start = if self.viewport_height.is_some() {
            self.erase_viewport(buf)?;
            u32::from(self.viewport_top)
        } else {
            self.anchor_start_row()
        };
        self.viewport_top = self.reserve(buf, start, height)?;
        self.viewport_height = Some(height);
        self.terminal = None;
        self.render(view, buf)
    }

    /// Resizes the open viewport to `height`, growing downward and scrolling when needed.
    fn grow(&mut self, height: u16, view: &ViewModel, buf: &mut Vec<u8>) -> io::Result<()> {
        let Some(old_height) = self.viewport_height else {
            return self.open(height, view, buf);
        };
        let height = self.clamp_height(height);
        if height == old_height {
            return self.render(view, buf);
        }
        if height < old_height {
            self.erase_rows(
                buf,
                self.viewport_top.saturating_add(height),
                old_height.saturating_sub(height),
            )?;
        } else {
            // Scrolling shifts the old viewport up together with everything above it, so the
            // old band stays inside the new one and is erased by the fresh render below.
            self.viewport_top = self.reserve(buf, u32::from(self.viewport_top), height)?;
        }
        self.viewport_height = Some(height);
        self.terminal = None;
        self.render(view, buf)
    }

    /// Prints `lines` into scrollback above the viewport, then redraws the viewport below them.
    fn insert_above(
        &mut self,
        lines: &[StyledLine],
        view: &ViewModel,
        buf: &mut Vec<u8>,
    ) -> io::Result<()> {
        let (start, height) = match self.viewport_height {
            Some(height) => {
                self.erase_viewport(buf)?;
                (u32::from(self.viewport_top), Some(height))
            }
            None => (self.anchor_start_row(), None),
        };
        let top = self.reserve(buf, start, 1)?;
        let below = self.write_lines(buf, top, lines)?;
        if let Some(height) = height {
            self.viewport_top = self.reserve(buf, u32::from(below), height)?;
            self.render(view, buf)
        } else {
            self.cursor_anchor = CursorPos { row: below, col: 0 };
            Ok(())
        }
    }

    /// Replaces the viewport with the committed `lines` and closes it.
    fn commit(&mut self, lines: &[StyledLine], buf: &mut Vec<u8>) -> io::Result<()> {
        let start = if self.viewport_height.is_some() {
            self.erase_viewport(buf)?;
            u32::from(self.viewport_top)
        } else {
            self.anchor_start_row()
        };
        let top = self.reserve(buf, start, 1)?;
        let below = self.write_lines(buf, top, lines)?;
        buf.extend_from_slice(SHOW_CURSOR);
        self.viewport_height = None;
        self.cursor_anchor = CursorPos { row: below, col: 0 };
        Ok(())
    }

    /// Erases the viewport and leaves the cursor visible at its first row.
    fn close(&mut self, buf: &mut Vec<u8>) -> io::Result<()> {
        if self.viewport_height.is_some() {
            self.erase_viewport(buf)?;
            write_cup(buf, self.size, self.viewport_top, 0)?;
            self.cursor_anchor = CursorPos {
                row: self.viewport_top,
                col: 0,
            };
        }
        buf.extend_from_slice(SHOW_CURSOR);
        buf.extend_from_slice(SGR_RESET);
        self.viewport_height = None;
        Ok(())
    }

    /// Writes each line followed by `\r\n` starting at `top`, column 0.
    ///
    /// Each line's first row is erased before writing so no stale cells survive to its right.
    /// Returns the row the cursor ends on (column 0), accounting for soft wraps and for the
    /// screen scrolling once output reaches the bottom row.
    fn write_lines(&self, buf: &mut Vec<u8>, top: u16, lines: &[StyledLine]) -> io::Result<u16> {
        write_cup(buf, self.size, top, 0)?;
        let mut row = top;
        let bottom = self.size.rows.saturating_sub(1);
        for line in lines {
            buf.extend_from_slice(ERASE_LINE);
            let mut sgr = SgrState::DEFAULT;
            let mut width_rows = WrapCounter::new(self.size.cols);
            for span in &line.spans {
                let text = sanitize(&span.text);
                width_rows.push_str(&text);
                sgr.transition(buf, SgrState::from_style(self.theme.style(span.role)))?;
                buf.extend_from_slice(text.as_bytes());
            }
            sgr.transition(buf, SgrState::DEFAULT)?;
            buf.extend_from_slice(b"\r\n");
            row = row.saturating_add(width_rows.rows()).min(bottom);
        }
        Ok(row)
    }

    /// Renders `view` into the open viewport through a persistent Ratatui terminal.
    fn render(&mut self, view: &ViewModel, buf: &mut Vec<u8>) -> io::Result<()> {
        let Some(height) = self.viewport_height else {
            return Ok(());
        };
        let top = self.viewport_top;
        if self.terminal.is_none() {
            // A fresh terminal diffs against an empty buffer, so clear stale rows first.
            self.erase_rows(buf, top, height)?;
            let backend = DeckBackend::new(Vec::new(), self.size, CursorPos { row: top, col: 0 });
            let area = Rect::new(0, top, self.size.cols, height);
            self.terminal = Some(Terminal::with_options(
                backend,
                TerminalOptions {
                    viewport: Viewport::Fixed(area),
                },
            )?);
        }
        let theme = &self.theme;
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.draw(|frame| render_deck(frame, frame.area(), view, theme))?;
            buf.append(terminal.backend_mut().writer_mut());
        }
        Ok(())
    }
}

/// Counts the screen rows a line occupies once soft-wrapped at the terminal width.
struct WrapCounter {
    cols: u16,
    rows: u16,
    col: u16,
}

impl WrapCounter {
    const fn new(cols: u16) -> Self {
        Self {
            cols,
            rows: 1,
            col: 0,
        }
    }

    fn push_str(&mut self, text: &str) {
        for ch in text.chars() {
            let width = u16::try_from(ch.width().unwrap_or(0)).unwrap_or(0);
            if self.col.saturating_add(width) > self.cols {
                self.rows = self.rows.saturating_add(1);
                self.col = 0;
            }
            self.col = self.col.saturating_add(width);
        }
    }

    const fn rows(&self) -> u16 {
        self.rows
    }
}

/// Removes control characters so styled text cannot inject escape sequences or move the cursor.
fn sanitize(text: &str) -> String {
    text.chars()
        .filter_map(|ch| match ch {
            '\t' => Some(' '),
            ch if ch.is_control() => None,
            ch => Some(ch),
        })
        .collect()
}

/// Marks a partial last line of command output before the prompt, like Zsh's `PROMPT_SP`.
///
/// Emits a reverse-video `%`, `cols - 1` spaces, `\r`, and `CSI K`. If the cursor was already at
/// column 0, the spaces exactly fill the row, `\r` returns to its start, and `CSI K` erases the
/// marker, leaving no visible change. If output ended mid-line, the spaces wrap onto a fresh row,
/// which `\r` + `CSI K` clears, so the `%` marks the partial line and the cursor sits at column
/// 0 of a clean row.
///
/// # Errors
/// Returns an `io::Error` if writing to `out` fails.
pub fn emit_partial_line_fix(out: &mut dyn Write, cols: u16) -> io::Result<()> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"\x1b[7m%");
    buf.extend_from_slice(SGR_RESET);
    buf.extend(std::iter::repeat_n(
        b' ',
        usize::from(cols.saturating_sub(1)),
    ));
    buf.push(b'\r');
    buf.extend_from_slice(ERASE_TO_EOL);
    out.write_all(&buf)
}
