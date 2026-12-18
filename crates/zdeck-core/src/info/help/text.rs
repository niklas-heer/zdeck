//! Small text helpers shared by the help parser: tokens, gaps, names, and sentences.
//!
//! Every helper works on `&str` through char-boundary-safe APIs, so none of
//! them can panic on multi-byte input.

/// Longest subcommand, flag, or positional name kept, in bytes.
pub(super) const MAX_NAME_BYTES: usize = 64;

/// Most tokens read from the left column of one row.
pub(super) const MAX_ROW_TOKENS: usize = 32;

/// How a token was separated from the token before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sep {
    /// The first token of the text.
    Start,
    /// Whitespace only.
    Space,
    /// A list separator: `,` or `|`, possibly with whitespace around it.
    List,
}

/// One whitespace- or list-separated token; brackets keep their contents together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Token<'a> {
    /// The token text.
    pub(super) text: &'a str,
    /// Byte offset of the token in the tokenized text.
    pub(super) start: usize,
    /// Separator before the token.
    pub(super) sep: Sep,
}

/// Splits `text` on whitespace, `,` and `|`, keeping `[..]`, `<..>`, `{..}` and
/// `(..)` groups whole. Reads at most `limit` tokens.
pub(super) fn tokenize(text: &str, limit: usize) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    let mut depth: usize = 0;
    let mut pending = Sep::Start;
    for (index, c) in text.char_indices() {
        if tokens.len() >= limit {
            return tokens;
        }
        let separator = c.is_whitespace() || c == ',' || c == '|';
        if start.is_none() {
            if separator {
                if !tokens.is_empty() {
                    pending = if c.is_whitespace() && pending != Sep::List {
                        Sep::Space
                    } else {
                        Sep::List
                    };
                }
                continue;
            }
            start = Some(index);
        }
        match c {
            '[' | '<' | '{' | '(' => depth = depth.saturating_add(1),
            ']' | '>' | '}' | ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0
            && separator
            && let Some(begin) = start.take()
        {
            if let Some(token) = text.get(begin..index) {
                tokens.push(Token {
                    text: token,
                    start: begin,
                    sep: pending,
                });
            }
            pending = if c.is_whitespace() {
                Sep::Space
            } else {
                Sep::List
            };
        }
    }
    if let Some(begin) = start
        && tokens.len() < limit
        && let Some(token) = text.get(begin..)
    {
        tokens.push(Token {
            text: token,
            start: begin,
            sep: pending,
        });
    }
    tokens
}

/// Returns the number of leading spaces and the rest of `line`.
pub(super) fn indent_of(line: &str) -> (usize, &str) {
    let rest = line.trim_start_matches(' ');
    let indent = char_count(line.get(..line.len().saturating_sub(rest.len())));
    (indent, rest)
}

/// Counts the characters of an optional slice.
pub(super) fn char_count(text: Option<&str>) -> usize {
    text.map_or(0, |t| t.chars().count())
}

/// Cuts `text` to at most `max` bytes on a character boundary.
pub(super) fn truncate(text: &str, max: usize) -> &str {
    text.get(..text.floor_char_boundary(max)).unwrap_or(text)
}

/// Joins `text`'s words with single spaces.
pub(super) fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Cuts `line` at its first run of three or more spaces (a second column such
/// as ASCII art beside a prose paragraph).
pub(super) fn cut_wide_gap(line: &str) -> &str {
    line.find("   ")
        .and_then(|at| line.get(..at))
        .unwrap_or(line)
        .trim_end()
}

/// Returns the first sentence of collapsed `text`: up to the first `.` that is
/// followed by a space and an uppercase letter, or all of it.
pub(super) fn first_sentence(text: &str) -> &str {
    for (index, c) in text.char_indices() {
        if c != '.' {
            continue;
        }
        let after = text.get(index.saturating_add(1)..).unwrap_or("");
        let next = after.strip_prefix(' ').and_then(|rest| rest.chars().next());
        if next.is_some_and(char::is_uppercase) {
            return text.get(..=index).unwrap_or(text);
        }
    }
    text
}

/// Turns raw row text into a one-line description: first sentence, bounded.
pub(super) fn description(raw: &str) -> Option<String> {
    let collapsed = collapse(raw);
    let sentence = truncate(first_sentence(&collapsed), super::MAX_DESCRIPTION_BYTES).trim();
    (!sentence.is_empty()).then(|| sentence.to_owned())
}

/// Removes a trailing `...` or `…`, reporting whether one was present.
pub(super) fn strip_ellipsis(text: &str) -> (&str, bool) {
    text.strip_suffix("...")
        .or_else(|| text.strip_suffix('…'))
        .map_or((text, false), |rest| (rest.trim_end(), true))
}

/// Returns the inside of `text` if it is wrapped in `open` … `close`.
pub(super) fn unwrap_pair(text: &str, open: char, close: char) -> Option<&str> {
    text.strip_prefix(open)?.strip_suffix(close)
}

/// Whether `name` is a plausible subcommand name: `^[A-Za-z0-9][A-Za-z0-9._:+-]*$`.
pub(super) fn is_command_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= MAX_NAME_BYTES
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '+' | '-'))
}

/// Whether `name` is a plausible positional placeholder name.
pub(super) fn is_positional_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= MAX_NAME_BYTES
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '+')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '+' | '-'))
}

/// Whether `word` is written as an uppercase placeholder such as `FILE` or `KEY=VALUE`.
pub(super) fn is_upper_placeholder(word: &str) -> bool {
    word.chars().any(|c| c.is_ascii_uppercase())
        && !word.chars().any(char::is_lowercase)
        && word.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '=' | '.' | ':' | '/' | '@')
        })
}

/// Whether `word` is a plain identifier such as `string` or `path-or-name`.
pub(super) fn is_identifier(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next().is_some_and(char::is_alphabetic)
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
}

/// Whether the trimmed row text starts with a flag spelling such as `-a`,
/// `--all`, or `-?`.
pub(super) fn starts_flag(text: &str) -> bool {
    let mut chars = text.chars();
    if chars.next() != Some('-') {
        return false;
    }
    match chars.next() {
        Some('-') => chars.next().is_some_and(|c| c.is_ascii_alphanumeric()),
        Some(c) => is_short_flag_char(c),
        None => false,
    }
}

/// Whether `c` can be a one-character flag name, as in `-a`, `-1`, `-?`, or
/// ripgrep's `-.`.
pub(super) const fn is_short_flag_char(c: char) -> bool {
    c.is_ascii_graphic()
        && !matches!(
            c,
            '-' | '[' | ']' | '<' | '>' | '{' | '}' | '(' | ')' | '=' | ',' | '|' | '/'
        )
}

/// Whether a line reads like a usage synopsis, such as `npm <command>` or
/// `systemctl [OPTION…] COMMAND …`, rather than prose.
pub(super) fn looks_like_usage(text: &str) -> bool {
    let text = strip_prompt(text);
    let mut words = text.split_whitespace();
    words.next().is_some_and(is_command_name)
        && words.any(|w| w.starts_with('[') || w.starts_with('<') || w.starts_with('{'))
}

/// Removes a leading shell prompt marker (`$ ` or `> `).
pub(super) fn strip_prompt(text: &str) -> &str {
    text.strip_prefix('$')
        .or_else(|| text.strip_prefix('>'))
        .map_or(text, str::trim_start)
}

/// Whether a line is a version banner such as `ripgrep 16.0.0` or `BusyBox v1.36.1`.
pub(super) fn looks_like_banner(text: &str) -> bool {
    text.split_whitespace().take(3).any(|word| {
        let word = word.rsplit('/').next().unwrap_or(word);
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
        let word = word
            .strip_prefix('v')
            .or_else(|| word.strip_prefix('V'))
            .unwrap_or(word);
        let mut parts = word.split('.');
        let major = parts.next().unwrap_or("");
        let minor = parts.next().unwrap_or("");
        !major.is_empty()
            && major.chars().all(|c| c.is_ascii_digit())
            && minor.chars().next().is_some_and(|c| c.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_keeps_brackets_and_reports_list_separators() {
        let tokens = tokenize("-c, --config <KEY=VALUE|PATH> [a b]", 8);
        let texts: Vec<_> = tokens.iter().map(|t| t.text).collect();
        assert_eq!(texts, ["-c", "--config", "<KEY=VALUE|PATH>", "[a b]"]);
        assert_eq!(tokens[1].sep, Sep::List);
        assert_eq!(tokens[2].sep, Sep::Space);
    }

    #[test]
    fn first_sentence_ignores_abbreviations() {
        assert_eq!(
            first_sentence("Use e.g. this. Then that."),
            "Use e.g. this."
        );
        assert_eq!(first_sentence("no stop here"), "no stop here");
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("ééé", 3), "é");
        assert_eq!(truncate("abc", 10), "abc");
    }

    #[test]
    fn banners_and_usage_lines_are_recognized() {
        assert!(looks_like_banner("ripgrep 16.0.0"));
        assert!(looks_like_banner(
            "BusyBox v1.36.1 (2023-01-01) multi-call binary."
        ));
        assert!(!looks_like_banner("Run Python programs"));
        assert!(looks_like_usage("> systemctl [OPTION…] COMMAND …"));
        assert!(!looks_like_usage("Grok Build TUI"));
    }
}
