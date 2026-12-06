//! Display-width aware text helpers shared by the deck widgets.

use ratatui::buffer::Buffer;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use zdeck_core::{Role, StyledSpan};

use crate::theme::Theme;

/// Glyph appended when text is cut to fit its width.
pub const ELLIPSIS: &str = "…";

/// Display width of `text` in terminal cells.
pub fn text_width(text: &str) -> u16 {
    u16::try_from(UnicodeWidthStr::width(text)).unwrap_or(u16::MAX)
}

/// Display width of one character in terminal cells; control characters count as zero.
pub fn char_width(c: char) -> u16 {
    u16::try_from(UnicodeWidthChar::width(c).unwrap_or(0)).unwrap_or(0)
}

/// Total display width of a sequence of spans.
pub fn spans_width(spans: &[StyledSpan]) -> u16 {
    spans
        .iter()
        .fold(0, |acc, span| acc.saturating_add(text_width(&span.text)))
}

/// A span of `text` with the given role.
pub fn span(text: impl Into<String>, role: Role) -> StyledSpan {
    StyledSpan::new(text, role)
}

/// Cuts `spans` so their display width is at most `max`, ending a cut with an ellipsis.
///
/// Wide characters are never split: a character that would overflow is dropped whole.
pub fn fit_spans(spans: Vec<StyledSpan>, max: u16) -> Vec<StyledSpan> {
    if spans_width(&spans) <= max {
        return spans;
    }
    if max == 0 {
        return Vec::new();
    }

    let budget = max.saturating_sub(text_width(ELLIPSIS));
    let mut out = Vec::new();
    let mut used: u16 = 0;
    let mut last_role = Role::Default;
    for span in spans {
        last_role = span.role;
        let mut kept = String::new();
        let mut cut = false;
        for c in span.text.chars() {
            let width = char_width(c);
            if used.saturating_add(width) > budget {
                cut = true;
                break;
            }
            used = used.saturating_add(width);
            kept.push(c);
        }
        if !kept.is_empty() {
            out.push(StyledSpan::new(kept, span.role));
        }
        if cut {
            break;
        }
    }
    out.push(StyledSpan::new(ELLIPSIS, last_role));
    out
}

/// Converts styled spans into a Ratatui line using the theme's role styles.
pub fn to_line(spans: &[StyledSpan], theme: &Theme) -> Line<'static> {
    Line::from(
        spans
            .iter()
            .map(|span| Span::styled(span.text.clone(), theme.style(span.role)))
            .collect::<Vec<_>>(),
    )
}

/// Writes `spans` at `(x, y)` into `buf`, clipped to `max_width` cells.
pub fn draw_spans(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    spans: &[StyledSpan],
    max_width: u16,
    theme: &Theme,
) {
    let line = to_line(spans, theme);
    buf.set_line(x, y, &line, max_width);
}
