//! POSIX/Zsh-safe quoting for words placed in a submitted or edited command line,
//! plus the `Ctrl-T` seed word under the cursor.

use crate::proto::{ByteSpan, QuoteState};
use crate::syntax;

/// Quotes one shell word so Zsh reads it back as the same literal string.
///
/// Plain words pass through unchanged. Anything else is wrapped in single quotes, with
/// embedded single quotes written as `'\''`. Returns `None` for empty input and for input
/// containing control characters, since a newline would split the command line.
#[must_use]
pub fn quote_word(word: &str) -> Option<String> {
    if word.is_empty() || word.chars().any(char::is_control) {
        return None;
    }
    if word.chars().all(is_plain) {
        return Some(word.to_owned());
    }

    let mut quoted = String::with_capacity(word.len().saturating_add(2));
    quoted.push('\'');
    for ch in word.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    Some(quoted)
}

/// Builds `cd -- <dir>` for a directory path.
///
/// A leading `~` or `~/` stays unquoted so Zsh still expands it; the remainder is quoted.
/// Returns `None` when the path is empty or contains control characters.
pub(super) fn cd_command(path: &str) -> Option<String> {
    let (prefix, rest) = if path == "~" {
        ("~", "")
    } else if let Some(rest) = path.strip_prefix("~/") {
        ("~/", rest)
    } else {
        ("", path)
    };

    if rest.is_empty() {
        return if prefix.is_empty() {
            None
        } else {
            Some(format!("cd -- {prefix}"))
        };
    }

    let quoted = quote_word(rest)?;
    Some(format!("cd -- {prefix}{quoted}"))
}

/// Quotes one path for insertion into the editor so Zsh reads it back literally.
///
/// A leading `~` or `~/` stays unquoted so Zsh still expands it. A path starting
/// with `-` gets a `./` prefix so commands never parse it as an option. Returns
/// `None` for empty input and for input containing control characters.
///
/// ```
/// use zdeck_core::overlay::quote_for_insert;
///
/// assert_eq!(quote_for_insert("-rf").as_deref(), Some("./-rf"));
/// assert_eq!(quote_for_insert("my file").as_deref(), Some("'my file'"));
/// assert_eq!(quote_for_insert("~/a b").as_deref(), Some("~/'a b'"));
/// ```
#[must_use]
pub fn quote_for_insert(path: &str) -> Option<String> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    if path == "~" {
        return Some(path.to_owned());
    }
    if let Some(rest) = path.strip_prefix("~/") {
        if rest.is_empty() {
            return Some(path.to_owned());
        }
        let quoted = quote_word(rest)?;
        return Some(format!("~/{quoted}"));
    }
    if path.starts_with('-') {
        return quote_word(&format!("./{path}"));
    }
    quote_word(path)
}

/// A path prefix under the editor cursor that seeds the `Ctrl-T` file picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSeed {
    /// Directory part of the word as typed, ending in `/` (empty for the current directory).
    pub root: String,
    /// File-name part after the last `/`, used as the initial filter.
    pub query: String,
    /// Byte span of the whole word, replaced by the accepted paths.
    pub span: ByteSpan,
}

/// Derives a [`FileSeed`] from the word ending at `cursor`, when it looks like a path.
///
/// The word must end at the cursor (the next character is whitespace or the end of
/// the buffer), sit outside any quotes, contain only characters that need no shell
/// quoting, and look like a path: it contains `/` or starts with `.` or `~`. Anything else returns `None`
/// and the picker inserts at the cursor instead.
///
/// ```
/// use zdeck_core::overlay::file_seed;
///
/// let seed = file_seed("vim src/de", 10).unwrap();
/// assert_eq!((seed.root.as_str(), seed.query.as_str()), ("src/", "de"));
/// assert_eq!((seed.span.start, seed.span.end), (4, 10));
/// assert_eq!(file_seed("git commit", 10), None);
/// ```
#[must_use]
pub fn file_seed(text: &str, cursor: usize) -> Option<FileSeed> {
    let before = text.get(..cursor)?;
    let after = text.get(cursor..)?;
    if after.chars().next().is_some_and(|ch| !ch.is_whitespace()) {
        return None;
    }
    let start = before
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .and_then(|(index, ch)| index.checked_add(ch.len_utf8()))
        .unwrap_or(0);
    let word = before.get(start..)?;
    let safe = word
        .char_indices()
        .all(|(index, ch)| is_plain(ch) || (ch == '~' && index == 0) || is_plain_unicode(ch));
    let path_like = word.contains('/') || word.starts_with('.') || word.starts_with('~');
    if word.is_empty() || !safe || !path_like {
        return None;
    }
    // The shell must see the same word: no open quote, no escaped space joining it to
    // the previous word.
    let ctx = syntax::cursor_context(text, cursor);
    if ctx.in_quotes != QuoteState::None
        || ctx.replace_span.start != start
        || ctx.replace_span.end != cursor
    {
        return None;
    }
    let (root, query) = if word == "~" {
        (String::from("~/"), String::new())
    } else {
        match word.rfind('/') {
            Some(slash) => {
                let split = slash.checked_add(1)?;
                (word.get(..split)?.to_owned(), word.get(split..)?.to_owned())
            }
            None => (String::new(), word.to_owned()),
        }
    };
    Some(FileSeed {
        root,
        query,
        span: ByteSpan::new(start, cursor)?,
    })
}

/// Non-ASCII letters and digits, which Zsh reads literally in a bare word.
fn is_plain_unicode(ch: char) -> bool {
    !ch.is_ascii() && ch.is_alphanumeric()
}

/// Characters that Zsh never treats specially as a bare word.
///
/// `=` is excluded because Zsh expands a leading `=name` to a command path, and `~` is
/// excluded for tilde expansion. Glob and expansion characters are excluded as well.
const fn is_plain(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | '+' | ',' | ':' | '@' | '%')
}
