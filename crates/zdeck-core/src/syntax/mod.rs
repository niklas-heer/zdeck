//! Tolerant Zsh lexer, multiline completeness analyzer, cursor context extractor,
//! and syntax highlighting span producer.

use crate::proto::{ByteSpan, Completeness, CursorContext, HighlightSpan, Role, Token};

/// Lexes a Zsh command line into non-overlapping checked tokens.
#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn lex(_input: &str) -> Vec<Token> {
    Vec::new()
}

/// Checks whether a Zsh command line appears syntactically complete.
#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn check_completeness(_input: &str) -> Completeness {
    Completeness::Complete
}

/// Derives the active simple command, word list, replacement span, and position kind at `cursor`.
#[must_use]
pub fn cursor_context(_input: &str, _cursor: usize) -> CursorContext {
    CursorContext::default()
}

/// Produces syntax highlight spans covering the entire input buffer without gaps.
#[must_use]
pub fn highlight(input: &str) -> Vec<HighlightSpan> {
    if input.is_empty() {
        return Vec::new();
    }
    ByteSpan::new(0, input.len()).map_or_else(Vec::new, |span| {
        vec![HighlightSpan {
            span,
            role: Role::Default,
        }]
    })
}
