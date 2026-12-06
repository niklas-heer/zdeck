//! Display-width aware text helpers for the overlay: control-character cleanup and
//! truncation that never splits a wide character.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Glyph that marks a cut at the end of truncated text.
const ELLIPSIS: &str = "…";

/// Display width of `text` in terminal cells.
pub(super) fn text_width(text: &str) -> u16 {
    u16::try_from(UnicodeWidthStr::width(text)).unwrap_or(u16::MAX)
}

/// Display width of one character in terminal cells; control characters count as zero.
fn char_width(c: char) -> u16 {
    u16::try_from(UnicodeWidthChar::width(c).unwrap_or(0)).unwrap_or(0)
}

/// Replaces control characters (tabs, newlines) with spaces so each value fits one cell row.
pub(super) fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Cuts `text` to at most `max` cells, ending a cut with an ellipsis.
///
/// A wide character that would overflow is dropped whole.
pub(super) fn fit_text(text: &str, max: u16) -> String {
    if text_width(text) <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }

    let budget = max.saturating_sub(text_width(ELLIPSIS));
    let mut out = String::new();
    let mut used: u16 = 0;
    for c in text.chars() {
        let width = char_width(c);
        if used.saturating_add(width) > budget {
            break;
        }
        used = used.saturating_add(width);
        out.push(c);
    }
    out.push_str(ELLIPSIS);
    out
}

/// Keeps the end of `text` that fits in `max` cells, so a cursor placed after it stays visible.
///
/// A wide character that would overflow at the front is dropped whole.
pub(super) fn tail_fit(text: &str, max: u16) -> String {
    let mut kept = Vec::new();
    let mut used: u16 = 0;
    for c in text.chars().rev() {
        let width = char_width(c);
        if used.saturating_add(width) > max {
            break;
        }
        used = used.saturating_add(width);
        kept.push(c);
    }
    kept.iter().rev().collect()
}
