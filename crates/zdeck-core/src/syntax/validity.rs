//! Three-state command validity against the live shell symbol tables.
//!
//! A command word is valid when it names a known alias, function, builtin, or
//! external command; neutral while the cursor is still on a word that prefixes
//! a known name; and invalid otherwise. Words the shell resolves at run time
//! (paths, expansions, globs) and reserved words are never flagged.

use super::highlight::CommandWord;
use crate::proto::{Role, ShellNames};

/// Zsh reserved words and precommand modifiers that may appear in command position.
const KEYWORDS: &[&str] = &[
    "!",
    "{",
    "}",
    "[[",
    "]]",
    "((",
    "))",
    "-",
    "case",
    "coproc",
    "declare",
    "do",
    "done",
    "elif",
    "else",
    "end",
    "esac",
    "export",
    "fi",
    "float",
    "for",
    "foreach",
    "function",
    "if",
    "in",
    "integer",
    "local",
    "nocorrect",
    "readonly",
    "repeat",
    "select",
    "then",
    "time",
    "typeset",
    "until",
    "while",
];

/// Characters that make a command word resolve at run time (paths, expansions, globs).
const DYNAMIC_CHARS: &[char] = &['/', '~', '$', '`', '*', '?', '['];

/// Lookup outcome of a command word against the shell names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lookup {
    Exact,
    Prefix,
    Missing,
}

/// Returns `true` once any symbol table has been reported by the shell.
const fn loaded(names: &ShellNames) -> bool {
    !(names.aliases.is_empty()
        && names.functions.is_empty()
        && names.builtins.is_empty()
        && names.commands.is_empty())
}

/// Scans every table once without allocating; `want_prefix` enables prefix detection.
fn lookup(names: &ShellNames, word: &str, want_prefix: bool) -> Lookup {
    let word = word.as_bytes();
    // Everything extends an empty word, but nothing equals it.
    let mut prefix = want_prefix && word.is_empty();
    for table in [
        &names.aliases,
        &names.functions,
        &names.builtins,
        &names.commands,
    ] {
        for name in table {
            // Length checks need no heap access, so most entries are rejected
            // without touching their bytes; prefix scanning stops at the first hit.
            match name.len().cmp(&word.len()) {
                std::cmp::Ordering::Equal if name.as_bytes() == word => return Lookup::Exact,
                std::cmp::Ordering::Greater if want_prefix && !prefix => {
                    prefix = name.as_bytes().starts_with(word);
                }
                _ => {}
            }
        }
    }
    if prefix {
        Lookup::Prefix
    } else {
        Lookup::Missing
    }
}

/// Returns `true` for words whose meaning only the shell can resolve, or reserved words.
fn exempt(word: &CommandWord<'_>) -> bool {
    word.continues
        || word.raw.contains(DYNAMIC_CHARS)
        || word.name.contains(DYNAMIC_CHARS)
        || KEYWORDS.contains(&word.name)
}

/// Classifies a command word; `cursor` enables the neutral typing-a-prefix state.
pub(super) fn classify(names: &ShellNames, word: &CommandWord<'_>, cursor: Option<usize>) -> Role {
    if !loaded(names) || exempt(word) {
        return Role::SyntaxCommand;
    }
    let editing = cursor.is_some_and(|c| word.span.start <= c && c <= word.span.end);
    match lookup(names, word.name, editing) {
        Lookup::Exact => Role::SyntaxCommand,
        Lookup::Prefix => Role::Default,
        Lookup::Missing => Role::SyntaxCommandInvalid,
    }
}
