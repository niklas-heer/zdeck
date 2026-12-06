//! POSIX/Zsh-safe quoting for words placed in a submitted command line.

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

/// Characters that Zsh never treats specially as a bare word.
///
/// `=` is excluded because Zsh expands a leading `=name` to a command path, and `~` is
/// excluded for tilde expansion. Glob and expansion characters are excluded as well.
const fn is_plain(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | '+' | ',' | ':' | '@' | '%')
}
