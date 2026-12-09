//! Pure extraction of glob patterns and variable names for X-Ray previews.

use super::lex;
use super::{MAX_GLOBS, MAX_VARS, is_valid_var_name};

/// Unquoted glob words that a single-level directory read can preview.
pub fn globs(buffer: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for segment in lex::segments(buffer) {
        for word in segment.words.iter().skip(1) {
            if out.len() >= MAX_GLOBS {
                return out;
            }
            if previewable(&word.raw, word.quoted, word.glob) && !out.contains(&word.raw) {
                out.push(word.raw.clone());
            }
        }
    }
    out
}

/// Whether a word is a plain glob whose wildcards sit in its last path component.
fn previewable(raw: &str, quoted: bool, glob: bool) -> bool {
    if quoted || !glob || raw.contains("**") || raw.starts_with('-') || raw.starts_with('~') {
        return false;
    }
    if raw
        .chars()
        .any(|c| matches!(c, '$' | '`' | '(' | ')' | '{' | '}' | '=' | '\\'))
    {
        return false;
    }
    match raw.rsplit_once('/') {
        // Patterns directly under `/` would scan the filesystem root.
        Some(("", _)) => false,
        Some((dir, _)) => !dir.chars().any(|c| matches!(c, '*' | '?' | '[')),
        None => true,
    }
}

/// Distinct variable names referenced outside single quotes, in order.
pub fn var_names(buffer: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut chars = buffer.chars().peekable();
    let mut in_double = false;
    let mut word_start = true;
    while let Some(ch) = chars.next() {
        if out.len() >= MAX_VARS {
            break;
        }
        let mut next_word_start = false;
        match ch {
            '\\' => {
                chars.next();
            }
            '\'' if !in_double => {
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                }
            }
            '"' => in_double = !in_double,
            '#' if !in_double && word_start => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
                next_word_start = true;
            }
            '$' => match chars.peek().copied() {
                Some('\'') if !in_double => {
                    chars.next();
                    let mut escaped = false;
                    for c in chars.by_ref() {
                        if escaped {
                            escaped = false;
                        } else if c == '\\' {
                            escaped = true;
                        } else if c == '\'' {
                            break;
                        }
                    }
                }
                Some('{') => {
                    chars.next();
                    if chars.peek() == Some(&'#') {
                        chars.next();
                    }
                    push_name(&mut chars, &mut out);
                }
                Some(c) if c.is_ascii_alphabetic() || c == '_' => push_name(&mut chars, &mut out),
                _ => {}
            },
            c if !in_double && (c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')')) => {
                next_word_start = true;
            }
            _ => {}
        }
        word_start = next_word_start;
    }
    out
}

/// Reads an identifier from `chars` and records it when new and valid.
fn push_name(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, out: &mut Vec<String>) {
    let mut name = String::new();
    while let Some(&c) = chars.peek() {
        if !(c.is_ascii_alphanumeric() || c == '_') {
            break;
        }
        name.push(c);
        chars.next();
    }
    if is_valid_var_name(&name) && !out.contains(&name) {
        out.push(name);
    }
}
