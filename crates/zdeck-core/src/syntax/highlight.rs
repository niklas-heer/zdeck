//! Maps lexer tokens onto gap-free semantic highlight spans.

use super::lexer::Lexer;
use super::unquote::unquote;
use crate::proto::{ByteSpan, HighlightSpan, Role, TokenKind};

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
    let lexer = Lexer::run(input);
    let mut out = Vec::new();
    let mut pos = 0_usize;
    for token in &lexer.tokens {
        let start = token.span.start.max(pos);
        let end = token.span.end.min(input.len());
        if start >= end {
            continue;
        }
        push(&mut out, pos, start, Role::Default);
        let role = match token.kind {
            TokenKind::Command => {
                let name = unquote(token.span.slice(input).unwrap_or_default());
                if is_known_command(&name) {
                    Role::SyntaxCommand
                } else {
                    Role::SyntaxCommandInvalid
                }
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
