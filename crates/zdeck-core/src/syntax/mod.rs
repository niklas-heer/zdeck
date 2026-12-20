//! Tolerant Zsh lexer, multiline completeness analyzer, cursor context extractor,
//! and syntax highlighting span producer.
//!
//! Everything here is pure and total: arbitrary UTF-8 input (including malformed
//! quoting, NUL bytes, and emoji) never panics, and every returned
//! [`ByteSpan`](crate::proto::ByteSpan)
//! lies on UTF-8 character boundaries within the input.

mod cursor;
mod highlight;
mod lexer;
mod scan;
mod typo;
mod unquote;
mod validity;

use crate::proto::{
    ByteSpan, Completeness, CursorContext, HighlightSpan, IncompleteReason, Role, ShellNames, Token,
};
use lexer::{Block, Lexer};
use scan::OpenKind;

/// Lexes a Zsh command line into non-overlapping checked tokens.
///
/// Tokens appear in source order. Whitespace and line continuations are not
/// covered by any token. A word may produce several adjacent tokens, for example
/// `--out="$HOME/x"` yields a [`TokenKind::Flag`](crate::proto::TokenKind::Flag)
/// for `--out=` followed by string and variable tokens. Assignments produce an
/// [`TokenKind::Assignment`](crate::proto::TokenKind::Assignment) token for the
/// `NAME=` prefix followed by tokens for the value. Reserved words (`if`, `do`,
/// `{`, ...) and newlines are reported as operators; heredoc bodies are strings
/// and their closing delimiter lines are redirects.
///
/// ```
/// use zdeck_core::proto::TokenKind;
/// use zdeck_core::syntax::lex;
///
/// let kinds: Vec<_> = lex("git log | wc -l").into_iter().map(|t| t.kind).collect();
/// assert_eq!(
///     kinds,
///     [
///         TokenKind::Command,
///         TokenKind::Subcommand,
///         TokenKind::Pipe,
///         TokenKind::Command,
///         TokenKind::Flag,
///     ]
/// );
/// ```
#[must_use]
pub fn lex(input: &str) -> Vec<Token> {
    Lexer::run(input).tokens
}

/// Checks whether a Zsh command line appears syntactically complete.
///
/// When several constructs are open, the innermost lexical construct wins,
/// followed by a trailing backslash, a pending heredoc, a trailing `|`/`&&`/`||`,
/// and finally the innermost open compound command.
///
/// ```
/// use zdeck_core::proto::{Completeness, IncompleteReason};
/// use zdeck_core::syntax::check_completeness;
///
/// assert_eq!(check_completeness("echo hi"), Completeness::Complete);
/// assert_eq!(
///     check_completeness("for f in *; do"),
///     Completeness::Incomplete(IncompleteReason::UnclosedKeyword)
/// );
/// ```
#[must_use]
pub fn check_completeness(input: &str) -> Completeness {
    let lexer = Lexer::run(input);
    let reason = if let Some(open) = lexer.opens().first() {
        Some(match open.kind {
            OpenKind::Single => IncompleteReason::UnclosedSingleQuote,
            OpenKind::Double | OpenKind::Ansi => IncompleteReason::UnclosedDoubleQuote,
            OpenKind::Subst | OpenKind::Group => IncompleteReason::UnclosedSubshell,
            OpenKind::Param => IncompleteReason::UnclosedBrace,
        })
    } else if lexer.trailing_backslash {
        Some(IncompleteReason::TrailingBackslash)
    } else if !lexer.heredocs.is_empty() {
        Some(IncompleteReason::PendingHeredoc)
    } else if lexer.trailing_op {
        Some(IncompleteReason::TrailingOperator)
    } else {
        lexer.stack.last().map(|block| match block {
            Block::Subshell => IncompleteReason::UnclosedSubshell,
            Block::Brace => IncompleteReason::UnclosedBrace,
            Block::If | Block::Loop | Block::ForHead | Block::Case | Block::Cond => {
                IncompleteReason::UnclosedKeyword
            }
        })
    };
    reason.map_or(Completeness::Complete, Completeness::Incomplete)
}

/// Derives the active simple command, word list, replacement span, and position kind at `cursor`.
///
/// `cursor` is clamped onto a UTF-8 boundary no greater than `input.len()`.
/// The active simple command is delimited by `|`, `&&`, `||`, `;`, `&`, newlines,
/// subshell parentheses, and reserved words; leading `KEY=VAL` assignments and
/// redirections are skipped. Inside an unterminated `$(...)` the context is
/// computed for the inner command line.
///
/// `words` holds the unquoted full words of the simple command up to and
/// including the current one, and `command` names the first word unless the
/// cursor is on it. `current_word` is the unquoted text between the start of the
/// word and the cursor, and `replace_span` covers the whole raw word (or is empty
/// at the cursor after whitespace). For [`CursorPositionKind::VariableName`]
/// both refer to the parameter name only; for `--flag=value` and `NAME=value`
/// they refer to the value after `=`.
///
/// [`CursorPositionKind::VariableName`]: crate::proto::CursorPositionKind::VariableName
///
/// ```
/// use zdeck_core::proto::CursorPositionKind;
/// use zdeck_core::syntax::cursor_context;
///
/// let ctx = cursor_context("FOO=1 git che", 13);
/// assert_eq!(ctx.command.as_deref(), Some("git"));
/// assert_eq!(ctx.current_word, "che");
/// assert_eq!(ctx.position_kind, CursorPositionKind::SubcommandOrArg);
/// ```
#[must_use]
pub fn cursor_context(input: &str, cursor: usize) -> CursorContext {
    cursor::cursor_context(input, cursor)
}

/// Produces syntax highlight spans covering the entire input buffer without gaps.
///
/// Every command word is treated as a known command. Use
/// [`highlight_with_names`] or [`highlight_with_known`] to flag unknown commands.
#[must_use]
pub fn highlight(input: &str) -> Vec<HighlightSpan> {
    highlight::highlight_with_known(input, |_| true)
}

/// Produces gap-free highlight spans, marking command words for which
/// `is_known_command` returns `false` as
/// [`Role::SyntaxCommandInvalid`](crate::proto::Role::SyntaxCommandInvalid).
///
/// The callback receives the unquoted command word. Spans tile `0..input.len()`
/// exactly, with adjacent spans of the same role merged.
///
/// ```
/// use zdeck_core::proto::Role;
/// use zdeck_core::syntax::highlight_with_known;
///
/// let spans = highlight_with_known("lss -la", |cmd| cmd == "ls");
/// assert_eq!(spans[0].role, Role::SyntaxCommandInvalid);
/// assert_eq!(spans.last().map(|s| s.span.end), Some(7));
/// ```
#[must_use]
pub fn highlight_with_known(
    input: &str,
    is_known_command: impl Fn(&str) -> bool,
) -> Vec<HighlightSpan> {
    highlight::highlight_with_known(input, is_known_command)
}

/// Produces gap-free highlight spans, checking command words against `names`.
///
/// A command word is [`Role::SyntaxCommand`] when it exactly names an alias,
/// function, builtin, or external command in `names`, and
/// [`Role::SyntaxCommandInvalid`] otherwise. Before the shell has reported any
/// names (all tables empty) every command stays [`Role::SyntaxCommand`]. Words
/// containing `/`, `~`, `$`, `` ` ``, `*`, `?`, or `[`, words continued by
/// quotes or expansions, and reserved words are never flagged.
///
/// Use [`highlight_with_names_at`] for the live editor so a partially typed
/// command does not flash as invalid.
///
/// [`Role::SyntaxCommand`]: crate::proto::Role::SyntaxCommand
/// [`Role::SyntaxCommandInvalid`]: crate::proto::Role::SyntaxCommandInvalid
///
/// ```
/// use zdeck_core::proto::{Role, ShellNames};
/// use zdeck_core::syntax::highlight_with_names;
///
/// let names = ShellNames {
///     commands: vec!["grep".to_owned()],
///     ..ShellNames::default()
/// };
/// assert_eq!(highlight_with_names("grep x", &names)[0].role, Role::SyntaxCommand);
/// assert_eq!(highlight_with_names("gre x", &names)[0].role, Role::SyntaxCommandInvalid);
/// ```
#[must_use]
pub fn highlight_with_names(input: &str, names: &ShellNames) -> Vec<HighlightSpan> {
    highlight::highlight_by(input, |word| validity::classify(names, word, None))
}

/// Like [`highlight_with_names`], but keeps the command word under `cursor` neutral.
///
/// When `cursor` lies within or at the end of a command word that is not an
/// exact match yet prefixes a known name (the user is still typing it), the
/// word is [`Role::Default`] rather than invalid. Once the cursor leaves the
/// word, the usual valid/invalid classification applies.
///
/// [`Role::Default`]: crate::proto::Role::Default
///
/// ```
/// use zdeck_core::proto::{Role, ShellNames};
/// use zdeck_core::syntax::highlight_with_names_at;
///
/// let names = ShellNames {
///     commands: vec!["git".to_owned()],
///     ..ShellNames::default()
/// };
/// assert_eq!(highlight_with_names_at("gi", 2, &names)[0].role, Role::Default);
/// assert_eq!(highlight_with_names_at("gi ", 3, &names)[0].role, Role::SyntaxCommandInvalid);
/// ```
#[must_use]
pub fn highlight_with_names_at(
    input: &str,
    cursor: usize,
    names: &ShellNames,
) -> Vec<HighlightSpan> {
    highlight::highlight_by(input, |word| validity::classify(names, word, Some(cursor)))
}

/// Returns the command words of `input` that would be flagged as unknown.
///
/// Uses the same rules as [`highlight_with_names_at`] (or
/// [`highlight_with_names`] when `cursor` is `None`): a word the user is still
/// typing that prefixes a known name is not unknown yet. Each name appears once,
/// unquoted, in first-seen order.
///
/// ```
/// use zdeck_core::proto::ShellNames;
/// use zdeck_core::syntax::unknown_commands;
///
/// let names = ShellNames {
///     commands: vec!["git".to_owned()],
///     ..ShellNames::default()
/// };
/// assert_eq!(unknown_commands("agent x | git y | agent", None, &names), ["agent"]);
/// assert!(unknown_commands("gi", Some(2), &names).is_empty());
/// ```
#[must_use]
pub fn unknown_commands(input: &str, cursor: Option<usize>, names: &ShellNames) -> Vec<String> {
    let found = std::cell::RefCell::new(Vec::<String>::new());
    highlight::highlight_by(input, |word| {
        let role = validity::classify(names, word, cursor);
        if role == crate::proto::Role::SyntaxCommandInvalid {
            let mut found = found.borrow_mut();
            if !found.iter().any(|name| name == word.name) {
                found.push(word.name.to_owned());
            }
        }
        role
    });
    found.into_inner()
}

/// A known command name suggested for a mistyped command word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandFix {
    /// Byte span of the mistyped word in the input.
    pub span: ByteSpan,
    /// The word as typed.
    pub typed: String,
    /// The known name to put in its place.
    pub suggestion: String,
}

/// Suggests a known name for the first unknown command word of `input`.
///
/// Only plain, unquoted words are considered, with the same rules as
/// [`unknown_commands`]. Among names equally close to the typed word,
/// `usage` breaks the tie: the name with the highest count wins, so a
/// command from your history beats an obscure system binary.
///
/// ```
/// use zdeck_core::proto::ShellNames;
/// use zdeck_core::syntax::command_fix;
///
/// let names = ShellNames {
///     commands: vec!["git".to_owned(), "ls".to_owned()],
///     ..ShellNames::default()
/// };
/// let fix = command_fix("gti status", None, &names, |_| 0).unwrap();
/// assert_eq!((fix.typed.as_str(), fix.suggestion.as_str()), ("gti", "git"));
/// assert_eq!((fix.span.start, fix.span.end), (0, 3));
/// assert!(command_fix("git status", None, &names, |_| 0).is_none());
/// ```
#[must_use]
pub fn command_fix(
    input: &str,
    cursor: Option<usize>,
    names: &ShellNames,
    usage: impl Fn(&str) -> usize,
) -> Option<CommandFix> {
    let (span, typed) = first_unknown_command(input, cursor, names)?;
    let suggestion = suggest_command(names, &typed, usage)?;
    Some(CommandFix {
        span,
        typed,
        suggestion,
    })
}

/// The span and name of the first plain, unquoted command word of `input`
/// that [`unknown_commands`] would report.
#[must_use]
pub fn first_unknown_command(
    input: &str,
    cursor: Option<usize>,
    names: &ShellNames,
) -> Option<(ByteSpan, String)> {
    let found = std::cell::RefCell::new(None::<(ByteSpan, String)>);
    highlight::highlight_by(input, |word| {
        let role = validity::classify(names, word, cursor);
        let mut found = found.borrow_mut();
        if role == Role::SyntaxCommandInvalid && found.is_none() && word.raw == word.name {
            *found = Some((word.span, word.name.to_owned()));
        }
        role
    });
    found.into_inner()
}

/// The known name most likely meant by the mistyped command `word`.
///
/// Scans every known name, so callers on a hot path should cache the answer
/// per word. See [`command_fix`] for how `usage` breaks ties.
#[must_use]
pub fn suggest_command(
    names: &ShellNames,
    word: &str,
    usage: impl Fn(&str) -> usize,
) -> Option<String> {
    let mut best: Option<(&str, usize)> = None;
    for name in typo::closest_names(names, word) {
        let count = usage(name);
        if best.is_none_or(|(_, top)| count > top) {
            best = Some((name, count));
        }
    }
    best.map(|(name, _)| name.to_owned())
}

/// The span and name of the command word of the command the cursor is in,
/// when that word is written without quotes or escapes.
///
/// The command is the last one that starts at or before `cursor`. A quoted
/// command word (`'ll'`) yields `None`, as does a cursor right after `&&` or
/// `|` before the next command starts. Leading `NAME=value` assignments and
/// redirections are skipped.
///
/// ```
/// use zdeck_core::syntax::command_word_before;
///
/// let (span, name) = command_word_before("gs && ll -a", 9).unwrap();
/// assert_eq!((name.as_str(), span.start, span.end), ("ll", 6, 8));
/// assert_eq!(command_word_before("gs", 0).unwrap().1, "gs");
/// assert_eq!(command_word_before("FOO=1 gs x", 9).unwrap().1, "gs");
/// assert!(command_word_before("'gs' x", 6).is_none());
/// assert!(command_word_before("gs && 'll' x", 12).is_none());
/// assert_eq!(command_word_before("gs|ll", 1).unwrap().1, "gs");
/// ```
#[must_use]
pub fn command_word_before(input: &str, cursor: usize) -> Option<(ByteSpan, String)> {
    use crate::proto::TokenKind;
    let tokens = lex(input);
    let mut found = None;
    let mut awaiting = true;
    let mut skip_until: Option<usize> = None;
    for (index, token) in tokens.iter().enumerate() {
        if token.span.start > cursor {
            break;
        }
        if matches!(token.kind, TokenKind::Operator | TokenKind::Pipe) {
            awaiting = true;
            found = None;
            continue;
        }
        if !awaiting || token.kind == TokenKind::Comment {
            continue;
        }
        // An assignment value or redirection target glued to its token is
        // part of it, not the command.
        if skip_until == Some(token.span.start) {
            skip_until = Some(token.span.end);
            continue;
        }
        match token.kind {
            TokenKind::Assignment => {
                skip_until = Some(token.span.end);
                continue;
            }
            TokenKind::Redirect => {
                skip_until = tokens
                    .get(index.saturating_add(1))
                    .map(|next| next.span.start);
                continue;
            }
            _ => {}
        }
        awaiting = false;
        let glued = tokens.get(index.saturating_add(1)).is_some_and(|next| {
            next.span.start == token.span.end
                && !matches!(
                    next.kind,
                    TokenKind::Operator
                        | TokenKind::Pipe
                        | TokenKind::Redirect
                        | TokenKind::Comment
                )
        });
        found = token
            .span
            .slice(input)
            .filter(|raw| {
                token.kind == TokenKind::Command && !glued && !raw.contains(['\\', '\'', '"'])
            })
            .map(|raw| (token.span, raw.to_owned()));
    }
    found
}
