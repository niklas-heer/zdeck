//! Canonical `zdeck` Morrow host interface and typed conversions over the
//! generated `morrow bindgen --mode stepped` contract ([`super::bindings`]).
//!
//! The canonical interface source (`ZDECK_INTERFACE`) is re-exported directly
//! from `bindings::INTERFACE_SOURCE` so the embedded `.mr` source and generated
//! Rust contract can never drift.

use zdeck_core::{Candidate, CandidateKind, CursorContext, SourceId, Suffix};

use super::bindings;

/// Module name exposed to Morrow completer plugins.
pub const ZDECK_MODULE: &str = "zdeck";

/// Exported entry point every completer plugin must define.
pub const COMPLETE_EXPORT: &str = "complete";

/// Embedded Morrow source for the `zdeck` host interface module, generated
/// directly by `morrow bindgen` so interface and bindings never drift.
pub const ZDECK_INTERFACE: &str = bindings::INTERFACE_SOURCE;

/// Converts a `zdeck` [`CursorContext`] and working directory into a typed Morrow [`bindings::Context`].
///
/// `words` carries the completed tokens strictly preceding the word under the cursor
/// (`context.words[..context.word_index]`), matching `zdeck.mr`'s contract.
#[must_use]
pub fn to_morrow_context(context: &CursorContext, cwd: &str) -> bindings::Context {
    let words = context
        .words
        .get(..context.word_index)
        .unwrap_or_default()
        .to_vec();
    bindings::Context {
        words,
        current: context.current_word.clone(),
        cwd: cwd.to_owned(),
    }
}

/// Converts typed Morrow [`bindings::Candidate`] rows into `zdeck_core::Candidate` rows.
///
/// Empty values and values containing control or bidirectional override characters are
/// dropped. Literal values are shell-escaped in [`Candidate::value`] so accepting a
/// plugin candidate can never inject shell operators, while [`Candidate::display`]
/// stays human-readable. At most `max_candidates` rows are returned.
#[must_use]
pub fn from_morrow_candidates(
    rows: Vec<bindings::Candidate>,
    max_candidates: usize,
) -> Vec<Candidate> {
    let mut out = Vec::with_capacity(rows.len().min(max_candidates));
    for row in rows.into_iter().take(max_candidates) {
        if row.value.is_empty() || has_unsafe_chars(&row.value) {
            continue;
        }
        let description = row
            .description
            .map(|desc| sanitize_display(&desc))
            .filter(|desc| !desc.is_empty());
        let kind = match row.kind {
            bindings::Kind::Subcommand => CandidateKind::Subcommand,
            bindings::Kind::Flag => CandidateKind::Flag,
            bindings::Kind::Branch => CandidateKind::Branch,
            bindings::Kind::File => CandidateKind::File,
            bindings::Kind::Directory => CandidateKind::Directory,
            bindings::Kind::Value | bindings::Kind::Host => CandidateKind::Value,
        };
        let weight = if row.weight > 0 {
            Some(u32::try_from(row.weight).unwrap_or(u32::MAX))
        } else {
            None
        };
        // `dir/`, `--flag=`, and `host:` (scp/rsync remote prefixes) keep the
        // cursor attached so the user can keep typing the same word.
        let suffix = if row.value.ends_with(['/', '=', ':']) {
            Suffix::None
        } else {
            Suffix::Space
        };
        let escaped = escape_shell_word(&row.value);
        out.push(Candidate {
            display: row.value,
            value: escaped,
            description,
            tag: None,
            kind,
            source: SourceId::Plugin,
            weight,
            suffix,
        });
    }
    out
}

/// Returns `true` if `text` contains ASCII/Unicode control characters or
/// bidirectional/zero-width spoof characters.
fn has_unsafe_chars(text: &str) -> bool {
    text.chars().any(is_unsafe_char)
}

/// Strips unsafe control/bidi characters and trims whitespace for human descriptions.
pub(crate) fn sanitize_display(text: &str) -> String {
    text.chars()
        .filter(|&ch| !is_unsafe_char(ch))
        .collect::<String>()
        .trim()
        .to_owned()
}

const fn is_unsafe_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
        )
}

/// Escapes shell metacharacters with backslashes so an unquoted completion
/// insertion is always treated as one literal word, while `quote_for_insert`
/// cleanly unescapes it inside an open quote.
#[must_use]
pub fn escape_shell_word(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (idx, ch) in raw.chars().enumerate() {
        let needs_escape = matches!(
            ch,
            ' ' | '\t'
                | '\''
                | '"'
                | '\\'
                | '$'
                | '`'
                | ';'
                | '&'
                | '|'
                | '('
                | ')'
                | '<'
                | '>'
                | '*'
                | '?'
                | '['
                | ']'
                | '{'
                | '}'
                | '#'
                | '!'
                | '^'
        ) || (idx == 0 && matches!(ch, '~' | '='));
        if needs_escape {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}
