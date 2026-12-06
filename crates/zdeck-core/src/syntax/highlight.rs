//! Maps lexer tokens onto gap-free semantic highlight spans.

use super::lexer::Lexer;
use super::unquote::unquote;
use crate::proto::{ByteSpan, HighlightSpan, Role, Token, TokenKind};

/// A command-position word handed to the command classifier.
pub(super) struct CommandWord<'a> {
    /// Unquoted command word.
    pub(super) name: &'a str,
    /// Raw source text of the command token.
    pub(super) raw: &'a str,
    /// Byte span of the command token in the input.
    pub(super) span: ByteSpan,
    /// Whether the shell word continues past this token (`foo"bar"`, `ls$x`).
    pub(super) continues: bool,
}

/// Returns `true` when `next` glues onto the word ending at `end`.
fn continues_word(end: usize, next: Option<&Token>) -> bool {
    next.is_some_and(|next| {
        next.span.start == end
            && !matches!(
                next.kind,
                TokenKind::Operator | TokenKind::Pipe | TokenKind::Redirect | TokenKind::Comment
            )
    })
}

fn push(out: &mut Vec<HighlightSpan>, start: usize, end: usize, role: Role) {
    if start >= end {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.role == role
        && last.span.end == start
    {
        last.span.end = end;
        return;
    }
    out.push(HighlightSpan {
        span: ByteSpan { start, end },
        role,
    });
}

pub(super) fn highlight_with_known(
    input: &str,
    is_known_command: impl Fn(&str) -> bool,
) -> Vec<HighlightSpan> {
    highlight_by(input, |word| {
        if is_known_command(word.name) {
            Role::SyntaxCommand
        } else {
            Role::SyntaxCommandInvalid
        }
    })
}

/// Produces gap-free spans, asking `command_role` for the role of each command word.
pub(super) fn highlight_by(
    input: &str,
    command_role: impl Fn(&CommandWord<'_>) -> Role,
) -> Vec<HighlightSpan> {
    let lexer = Lexer::run(input);
    let mut out = Vec::new();
    let mut pos = 0_usize;
    let mut tokens = lexer.tokens.iter().peekable();
    while let Some(token) = tokens.next() {
        let start = token.span.start.max(pos);
        let end = token.span.end.min(input.len());
        if start >= end {
            continue;
        }
        push(&mut out, pos, start, Role::Default);
        let role = match token.kind {
            TokenKind::Command => {
                let raw = token.span.slice(input).unwrap_or_default();
                let name = unquote(raw);
                command_role(&CommandWord {
                    name: &name,
                    raw,
                    span: token.span,
                    continues: continues_word(token.span.end, tokens.peek().copied()),
                })
            }
            TokenKind::Subcommand => Role::SyntaxSubcommand,
            TokenKind::Flag => Role::SyntaxFlag,
            TokenKind::StringSingle | TokenKind::StringDouble | TokenKind::StringAnsi => {
                Role::SyntaxString
            }
            TokenKind::Variable | TokenKind::Assignment => Role::SyntaxVariable,
            TokenKind::Operator | TokenKind::Pipe | TokenKind::Redirect => Role::SyntaxOperator,
            TokenKind::Comment => Role::SyntaxComment,
            TokenKind::Path => Role::SyntaxPath,
            TokenKind::Argument | TokenKind::Unknown => Role::Default,
        };
        push(&mut out, start, end, role);
        pos = end;
    }
    push(&mut out, pos, input.len(), Role::Default);
    out
}
