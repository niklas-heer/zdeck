//! Turns raw captured terminal output into plain text lines.
//!
//! Help text captured from a pseudo-terminal or a man-style formatter may carry
//! ANSI/OSC escape sequences, backspace overstrike (`N\bN` for bold, `_\bX` for
//! underline), carriage returns, tabs, and stray control characters. This pass
//! removes all of them so later stages only see printable characters and spaces.

use std::iter::Peekable;
use std::str::Chars;

/// Width of a tab stop when expanding tabs to spaces.
const TAB_WIDTH: usize = 8;

/// Normalizes `text` and splits it into lines without trailing whitespace.
///
/// The output contains no control characters: escape sequences are dropped,
/// overstrike keeps the last character typed in a cell, tabs become spaces up to
/// the next multiple of [`TAB_WIDTH`], and other control or invisible format
/// characters are removed.
pub(super) fn normalize(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut column: usize = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => {
                lines.push(finish_line(&mut line));
                column = 0;
            }
            '\u{1b}' => skip_escape(&mut chars),
            '\u{9b}' => skip_until_final(&mut chars),
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => skip_string(&mut chars),
            '\u{8}' => {
                if line.pop().is_some() {
                    column = column.saturating_sub(1);
                }
            }
            '\t' => {
                let used = column.checked_rem(TAB_WIDTH).unwrap_or(0);
                let fill = TAB_WIDTH.saturating_sub(used);
                line.extend(std::iter::repeat_n(' ', fill));
                column = column.saturating_add(fill);
            }
            c if c.is_control() || is_invisible_format(c) => {}
            c => {
                line.push(c);
                column = column.saturating_add(1);
            }
        }
    }
    if !line.is_empty() {
        lines.push(finish_line(&mut line));
    }
    lines
}

/// Takes the finished line out of `line`, trimming trailing whitespace.
fn finish_line(line: &mut String) -> String {
    let trimmed_len = line.trim_end().len();
    line.truncate(trimmed_len);
    std::mem::take(line)
}

/// Whether `c` is an invisible formatting character that could hide or reorder
/// text (zero-width spaces, bidirectional overrides, byte-order marks).
const fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
    )
}

/// Skips the rest of an escape sequence after `ESC`.
fn skip_escape(chars: &mut Peekable<Chars<'_>>) {
    match chars.peek().copied() {
        Some('[') => {
            chars.next();
            skip_until_final(chars);
        }
        Some(']' | 'P' | 'X' | '^' | '_') => {
            chars.next();
            skip_string(chars);
        }
        Some(c) if ('\u{20}'..='\u{2f}').contains(&c) => {
            // `ESC ( B` and friends: intermediate bytes, then one final byte.
            while chars
                .next_if(|c| ('\u{20}'..='\u{2f}').contains(c))
                .is_some()
            {}
            chars.next_if(|c| *c != '\n');
        }
        Some('\n') | None => {}
        Some(_) => {
            chars.next();
        }
    }
}

/// Skips a CSI sequence's parameters and its final byte (`@` through `~`).
/// Stops early at a newline so a malformed sequence cannot swallow the text.
fn skip_until_final(chars: &mut Peekable<Chars<'_>>) {
    while let Some(c) = chars.next_if(|c| *c != '\n') {
        if ('\u{40}'..='\u{7e}').contains(&c) {
            return;
        }
    }
}

/// Skips an OSC/DCS-style string up to `BEL`, `ESC \`, or `ST`, stopping early
/// at a newline.
fn skip_string(chars: &mut Peekable<Chars<'_>>) {
    while let Some(c) = chars.next_if(|c| *c != '\n') {
        match c {
            '\u{7}' | '\u{9c}' => return,
            '\u{1b}' => {
                chars.next_if_eq(&'\\');
                return;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn strips_sgr_osc_and_overstrike() {
        let raw = "\u{1b}[1mBold\u{1b}[0m \u{1b}]8;;https://x\u{7}link\u{1b}]8;;\u{1b}\\ N\u{8}NA\u{8}A_\u{8}x\r\n";
        assert_eq!(normalize(raw), ["Bold link NAx"]);
    }

    #[test]
    fn expands_tabs_to_stops() {
        assert_eq!(normalize("ab\tc\n\td"), ["ab      c", "        d"]);
    }

    #[test]
    fn unterminated_escape_stops_at_newline() {
        assert_eq!(normalize("a\u{1b}[12;\nnext"), ["a", "next"]);
    }
}
