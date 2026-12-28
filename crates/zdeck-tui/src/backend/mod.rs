//! Byte-deterministic Ratatui [`ratatui::backend::Backend`] over any [`std::io::Write`].
//!
//! [`DeckBackend`] never reads from stdin and never queries the outer terminal. Its size and
//! cursor position come purely from the values it was constructed with and the moves it emits,
//! so the same sequence of calls always produces the same bytes.

use std::io::{self, Write};

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::{Cell, CellDiffOption};
use ratatui::layout::{Position, Size as RatatuiSize};
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;
use zdeck_core::{CursorPos, Size};

/// `CSI 0 m`: reset all SGR attributes.
pub(crate) const SGR_RESET: &[u8] = b"\x1b[0m";
/// `CSI K`: erase from the cursor to the end of the line.
pub(crate) const ERASE_TO_EOL: &[u8] = b"\x1b[K";
/// `CSI 2 K`: erase the entire current line.
pub(crate) const ERASE_LINE: &[u8] = b"\x1b[2K";
/// `CSI ? 25 l`: hide the cursor.
pub(crate) const HIDE_CURSOR: &[u8] = b"\x1b[?25l";
/// `CSI ? 25 h`: show the cursor.
pub(crate) const SHOW_CURSOR: &[u8] = b"\x1b[?25h";

/// SGR parameter for each supported modifier, in emission order.
const MODIFIER_CODES: [(Modifier, u8); 9] = [
    (Modifier::BOLD, 1),
    (Modifier::DIM, 2),
    (Modifier::ITALIC, 3),
    (Modifier::UNDERLINED, 4),
    (Modifier::SLOW_BLINK, 5),
    (Modifier::RAPID_BLINK, 6),
    (Modifier::REVERSED, 7),
    (Modifier::HIDDEN, 8),
    (Modifier::CROSSED_OUT, 9),
];

/// Writes `CUP` moving the cursor to zero-based `(row, col)`, clamped to `size`.
pub(crate) fn write_cup(out: &mut Vec<u8>, size: Size, row: u16, col: u16) -> io::Result<()> {
    let row = row.min(size.rows.saturating_sub(1));
    let col = col.min(size.cols.saturating_sub(1));
    write!(
        out,
        "\x1b[{};{}H",
        u32::from(row).saturating_add(1),
        u32::from(col).saturating_add(1)
    )
}

/// Tracked SGR attribute state used to emit minimal style transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SgrState {
    fg: Color,
    bg: Color,
    modifier: Modifier,
}

impl Default for SgrState {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl SgrState {
    /// Terminal default attributes (as after `CSI 0 m`).
    pub(crate) const DEFAULT: Self = Self {
        fg: Color::Reset,
        bg: Color::Reset,
        modifier: Modifier::empty(),
    };

    /// Attributes of a Ratatui buffer cell.
    const fn from_cell(cell: &Cell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            modifier: cell.modifier,
        }
    }

    /// Attributes of a Ratatui style patch applied on top of terminal defaults.
    pub(crate) fn from_style(style: Style) -> Self {
        Self {
            fg: style.fg.unwrap_or(Color::Reset),
            bg: style.bg.unwrap_or(Color::Reset),
            modifier: style.add_modifier.difference(style.sub_modifier),
        }
    }

    /// Emits the shortest SGR sequence moving from `self` to `target`, then records `target`.
    ///
    /// Removing any modifier requires a full reset (`0`) because bold and dim share a single
    /// off-code; otherwise only added modifiers and changed colors are emitted.
    pub(crate) fn transition(&mut self, out: &mut Vec<u8>, target: Self) -> io::Result<()> {
        if *self == target {
            return Ok(());
        }
        let mut params: Vec<String> = Vec::new();
        let base = if self.modifier.difference(target.modifier).is_empty() {
            *self
        } else {
            params.push(String::from("0"));
            Self::DEFAULT
        };
        let added = target.modifier.difference(base.modifier);
        for (flag, code) in MODIFIER_CODES {
            if added.contains(flag) {
                params.push(code.to_string());
            }
        }
        if target.fg != base.fg {
            params.push(color_params(target.fg, ColorLayer::Foreground));
        }
        if target.bg != base.bg {
            params.push(color_params(target.bg, ColorLayer::Background));
        }
        if !params.is_empty() {
            write!(out, "\x1b[{}m", params.join(";"))?;
        }
        *self = target;
        Ok(())
    }
}

/// Whether a color applies to the foreground or background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorLayer {
    Foreground,
    Background,
}

/// Encodes a Ratatui [`Color`] as SGR parameters for `layer`.
fn color_params(color: Color, layer: ColorLayer) -> String {
    let (base, extended): (u8, u8) = match layer {
        ColorLayer::Foreground => (30, 38),
        ColorLayer::Background => (40, 48),
    };
    let ansi = |offset: u8| base.saturating_add(offset).to_string();
    let bright = |offset: u8| base.saturating_add(60).saturating_add(offset).to_string();
    match color {
        Color::Reset => ansi(9),
        Color::Black => ansi(0),
        Color::Red => ansi(1),
        Color::Green => ansi(2),
        Color::Yellow => ansi(3),
        Color::Blue => ansi(4),
        Color::Magenta => ansi(5),
        Color::Cyan => ansi(6),
        Color::Gray => ansi(7),
        Color::DarkGray => bright(0),
        Color::LightRed => bright(1),
        Color::LightGreen => bright(2),
        Color::LightYellow => bright(3),
        Color::LightBlue => bright(4),
        Color::LightMagenta => bright(5),
        Color::LightCyan => bright(6),
        Color::White => bright(7),
        Color::Indexed(index) => format!("{extended};5;{index}"),
        Color::Rgb(r, g, b) => format!("{extended};2;{r};{g};{b}"),
    }
}

/// Returns whether `cell` renders identically to an erased terminal cell.
fn is_default_blank(cell: &Cell) -> bool {
    cell.symbol() == " " && SgrState::from_cell(cell) == SgrState::DEFAULT
}

/// Custom ANSI backend that writes directly to `W` without crossterm.
///
/// Like Ratatui's own `Terminal`, a new backend assumes the screen starts blank. It keeps a
/// shadow of which cells it has filled, so a diff that blanks the tail of a row can be finished
/// with one `CSI K` instead of a run of spaces.
#[derive(Debug)]
pub struct DeckBackend<W: Write> {
    writer: W,
    size: Size,
    cursor: CursorPos,
    /// Per-row, per-column flag marking cells that hold non-blank content.
    filled: Vec<Vec<bool>>,
}

impl<W: Write> DeckBackend<W> {
    /// Creates a new backend writing ANSI sequences into `writer`.
    #[must_use]
    pub const fn new(writer: W, size: Size, cursor: CursorPos) -> Self {
        Self {
            writer,
            size,
            cursor,
            filled: Vec::new(),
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

    /// Clamps a position into the terminal grid.
    fn clamp(&self, row: u16, col: u16) -> CursorPos {
        CursorPos {
            row: row.min(self.size.rows.saturating_sub(1)),
            col: col.min(self.size.cols.saturating_sub(1)),
        }
    }

    /// Marks columns `[from, to)` of `row` as filled or blank in the content shadow.
    fn mark(&mut self, row: u16, from: u16, to: u16, filled: bool) {
        let cols = usize::from(self.size.cols);
        let index = usize::from(row);
        if self.filled.len() <= index {
            self.filled.resize_with(index.saturating_add(1), Vec::new);
        }
        if let Some(cells) = self.filled.get_mut(index) {
            cells.resize(cols, false);
            let to = usize::from(to).min(cols);
            if let Some(range) = cells.get_mut(usize::from(from).min(to)..to) {
                range.fill(filled);
            }
        }
    }

    /// Column of the rightmost filled cell on `row`, if any.
    fn last_filled(&self, row: u16) -> Option<u16> {
        self.filled
            .get(usize::from(row))
            .and_then(|cells| cells.iter().rposition(|&filled| filled))
            .and_then(|col| u16::try_from(col).ok())
    }

    /// Emits a cursor move to `(row, col)` and tracks it.
    fn move_to(&mut self, out: &mut Vec<u8>, row: u16, col: u16) -> io::Result<()> {
        self.cursor = self.clamp(row, col);
        write_cup(out, self.size, self.cursor.row, self.cursor.col)
    }

    /// Draws one row of cells (all sharing the same `y`, ordered by `x`).
    ///
    /// Trailing default blank cells are replaced by a single `CSI K` whenever they run
    /// contiguously to the right edge or past all content known to be on the row, so terminals
    /// never hold trailing spaces that would reflow on resize.
    fn draw_row(
        &mut self,
        out: &mut Vec<u8>,
        row: &[(u16, u16, &Cell)],
        sgr: &mut SgrState,
    ) -> io::Result<()> {
        let keep = row
            .iter()
            .rposition(|(_, _, cell)| !is_default_blank(cell))
            .map_or(0, |index| index.saturating_add(1));
        let Some((visible, trailing)) = row.split_at_checked(keep) else {
            return Ok(());
        };

        // Column right after the last symbol written on this row, used to skip cells covered by
        // the right half of a wide character.
        let mut covered_until: Option<u16> = None;
        for &(x, y, cell) in visible {
            if is_skipped(cell) || covered_until.is_some_and(|end| x < end) {
                continue;
            }
            if self.cursor != (CursorPos { row: y, col: x }) || covered_until.is_none() {
                self.move_to(out, y, x)?;
            }
            sgr.transition(out, SgrState::from_cell(cell))?;
            let width = write_symbol(out, cell.symbol())?;
            let end = x.saturating_add(width);
            self.mark(y, x, end.max(x.saturating_add(1)), !is_default_blank(cell));
            covered_until = Some(end);
            self.cursor = CursorPos {
                row: y,
                col: end.min(self.size.cols),
            };
        }

        let trailing: Vec<(u16, u16, &Cell)> = trailing
            .iter()
            .copied()
            .filter(|&(x, _, cell)| !is_skipped(cell) && covered_until.is_none_or(|end| x >= end))
            .collect();
        for &(x, y, _) in &trailing {
            self.mark(y, x, x.saturating_add(1), false);
        }
        // Blank cells left of the row's remaining content are written as spaces; from the first
        // blank cell past it, one `CSI K` erases the rest of the row.
        for &(x, y, _) in &trailing {
            if self.cursor != (CursorPos { row: y, col: x }) {
                self.move_to(out, y, x)?;
            }
            sgr.transition(out, SgrState::DEFAULT)?;
            if self.last_filled(y).is_none_or(|last| x > last) {
                out.extend_from_slice(ERASE_TO_EOL);
                self.mark(y, x, self.size.cols, false);
                return Ok(());
            }
            out.push(b' ');
            self.cursor = CursorPos {
                row: y,
                col: x.saturating_add(1).min(self.size.cols),
            };
        }
        Ok(())
    }
}

/// Whether the buffer marks `cell` as covered by something else, so it must not be drawn.
const fn is_skipped(cell: &Cell) -> bool {
    matches!(cell.diff_option, CellDiffOption::Skip)
}

/// Writes a cell symbol, replacing control characters with a space, and returns its width.
fn write_symbol(out: &mut Vec<u8>, symbol: &str) -> io::Result<u16> {
    if symbol.is_empty() || symbol.chars().any(char::is_control) {
        out.push(b' ');
        return Ok(1);
    }
    out.write_all(symbol.as_bytes())?;
    Ok(u16::try_from(symbol.width()).unwrap_or(u16::MAX))
}

impl<W: Write> Backend for DeckBackend<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let cols = self.size.cols;
        let rows = self.size.rows;
        let cells: Vec<(u16, u16, &Cell)> =
            content.filter(|&(x, y, _)| x < cols && y < rows).collect();
        if cells.is_empty() {
            return Ok(());
        }
        // Each draw is self-contained: it starts from a known SGR state and leaves defaults.
        let mut out = Vec::new();
        out.extend_from_slice(SGR_RESET);
        let mut sgr = SgrState::DEFAULT;
        let mut first_row = true;
        for row in cells.chunk_by(|a, b| a.1 == b.1) {
            if first_row {
                // The real cursor may have been moved by bytes written outside this backend.
                self.cursor = CursorPos {
                    row: u16::MAX,
                    col: u16::MAX,
                };
                first_row = false;
            }
            self.draw_row(&mut out, row, &mut sgr)?;
        }
        sgr.transition(&mut out, SgrState::DEFAULT)?;
        self.writer.write_all(&out)
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        for _ in 0..n {
            self.writer.write_all(b"\n")?;
        }
        let bottom = self.size.rows.saturating_sub(1);
        let target = self.cursor.row.saturating_add(n);
        let scrolled = usize::from(target.saturating_sub(bottom));
        let drained = scrolled.min(self.filled.len());
        self.filled.drain(..drained);
        self.cursor.row = target.min(bottom);
        Ok(())
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.writer.write_all(HIDE_CURSOR)
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.writer.write_all(SHOW_CURSOR)
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        Ok(Position {
            x: self.cursor.col,
            y: self.cursor.row,
        })
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        let Position { x, y } = position.into();
        let mut out = Vec::new();
        self.move_to(&mut out, y, x)?;
        self.writer.write_all(&out)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.clear_region(ClearType::All)
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        let sequence: &[u8] = match clear_type {
            ClearType::All => b"\x1b[2J",
            ClearType::AfterCursor => b"\x1b[J",
            ClearType::BeforeCursor => b"\x1b[1J",
            ClearType::CurrentLine => ERASE_LINE,
            ClearType::UntilNewLine => ERASE_TO_EOL,
        };
        let CursorPos { row, col } = self.cursor;
        match clear_type {
            ClearType::All => self.filled.clear(),
            ClearType::AfterCursor => {
                self.filled.truncate(usize::from(row).saturating_add(1));
                self.mark(row, col, self.size.cols, false);
            }
            ClearType::CurrentLine => self.mark(row, 0, self.size.cols, false),
            ClearType::UntilNewLine => self.mark(row, col, self.size.cols, false),
            ClearType::BeforeCursor => self.mark(row, 0, col.saturating_add(1), false),
        }
        self.writer.write_all(SGR_RESET)?;
        self.writer.write_all(sequence)
    }

    fn size(&self) -> io::Result<RatatuiSize> {
        Ok(RatatuiSize {
            width: self.size.cols,
            height: self.size.rows,
        })
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        Ok(WindowSize {
            columns_rows: self.size()?,
            pixels: RatatuiSize {
                width: 0,
                height: 0,
            },
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    fn backend(cols: u16, rows: u16) -> DeckBackend<Vec<u8>> {
        DeckBackend::new(Vec::new(), Size::new(cols, rows), CursorPos::default())
    }

    fn draw_buffer(backend: &mut DeckBackend<Vec<u8>>, buffer: &Buffer) -> String {
        let area = buffer.area;
        let cells = area
            .rows()
            .flat_map(Rect::columns)
            .filter_map(|pos| buffer.cell(pos).map(|cell| (pos.x, pos.y, cell)));
        backend.draw(cells).unwrap();
        String::from_utf8(std::mem::take(backend.writer_mut())).unwrap()
    }

    #[test]
    fn color_params_cover_all_color_kinds() {
        let fg = ColorLayer::Foreground;
        let bg = ColorLayer::Background;
        assert_eq!(color_params(Color::Reset, fg), "39");
        assert_eq!(color_params(Color::Reset, bg), "49");
        assert_eq!(color_params(Color::Black, fg), "30");
        assert_eq!(color_params(Color::Gray, fg), "37");
        assert_eq!(color_params(Color::DarkGray, fg), "90");
        assert_eq!(color_params(Color::White, bg), "107");
        assert_eq!(color_params(Color::LightCyan, bg), "106");
        assert_eq!(color_params(Color::Indexed(208), fg), "38;5;208");
        assert_eq!(color_params(Color::Rgb(1, 2, 3), bg), "48;2;1;2;3");
    }

    #[test]
    fn sgr_transition_is_minimal() {
        let mut out = Vec::new();
        let mut state = SgrState::DEFAULT;
        let bold_red = SgrState {
            fg: Color::Red,
            bg: Color::Reset,
            modifier: Modifier::BOLD,
        };
        state.transition(&mut out, bold_red).unwrap();
        assert_eq!(out, b"\x1b[1;31m");
        out.clear();
        state.transition(&mut out, bold_red).unwrap();
        assert_eq!(out, b"");
        let bold_italic_red = SgrState {
            modifier: Modifier::BOLD | Modifier::ITALIC,
            ..bold_red
        };
        state.transition(&mut out, bold_italic_red).unwrap();
        assert_eq!(out, b"\x1b[3m");
        out.clear();
        let underlined = SgrState {
            fg: Color::Red,
            bg: Color::Reset,
            modifier: Modifier::UNDERLINED,
        };
        state.transition(&mut out, underlined).unwrap();
        assert_eq!(out, b"\x1b[0;4;31m");
        out.clear();
        state.transition(&mut out, SgrState::DEFAULT).unwrap();
        assert_eq!(out, b"\x1b[0m");
    }

    #[test]
    fn every_modifier_has_its_own_code() {
        let mut out = Vec::new();
        let mut state = SgrState::DEFAULT;
        let target = SgrState {
            modifier: Modifier::BOLD
                | Modifier::DIM
                | Modifier::ITALIC
                | Modifier::UNDERLINED
                | Modifier::REVERSED
                | Modifier::CROSSED_OUT,
            ..SgrState::DEFAULT
        };
        state.transition(&mut out, target).unwrap();
        assert_eq!(out, b"\x1b[1;2;3;4;7;9m");
    }

    #[test]
    fn draw_trims_trailing_blanks_with_erase_to_eol() {
        let mut backend = backend(10, 2);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 10, 2));
        buffer.set_string(0, 0, "hi", Style::new());
        let bytes = draw_buffer(&mut backend, &buffer);
        assert_eq!(bytes, "\x1b[0m\x1b[1;1Hhi\x1b[K\x1b[2;1H\x1b[K");
    }

    #[test]
    fn draw_is_byte_deterministic() {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 12, 3));
        buffer.set_string(1, 1, "deck", Style::new().fg(Color::Rgb(10, 20, 30)));
        let first = draw_buffer(&mut backend(12, 3), &buffer);
        let second = draw_buffer(&mut backend(12, 3), &buffer);
        assert_eq!(first, second);
    }

    #[test]
    fn draw_skips_wide_char_continuation_cells() {
        let mut backend = backend(4, 1);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 4, 1));
        buffer.set_string(2, 0, "界", Style::new());
        let bytes = draw_buffer(&mut backend, &buffer);
        // The blank cell under the right half of the wide char must not erase it.
        assert_eq!(bytes, "\x1b[0m\x1b[1;1H  界");
    }

    #[test]
    fn draw_writes_interior_blanks_for_partial_diffs() {
        let mut backend = backend(10, 1);
        let text = Cell::new("x");
        backend
            .draw([(2_u16, 0_u16, &text), (3, 0, &text), (6, 0, &text)].into_iter())
            .unwrap();
        backend.writer_mut().clear();
        // Column 6 still holds content, so blanking 2..=3 must not erase to end of line.
        let blank = Cell::EMPTY;
        backend
            .draw([(2_u16, 0_u16, &blank), (3, 0, &blank)].into_iter())
            .unwrap();
        assert_eq!(backend.writer(), b"\x1b[0m\x1b[1;3H  ");
    }

    #[test]
    fn diff_that_blanks_a_row_tail_erases_with_one_sequence() {
        let mut backend = backend(20, 1);
        let text = Cell::new("x");
        backend
            .draw([(0_u16, 0_u16, &text), (1, 0, &text), (2, 0, &text)].into_iter())
            .unwrap();
        backend.writer_mut().clear();
        let blank = Cell::EMPTY;
        backend
            .draw([(1_u16, 0_u16, &blank), (2, 0, &blank)].into_iter())
            .unwrap();
        assert_eq!(backend.writer(), b"\x1b[0m\x1b[1;2H\x1b[K");
    }

    #[test]
    fn cursor_moves_are_clamped_and_tracked() {
        let mut backend = backend(5, 3);
        backend
            .set_cursor_position(Position { x: 50, y: 50 })
            .unwrap();
        assert_eq!(backend.cursor_pos(), CursorPos { row: 2, col: 4 });
        assert_eq!(
            backend.get_cursor_position().unwrap(),
            Position { x: 4, y: 2 }
        );
        assert_eq!(backend.writer(), b"\x1b[3;5H");
        assert_eq!(
            backend.window_size().unwrap().columns_rows,
            RatatuiSize::new(5, 3)
        );
    }

    #[test]
    fn append_lines_clamps_to_bottom_row() {
        let mut backend = backend(5, 3);
        backend.append_lines(5).unwrap();
        assert_eq!(backend.cursor_pos().row, 2);
        assert_eq!(backend.writer(), b"\n\n\n\n\n");
    }
}
