//! Editor view builder: highlighted buffer lines, cursor position, and vertical scrolling.

use crate::editor::Editor;
use crate::proto::{EditorView, HighlightSpan, Role, StyledLine, StyledSpan};

/// Label drawn before every continuation line of a multiline command.
pub(super) const CONTINUATION_PREFIX: &str = "· ";

/// Builds the render-ready [`EditorView`] for the prompt buffer.
///
/// Highlight spans may cross `\n` boundaries. They are split so that every
/// buffer line becomes one [`StyledLine`], and an empty buffer still yields one
/// empty line. When the buffer has more than `max_lines` lines, the view shows
/// the window that keeps the cursor visible, scrolled to the bottom edge when
/// the cursor is past it. `cursor_row` is relative to the returned window.
#[must_use]
pub fn build_editor_view(
    editor: &Editor,
    spans: &[HighlightSpan],
    ghost_suffix: Option<String>,
    prompt_error: bool,
    max_lines: u16,
) -> EditorView {
    let lines = highlighted_lines(editor.text(), spans);
    let (cursor_line, cursor_col) = editor.cursor_row_col();

    let visible = usize::from(max_lines.max(1));
    let cursor_index = usize::from(cursor_line);
    // Zero while the cursor fits in the window, otherwise the first visible line.
    let offset = cursor_index.saturating_add(1).saturating_sub(visible);
    let cursor_row = cursor_index.saturating_sub(offset);

    EditorView {
        lines: lines.into_iter().skip(offset).take(visible).collect(),
        cursor_row: u16::try_from(cursor_row).unwrap_or(u16::MAX),
        cursor_col,
        ghost_suffix,
        prompt_error,
        continuation_prefix: CONTINUATION_PREFIX.to_owned(),
    }
}

/// Splits `text` into one [`StyledLine`] per `\n`-separated line, applying `spans`.
///
/// Gaps between spans are emitted as [`Role::Default`]. Spans that overlap an
/// earlier span, leave the input, or fall off a UTF-8 boundary are skipped, so
/// no text is dropped. Adjacent pieces with the same role share one span. The
/// result always holds at least one line.
pub(super) fn highlighted_lines(text: &str, spans: &[HighlightSpan]) -> Vec<StyledLine> {
    let mut builder = LineBuilder::new();
    let mut pos = 0_usize;

    for highlight in spans {
        let start = highlight.span.start.max(pos);
        let end = highlight.span.end.min(text.len());
        if start >= end {
            continue;
        }

        if start > pos {
            let Some(gap) = text.get(pos..start) else {
                continue;
            };
            builder.push(gap, Role::Default);
            pos = start;
        }

        if let Some(piece) = text.get(start..end) {
            builder.push(piece, highlight.role);
            pos = end;
        }
    }

    if let Some(rest) = text.get(pos..) {
        builder.push(rest, Role::Default);
    }

    builder.finish()
}

/// Accumulates styled pieces into lines, starting a new line at every `\n`.
struct LineBuilder {
    lines: Vec<Vec<StyledSpan>>,
}

impl LineBuilder {
    fn new() -> Self {
        Self {
            lines: vec![Vec::new()],
        }
    }

    fn push(&mut self, text: &str, role: Role) {
        for (index, piece) in text.split('\n').enumerate() {
            if index > 0 {
                self.lines.push(Vec::new());
            }
            if piece.is_empty() {
                continue;
            }
            if let Some(line) = self.lines.last_mut() {
                match line.last_mut() {
                    Some(last) if last.role == role => last.text.push_str(piece),
                    _ => line.push(StyledSpan::new(piece, role)),
                }
            }
        }
    }

    fn finish(self) -> Vec<StyledLine> {
        self.lines.into_iter().map(StyledLine::new).collect()
    }
}
