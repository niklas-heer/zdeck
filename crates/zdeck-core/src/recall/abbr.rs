//! Fish-style abbreviations expanded when `Space` follows a command word.

use std::collections::BTreeMap;

use crate::proto::{ByteSpan, CursorPositionKind, QuoteState};
use crate::syntax;

/// Returns the span of the command-position word ending at `cursor` and its
/// expansion, when that exact word is a configured abbreviation.
///
/// The word must sit in command position (first word of the buffer or right
/// after `|`, `&&`, `||`, or `;`), be unquoted, and end at the cursor. Only
/// `Space` triggers expansion, so `Enter` always submits the visible buffer.
///
/// ```
/// use std::collections::BTreeMap;
/// use zdeck_core::ByteSpan;
/// use zdeck_core::recall::abbr_expansion;
///
/// let abbrs = BTreeMap::from([("gs".to_owned(), "git status".to_owned())]);
/// assert_eq!(
///     abbr_expansion("ls && gs", 8, &abbrs),
///     Some((ByteSpan { start: 6, end: 8 }, "git status")),
/// );
/// assert_eq!(abbr_expansion("echo gs", 7, &abbrs), None);
/// ```
#[must_use]
pub fn abbr_expansion<'a>(
    text: &str,
    cursor: usize,
    abbrs: &'a BTreeMap<String, String>,
) -> Option<(ByteSpan, &'a str)> {
    if abbrs.is_empty() || !text.is_char_boundary(cursor) {
        return None;
    }
    let ctx = syntax::cursor_context(text, cursor);
    if ctx.position_kind != CursorPositionKind::CommandPosition
        || ctx.in_quotes != QuoteState::None
        || ctx.replace_span.end != cursor
        || ctx.replace_span.start >= cursor
    {
        return None;
    }
    let ends_word = text
        .get(cursor..)
        .and_then(|rest| rest.chars().next())
        .is_none_or(char::is_whitespace);
    if !ends_word {
        return None;
    }
    let word = text.get(ctx.replace_span.start..ctx.replace_span.end)?;
    abbrs
        .get(word)
        .map(|expansion| (ctx.replace_span, expansion.as_str()))
}
