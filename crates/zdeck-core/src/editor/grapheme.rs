//! Grapheme, line, and display-column helpers over a UTF-8 buffer.
//!
//! Every helper works on byte offsets and never slices a string with an
//! unchecked range. Offsets returned by these helpers always lie on extended
//! grapheme cluster boundaries of the full text.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Shell punctuation that separates path or word segments for Alt+Backspace.
const SEGMENT_SEPARATORS: &[char] = &[
    '/', '|', '&', ';', '<', '>', '(', ')', '{', '}', '[', ']', '$', '\'', '"', '`', '=', ':', ',',
    '@',
];

/// Coarse classification of a grapheme for word movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Whitespace, including newlines.
    Space,
    /// Alphanumeric, underscore, or any non-ASCII non-whitespace grapheme.
    Word,
    /// ASCII punctuation and symbols.
    Punct,
}

/// Classifies a grapheme by its first scalar value.
#[must_use]
pub fn classify(grapheme: &str) -> Class {
    match grapheme.chars().next() {
        None => Class::Space,
        Some(ch) if ch.is_whitespace() => Class::Space,
        Some(ch) if ch.is_alphanumeric() || ch == '_' || !ch.is_ascii() => Class::Word,
        Some(_) => Class::Punct,
    }
}

/// Returns whether `grapheme` is whitespace (a shell word separator).
#[must_use]
pub fn is_space(grapheme: &str) -> bool {
    classify(grapheme) == Class::Space
}

/// Returns whether `grapheme` separates path segments (whitespace, `/`, or shell punctuation).
#[must_use]
pub fn is_segment_separator(grapheme: &str) -> bool {
    grapheme
        .chars()
        .next()
        .is_none_or(|ch| ch.is_whitespace() || SEGMENT_SEPARATORS.contains(&ch))
}

/// Iterates every grapheme boundary of `text`, including `0` and `text.len()`.
fn boundaries(text: &str) -> impl Iterator<Item = usize> + '_ {
    text.grapheme_indices(true)
        .map(|(index, _)| index)
        .chain(std::iter::once(text.len()))
}

/// Returns whether `pos` is a grapheme boundary of `text`.
#[must_use]
pub fn is_boundary(text: &str, pos: usize) -> bool {
    boundaries(text).any(|boundary| boundary == pos)
}

/// Returns the largest boundary strictly before `pos`, or `0`.
#[must_use]
pub fn prev_boundary(text: &str, pos: usize) -> usize {
    boundaries(text)
        .take_while(|&boundary| boundary < pos)
        .last()
        .unwrap_or(0)
}

/// Returns the smallest boundary strictly after `pos`, or `text.len()`.
#[must_use]
pub fn next_boundary(text: &str, pos: usize) -> usize {
    boundaries(text)
        .find(|&boundary| boundary > pos)
        .unwrap_or(text.len())
}

/// Returns the largest boundary at or before `pos`.
#[must_use]
pub fn floor_boundary(text: &str, pos: usize) -> usize {
    boundaries(text)
        .take_while(|&boundary| boundary <= pos)
        .last()
        .unwrap_or(0)
}

/// Returns the smallest boundary at or after `pos`, or `text.len()`.
#[must_use]
pub fn ceil_boundary(text: &str, pos: usize) -> usize {
    boundaries(text)
        .find(|&boundary| boundary >= pos)
        .unwrap_or(text.len())
}

/// Returns the byte offset of the first character of the line containing `pos`.
#[must_use]
pub fn line_start(text: &str, pos: usize) -> usize {
    text.get(..pos)
        .and_then(|prefix| prefix.rfind('\n'))
        .map_or(0, |newline| newline.saturating_add(1))
}

/// Returns the grapheme boundary at the end of the line containing `pos`.
///
/// The returned offset excludes the line terminator, including a `\r\n` pair
/// (which is a single grapheme cluster).
#[must_use]
pub fn line_end(text: &str, pos: usize) -> usize {
    let raw = text
        .get(pos..)
        .and_then(|suffix| suffix.find('\n'))
        .map_or(text.len(), |newline| pos.saturating_add(newline));
    floor_boundary(text, raw)
}

/// Returns the display width of a single grapheme cluster.
#[must_use]
pub fn grapheme_width(grapheme: &str) -> usize {
    UnicodeWidthStr::width(grapheme)
}

/// Returns the display width of `text[start..end]`, summed per grapheme.
#[must_use]
pub fn display_width(text: &str, start: usize, end: usize) -> usize {
    text.get(start..end).map_or(0, |segment| {
        segment
            .graphemes(true)
            .map(grapheme_width)
            .fold(0, usize::saturating_add)
    })
}

/// Returns the furthest boundary in `text[start..end]` whose display column does not exceed `goal`.
///
/// A wide grapheme that would straddle `goal` is never entered.
#[must_use]
pub fn offset_for_column(text: &str, start: usize, end: usize, goal: usize) -> usize {
    let Some(segment) = text.get(start..end) else {
        return start;
    };
    let mut column = 0_usize;
    let mut offset = start;
    for (index, grapheme) in segment.grapheme_indices(true) {
        let next_column = column.saturating_add(grapheme_width(grapheme));
        if next_column > goal {
            break;
        }
        column = next_column;
        offset = start.saturating_add(index).saturating_add(grapheme.len());
    }
    offset
}

/// Scans backward from `pos` while `keep` accepts the grapheme before the scan point.
#[must_use]
pub fn skip_back(text: &str, pos: usize, mut keep: impl FnMut(&str) -> bool) -> usize {
    let before: Vec<(usize, &str)> = text
        .grapheme_indices(true)
        .take_while(|&(index, _)| index < pos)
        .collect();
    let mut result = pos;
    for (index, grapheme) in before.into_iter().rev() {
        if !keep(grapheme) {
            break;
        }
        result = index;
    }
    result
}

/// Scans forward from `pos` while `keep` accepts the grapheme after the scan point.
#[must_use]
pub fn skip_forward(text: &str, pos: usize, mut keep: impl FnMut(&str) -> bool) -> usize {
    let mut result = pos;
    for (index, grapheme) in text
        .grapheme_indices(true)
        .skip_while(|&(index, _)| index < pos)
    {
        if !keep(grapheme) {
            break;
        }
        result = index.saturating_add(grapheme.len());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_is_one_grapheme_and_line_end_stops_before_it() {
        let text = "ab\r\ncd";
        assert!(!is_boundary(text, 3));
        assert_eq!(line_end(text, 0), 2);
        assert_eq!(line_start(text, 6), 4);
        assert_eq!(next_boundary(text, 2), 4);
        assert_eq!(prev_boundary(text, 4), 2);
    }

    #[test]
    fn combining_marks_and_zwj_sequences_snap_to_cluster_edges() {
        let text = "e\u{301}x👨\u{200d}👩\u{200d}👧";
        assert_eq!(next_boundary(text, 0), 3);
        assert_eq!(floor_boundary(text, 1), 0);
        assert_eq!(ceil_boundary(text, 1), 3);
        assert_eq!(ceil_boundary(text, 6), text.len());
        assert_eq!(floor_boundary(text, 6), 4);
    }

    #[test]
    fn column_mapping_never_enters_a_wide_grapheme() {
        let text = "a中b";
        assert_eq!(display_width(text, 0, text.len()), 4);
        assert_eq!(offset_for_column(text, 0, text.len(), 0), 0);
        assert_eq!(offset_for_column(text, 0, text.len(), 1), 1);
        assert_eq!(offset_for_column(text, 0, text.len(), 2), 1);
        assert_eq!(offset_for_column(text, 0, text.len(), 3), 4);
        assert_eq!(offset_for_column(text, 0, text.len(), 99), text.len());
    }

    #[test]
    fn classification_covers_space_word_and_punct() {
        assert_eq!(classify("\n"), Class::Space);
        assert_eq!(classify("x"), Class::Word);
        assert_eq!(classify("中"), Class::Word);
        assert_eq!(classify("-"), Class::Punct);
        assert!(is_segment_separator("/"));
        assert!(is_segment_separator(" "));
        assert!(!is_segment_separator("."));
    }
}
