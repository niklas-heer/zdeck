//! Cursor context extraction for completion and info providers.

use super::lexer::{Expect, Lexer, UnitKind, assignment_eq};
use super::scan::{OpenKind, is_name_char};
use super::unquote::unquote;
use crate::proto::{ByteSpan, CursorContext, CursorPositionKind, QuoteState};

/// Commands whose positional arguments are directories.
const DIRECTORY_COMMANDS: [&str; 4] = ["cd", "pushd", "z", "rmdir"];

/// Moves `cursor` down onto the nearest UTF-8 boundary not past `input.len()`.
pub(super) fn clamp_cursor(input: &str, cursor: usize) -> usize {
    let mut c = cursor.min(input.len());
    while !input.is_char_boundary(c) {
        c = c.saturating_sub(1);
    }
    c
}

const fn empty_span(at: usize) -> ByteSpan {
    ByteSpan { start: at, end: at }
}

const fn shift(span: ByteSpan, by: usize) -> ByteSpan {
    ByteSpan {
        start: span.start.saturating_add(by),
        end: span.end.saturating_add(by),
    }
}

/// Returns the offset where a trailing `$NAME` / `${NAME` name starts in `raw`.
fn trailing_var_name(raw: &str) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut name_start = bytes.len();
    while name_start > 0
        && bytes
            .get(name_start.saturating_sub(1))
            .copied()
            .is_some_and(is_name_char)
    {
        name_start = name_start.saturating_sub(1);
    }
    let prev = |n: usize| {
        name_start
            .checked_sub(n)
            .and_then(|i| bytes.get(i).copied())
    };
    let dollar = match (prev(1), prev(2)) {
        (Some(b'$'), _) => name_start.checked_sub(1)?,
        (Some(b'{'), Some(b'$')) => name_start.checked_sub(2)?,
        _ => return None,
    };
    let escaped = dollar
        .checked_sub(1)
        .and_then(|i| bytes.get(i))
        .is_some_and(|&b| b == b'\\');
    (!escaped).then_some(name_start)
}

pub(super) fn cursor_context(input: &str, cursor: usize) -> CursorContext {
    let cursor = clamp_cursor(input, cursor);
    let prefix = input.get(..cursor).unwrap_or_default();
    let at_cursor = Lexer::run(prefix);

    // Complete inside the innermost unterminated command substitution.
    if let Some(open) = at_cursor
        .opens()
        .iter()
        .find(|open| open.kind == OpenKind::Subst)
        && let (Some(body), Some(inner_cursor)) = (
            input.get(open.body_start..),
            cursor.checked_sub(open.body_start),
        )
    {
        let mut ctx = cursor_context(body, inner_cursor);
        ctx.replace_span = shift(ctx.replace_span, open.body_start);
        return ctx;
    }

    let in_quotes = at_cursor
        .opens()
        .iter()
        .find_map(|open| match open.kind {
            OpenKind::Single => Some(QuoteState::Single),
            OpenKind::Double => Some(QuoteState::Double),
            OpenKind::Ansi => Some(QuoteState::AnsiC),
            OpenKind::Subst | OpenKind::Param | OpenKind::Group => None,
        })
        .unwrap_or_default();
    let base = CursorContext {
        replace_span: empty_span(cursor),
        in_quotes,
        position_kind: CursorPositionKind::Empty,
        ..CursorContext::default()
    };

    let full = Lexer::run(input);
    let containing = |kind: UnitKind| {
        full.units
            .iter()
            .find(|u| u.kind == kind && u.span.start < cursor && cursor <= u.span.end)
            .map(|u| u.span)
    };
    if containing(UnitKind::Comment).is_some() || containing(UnitKind::Heredoc).is_some() {
        return base;
    }
    if prefix.trim().is_empty() {
        return base;
    }

    let word_span = containing(UnitKind::Word).unwrap_or_else(|| empty_span(cursor));
    let raw_word = word_span.slice(input).unwrap_or_default();
    let raw_prefix = input.get(word_span.start..cursor).unwrap_or_default();
    let before = Lexer::run(input.get(..word_span.start).unwrap_or_default());

    let mut words: Vec<String> = before
        .cmd_words
        .iter()
        .filter_map(|span| span.slice(input))
        .map(unquote)
        .collect();
    let command = words.first().cloned();
    words.push(unquote(raw_word));

    let mut ctx = CursorContext {
        command,
        word_index: words.len().saturating_sub(1),
        words,
        current_word: unquote(raw_prefix),
        replace_span: word_span,
        ..base
    };

    classify_position(&mut ctx, &before, input, cursor, word_span, raw_prefix);
    ctx
}

/// Fills in `position_kind` (and narrows the replacement for variables and `=` values).
fn classify_position(
    ctx: &mut CursorContext,
    before: &Lexer<'_>,
    input: &str,
    cursor: usize,
    word_span: ByteSpan,
    raw_prefix: &str,
) {
    // Replace only the tail of the word starting at byte offset `from` (relative to the word).
    let tail_from = |ctx: &mut CursorContext, from: usize| {
        let start = word_span.start.saturating_add(from);
        ctx.replace_span = ByteSpan {
            start,
            end: word_span.end.max(start),
        };
        ctx.current_word = unquote(raw_prefix.get(from..).unwrap_or_default());
    };

    let literal_quotes = matches!(ctx.in_quotes, QuoteState::Single | QuoteState::AnsiC);
    if !literal_quotes && let Some(name_start) = trailing_var_name(raw_prefix) {
        let start = word_span.start.saturating_add(name_start);
        let mut end = cursor;
        while end < word_span.end && input.as_bytes().get(end).copied().is_some_and(is_name_char) {
            end = end.saturating_add(1);
        }
        ctx.replace_span = ByteSpan { start, end };
        raw_prefix
            .get(name_start..)
            .unwrap_or_default()
            .clone_into(&mut ctx.current_word);
        ctx.position_kind = CursorPositionKind::VariableName;
        return;
    }

    ctx.position_kind = match before.expect {
        Expect::Target => CursorPositionKind::RedirectTarget,
        Expect::None if before.cmd_pos => {
            ctx.command = None;
            assignment_eq(raw_prefix).map_or(CursorPositionKind::CommandPosition, |eq| {
                tail_from(ctx, eq.saturating_add(1));
                ctx.words.clear();
                ctx.word_index = 0;
                CursorPositionKind::SubcommandOrArg
            })
        }
        Expect::None if !before.end_of_opts && raw_prefix.starts_with('-') => {
            let long_eq = raw_prefix
                .find('=')
                .filter(|_| raw_prefix.starts_with("--"));
            long_eq.map_or(CursorPositionKind::FlagName, |eq| {
                let flag = unquote(raw_prefix.get(..eq).unwrap_or_default());
                tail_from(ctx, eq.saturating_add(1));
                CursorPositionKind::FlagValue { flag }
            })
        }
        Expect::None
            if ctx
                .command
                .as_deref()
                .is_some_and(|cmd| DIRECTORY_COMMANDS.contains(&cmd)) =>
        {
            CursorPositionKind::DirectoryArg
        }
        Expect::None | Expect::HeredocDelim { .. } => CursorPositionKind::SubcommandOrArg,
    };
}
