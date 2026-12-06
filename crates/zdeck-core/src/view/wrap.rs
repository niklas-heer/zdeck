//! Soft-wrapping of editor lines to the terminal width.
//!
//! Every editor row starts with a two-cell prompt (`❯ `) or continuation
//! (`· `) prefix, so a buffer line wraps once its text exceeds the remaining
//! width. Wrapping happens between grapheme clusters, measured in terminal
//! cells, so wide CJK and emoji graphemes are never split and never straddle
//! the right edge. Span roles carry over unchanged onto each visual row.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::proto::{EditorView, StyledLine, StyledSpan};

/// Cells taken by the prompt or continuation prefix at the start of every editor row.
pub const PROMPT_PREFIX_CELLS: u16 = 2;

/// Soft-wraps `editor` so no visual row is wider than `cols` minus the prompt prefix.
///
/// `cursor_row` and `cursor_col` are remapped onto the wrapped rows. When the
/// cursor sits at the end of a line that exactly fills the width, an empty row
/// is added so the cursor stays inside the terminal. The result is then
/// windowed to `max_lines` visual rows, keeping the cursor row visible at the
/// bottom edge when it would fall below the window.
///
/// ```
/// use zdeck_core::proto::{EditorView, StyledLine};
/// use zdeck_core::view::wrap_editor_view;
///
/// let editor = EditorView {
///     lines: vec![StyledLine::plain("abcdefgh")],
///     cursor_col: 8,
///     ..EditorView::default()
/// };
/// // Six columns leave four cells after the two-cell prompt.
/// let wrapped = wrap_editor_view(editor, 6, 8);
/// let rows: Vec<String> = wrapped
///     .lines
///     .iter()
///     .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
///     .collect();
/// assert_eq!(rows, ["abcd", "efgh", ""]);
/// assert_eq!((wrapped.cursor_row, wrapped.cursor_col), (2, 0));
/// ```
#[must_use]
pub fn wrap_editor_view(editor: EditorView, cols: u16, max_lines: u16) -> EditorView {
    let width = usize::from(cols.saturating_sub(PROMPT_PREFIX_CELLS).max(1));
    let cursor_line = usize::from(editor.cursor_row);
    let cursor_col = usize::from(editor.cursor_col);

    let mut rows: Vec<StyledLine> = Vec::with_capacity(editor.lines.len());
    let mut cursor: Option<(usize, usize)> = None;
    for (index, line) in editor.lines.iter().enumerate() {
        let goal = (index == cursor_line).then_some(cursor_col);
        let wrapped = wrap_line(line, width, goal);
        if let Some((row, col)) = wrapped.cursor {
            cursor = Some((rows.len().saturating_add(row), col));
        }
        rows.extend(wrapped.rows);
    }
    if rows.is_empty() {
        rows.push(StyledLine::new(Vec::new()));
    }
    let last_row = rows.len().saturating_sub(1);
    let (cursor_row, cursor_col) =
        cursor.unwrap_or_else(|| (cursor_line.min(last_row), cursor_col));

    let visible = usize::from(max_lines.max(1));
    // Zero while the cursor fits in the window, otherwise the first visible row.
    let offset = cursor_row.saturating_add(1).saturating_sub(visible);

    EditorView {
        lines: rows.into_iter().skip(offset).take(visible).collect(),
        cursor_row: saturate(cursor_row.saturating_sub(offset)),
        cursor_col: saturate(cursor_col),
        ..editor
    }
}

/// Visual rows of one buffer line and the cursor's place among them.
struct WrappedLine {
    rows: Vec<StyledLine>,
    /// `(row, column)` of the cursor, when `goal` asked for it.
    cursor: Option<(usize, usize)>,
}

/// Wraps one buffer line to `width` cells and locates display column `goal` in it.
fn wrap_line(line: &StyledLine, width: usize, goal: Option<usize>) -> WrappedLine {
    let text: String = line.spans.iter().map(|span| span.text.as_str()).collect();
    let mut breaks = Vec::new();
    let mut row = 0_usize;
    let mut col = 0_usize;
    let mut logical = 0_usize;
    let mut cursor = None;

    for (offset, grapheme) in text.grapheme_indices(true) {
        let cells = UnicodeWidthStr::width(grapheme);
        // A grapheme wider than a whole row still gets a row of its own.
        if col > 0 && col.saturating_add(cells) > width {
            breaks.push(offset);
            row = row.saturating_add(1);
            col = 0;
        }
        if cursor.is_none() && goal.is_some_and(|goal| logical >= goal) {
            cursor = Some((row, col));
        }
        col = col.saturating_add(cells);
        logical = logical.saturating_add(cells);
    }

    if cursor.is_none() && goal.is_some() {
        // The cursor is past the last grapheme. A full row pushes it onto a new one.
        if col > 0 && col >= width {
            breaks.push(text.len());
            row = row.saturating_add(1);
            col = 0;
        }
        cursor = Some((row, col));
    }

    WrappedLine {
        rows: split_rows(&line.spans, &breaks, text.len()),
        cursor,
    }
}

/// Cuts `spans` at the byte offsets in `breaks`, keeping each piece's role.
fn split_rows(spans: &[StyledSpan], breaks: &[usize], total: usize) -> Vec<StyledLine> {
    let mut bounds = Vec::with_capacity(breaks.len().saturating_add(2));
    bounds.push(0);
    bounds.extend_from_slice(breaks);
    bounds.push(total);

    bounds
        .windows(2)
        .filter_map(|pair| match *pair {
            [start, end] => Some(row_between(spans, start, end)),
            _ => None,
        })
        .collect()
}

/// Collects the parts of `spans` that fall inside bytes `start..end` of the joined line.
fn row_between(spans: &[StyledSpan], start: usize, end: usize) -> StyledLine {
    let mut pieces = Vec::new();
    let mut span_start = 0_usize;
    for span in spans {
        let span_end = span_start.saturating_add(span.text.len());
        let low = start.max(span_start);
        let high = end.min(span_end);
        if low < high
            && let Some(piece) = span
                .text
                .get(low.saturating_sub(span_start)..high.saturating_sub(span_start))
        {
            pieces.push(StyledSpan::new(piece, span.role));
        }
        span_start = span_end;
    }
    StyledLine::new(pieces)
}

fn saturate(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}
