//! Contextual command info engine (active command synopsis, subcommand, flag help, examples).
//!
//! [`build_info_view`] merges three sources, most authoritative first:
//!
//! 1. Live provider metadata ([`CommandInfoData`], for example from Carapace).
//! 2. The built-in static knowledge base in [`builtin`].
//! 3. The description of the highlighted completion [`Candidate`].
//!
//! The engine is pure: it reads only its arguments and `&'static` tables.

pub(crate) mod argv;
pub mod builtin;
pub mod complete;
mod examples;
pub mod help;
pub mod spec;

pub use complete::{builtin_candidates, builtin_candidates_with_names};
pub use help::{HelpFlag, HelpPositional, HelpSpec, HelpSubcommand, parse_help};
pub use spec::{CommandSpec, FlagSpec};

use argv::{WRAPPERS, command_start};

use crate::proto::{
    Candidate, CandidateKind, CommandInfoData, CursorContext, CursorPositionKind, InfoView,
};

/// Maximum number of usage examples shown in the panel.
pub const MAX_EXAMPLES: usize = 2;

/// Builds an [`InfoView`] from cursor context, selected candidate, and optional provider metadata.
///
/// Returns `None` when no source has anything real to say (for example an
/// empty buffer, or an unknown command with no provider data and no
/// candidate description). It never invents descriptions.
#[must_use]
pub fn build_info_view(
    ctx: &CursorContext,
    selected: Option<&Candidate>,
    provider_info: Option<&CommandInfoData>,
) -> Option<InfoView> {
    let words = effective_words(ctx, selected);
    let command = command_slice(&words, ctx.word_index);
    let walk = command.as_ref().and_then(walk_spec);
    let chain = walk.as_ref().map_or(&[][..], |w| w.chain.as_slice());
    let deepest = chain.last().copied();
    let provider = provider_info.filter(|info| has_content(info));

    let builtin_flag = active_builtin_flag(ctx, selected, chain, walk.as_ref());
    let selected_desc = selected
        .and_then(|cand| cand.description.as_deref())
        .and_then(non_empty);

    let title = chain_title(chain)
        .or_else(|| {
            provider
                .and_then(|info| non_empty(&info.synopsis))
                .map(str::to_owned)
        })
        .or_else(|| {
            command
                .as_ref()
                .and_then(|cmd| non_empty(basename(&cmd.name)))
                .map(str::to_owned)
        })
        .or_else(|| {
            selected
                .and_then(|cand| non_empty(&cand.display))
                .map(str::to_owned)
        })?;

    // Provider metadata describes the typed command, not the subcommand the
    // menu highlights, so the highlighted subcommand's own description wins:
    // its built-in spec when known, otherwise the candidate's description.
    let highlighted_subcommand = selected.filter(|cand| {
        cand.kind == CandidateKind::Subcommand
            && ctx.position_kind == CursorPositionKind::SubcommandOrArg
    });
    let subcommand_desc = highlighted_subcommand.and_then(|cand| {
        deepest
            .filter(|spec| chain.len() > 1 && spec.name == cand.value)
            .map(|spec| spec.summary)
            .and_then(non_empty)
            .or(selected_desc)
    });
    let summary = subcommand_desc
        .or_else(|| provider.and_then(|info| non_empty(&info.summary)))
        .or_else(|| deepest.map(|spec| spec.summary))
        .or(selected_desc)
        .unwrap_or_default()
        .to_owned();

    let active_flag = provider
        .and_then(|info| info.active_flag.as_deref().and_then(non_empty))
        .map(str::to_owned)
        .or_else(|| builtin_flag.map(FlagSpec::help_line))
        .or_else(|| selected_flag_line(selected));

    let expected_arg = provider
        .and_then(|info| info.expected_arg.as_deref().and_then(non_empty))
        .or_else(|| builtin_flag.and_then(|flag| flag.arg))
        .or_else(|| deepest.and_then(|spec| spec.args))
        .map(str::to_owned);

    let examples = examples::rank_and_merge_examples(
        ctx,
        selected,
        command.as_ref(),
        provider,
        chain,
        builtin_flag,
    );

    let has_body = !summary.is_empty()
        || active_flag.is_some()
        || expected_arg.is_some()
        || !examples.is_empty();
    has_body.then_some(InfoView {
        title,
        summary,
        active_flag,
        expected_arg,
        examples,
        risk: Vec::new(),
        globs: Vec::new(),
        vars: Vec::new(),
    })
}

/// The active command word and the words that follow it, up to the cursor.
pub(super) struct CommandWords<'a> {
    pub(super) name: String,
    pub(super) rest: &'a [String],
    /// Index of the cursor word within `rest`, if the cursor is past the command word.
    pub(super) cursor_in_rest: Option<usize>,
}

/// Result of walking the built-in spec tree along the typed words.
struct SpecWalk {
    /// Root spec followed by every recognized subcommand, outermost first.
    chain: Vec<&'static CommandSpec>,
    /// Flag whose value the cursor word is supplying (`git checkout -b fi|`).
    value_flag: Option<&'static FlagSpec>,
}

/// A flag resolved from a typed token.
#[derive(Clone, Copy)]
pub(super) struct FlagMatch {
    pub(super) flag: &'static FlagSpec,
    /// Whether the flag still expects its value in the next word.
    pub(super) needs_value: bool,
}

/// Returns the command words up to the cursor, with the highlighted command or
/// subcommand candidate substituted for the partially typed cursor word.
fn effective_words(ctx: &CursorContext, selected: Option<&Candidate>) -> Vec<String> {
    let mut words: Vec<String> = ctx
        .words
        .iter()
        .take(ctx.word_index.saturating_add(1))
        .cloned()
        .collect();
    if words.is_empty()
        && let Some(command) = &ctx.command
    {
        words.push(command.clone());
    }
    let Some(cand) = selected else {
        return words;
    };
    let substitutes = match cand.kind {
        CandidateKind::Command
        | CandidateKind::UserCommand
        | CandidateKind::Builtin
        | CandidateKind::Alias
        | CandidateKind::Function => matches!(
            ctx.position_kind,
            CursorPositionKind::CommandPosition | CursorPositionKind::Empty
        ),
        CandidateKind::Subcommand => ctx.position_kind == CursorPositionKind::SubcommandOrArg,
        _ => false,
    };
    if substitutes && !cand.value.is_empty() {
        if let Some(word) = words.get_mut(ctx.word_index) {
            cand.value.clone_into(word);
        } else if words.len() == ctx.word_index {
            words.push(cand.value.clone());
        }
    }
    words
}

/// Splits `words` at the real command word behind precommand wrappers.
pub(super) fn command_slice(words: &[String], cursor: usize) -> Option<CommandWords<'_>> {
    let index = command_start(words)?.index;
    let name = words
        .get(index)
        .filter(|word| !word.trim().is_empty())?
        .clone();
    let after = index.saturating_add(1);
    Some(CommandWords {
        name,
        rest: words.get(after..).unwrap_or_default(),
        cursor_in_rest: cursor.checked_sub(after),
    })
}

/// Walks subcommands and flags along the typed words.
///
/// Completed words may match a subcommand by name or alias; the cursor word
/// must spell a subcommand's full name so partial input like `cargo c` does
/// not jump to an alias prematurely.
fn walk_spec(command: &CommandWords<'_>) -> Option<SpecWalk> {
    let root = builtin::lookup(&command.name)?;
    let mut chain = vec![root];
    let mut descending = true;
    let mut pending: Option<&'static FlagSpec> = None;
    let mut value_flag = None;

    for (index, word) in command.rest.iter().enumerate() {
        let is_cursor = command.cursor_in_rest == Some(index);
        if let Some(flag) = pending.take() {
            if is_cursor {
                value_flag = Some(flag);
            }
            continue;
        }
        if word == "--" {
            break;
        }
        if is_flag_token(word) {
            if !is_cursor
                && let Some(found) = resolve_flag(&chain, word, false)
                && found.needs_value
            {
                pending = Some(found.flag);
            }
            continue;
        }
        if !descending {
            continue;
        }
        let current = chain.last().copied().unwrap_or(root);
        let sub = if is_cursor {
            current.subcommands.iter().find(|sub| sub.name == word)
        } else {
            current.subcommand(word)
        };
        match sub {
            Some(sub) => chain.push(sub),
            None => descending = false,
        }
    }
    Some(SpecWalk { chain, value_flag })
}

/// Determines the built-in flag the user is typing, highlighting, or supplying a value for.
fn active_builtin_flag(
    ctx: &CursorContext,
    selected: Option<&Candidate>,
    chain: &[&'static CommandSpec],
    walk: Option<&SpecWalk>,
) -> Option<&'static FlagSpec> {
    if chain.is_empty() {
        return None;
    }
    let highlighted = selected
        .filter(|cand| cand.kind == CandidateKind::Flag)
        .and_then(|cand| resolve_flag(chain, &cand.value, false));
    if let Some(found) = highlighted {
        return Some(found.flag);
    }
    match &ctx.position_kind {
        CursorPositionKind::FlagName => {
            resolve_flag(chain, &ctx.current_word, true).map(|found| found.flag)
        }
        CursorPositionKind::FlagValue { flag } => {
            resolve_flag(chain, flag, false).map(|found| found.flag)
        }
        _ => walk.and_then(|w| w.value_flag),
    }
}

/// Resolves a typed flag token against the spec chain, innermost spec first.
///
/// Handles exact spellings, `--long=value`, bundled short flags (`-xzf`),
/// attached short values (`-j4`), and, when `allow_prefix` is set, a unique
/// prefix of a longer spelling (`--all-t` for `--all-targets`).
pub(super) fn resolve_flag(
    chain: &[&'static CommandSpec],
    token: &str,
    allow_prefix: bool,
) -> Option<FlagMatch> {
    let (name, inline_value) = token
        .split_once('=')
        .filter(|_| token.starts_with("--"))
        .map_or((token, false), |(name, _)| (name, true));
    if let Some(flag) = find_exact(chain, name) {
        return Some(FlagMatch {
            flag,
            needs_value: flag.takes_value() && !inline_value,
        });
    }
    if let Some(found) = resolve_bundle(chain, name) {
        return Some(found);
    }
    if allow_prefix && !inline_value {
        return unique_prefix(chain, name).map(|flag| FlagMatch {
            flag,
            needs_value: flag.takes_value(),
        });
    }
    None
}

fn find_exact(chain: &[&'static CommandSpec], token: &str) -> Option<&'static FlagSpec> {
    chain.iter().rev().find_map(|spec| spec.flag(token))
}

/// Resolves bundled short flags such as `-xzf` or `-j4` (getopt semantics).
fn resolve_bundle(chain: &[&'static CommandSpec], token: &str) -> Option<FlagMatch> {
    let rest = token
        .strip_prefix('-')
        .filter(|rest| !rest.starts_with('-'))?;
    let mut chars = rest.chars().peekable();
    let mut last = None;
    let mut buf = String::with_capacity(4);
    while let Some(ch) = chars.next() {
        buf.clear();
        buf.push('-');
        buf.push(ch);
        let flag = chain.iter().rev().find_map(|spec| {
            spec.flags
                .iter()
                .find(|flag| flag.short == Some(buf.as_str()))
        })?;
        if flag.takes_value() {
            return Some(FlagMatch {
                flag,
                needs_value: chars.peek().is_none(),
            });
        }
        last = Some(flag);
    }
    last.map(|flag| FlagMatch {
        flag,
        needs_value: false,
    })
}

fn unique_prefix(chain: &[&'static CommandSpec], prefix: &str) -> Option<&'static FlagSpec> {
    if prefix.len() < 2 || prefix == "--" {
        return None;
    }
    let mut found: Option<&'static FlagSpec> = None;
    for spec in chain.iter().rev() {
        for flag in spec.flags {
            let hit = [flag.short, flag.long]
                .into_iter()
                .flatten()
                .any(|spelling| spelling.starts_with(prefix));
            if !hit {
                continue;
            }
            match found {
                Some(existing) if existing != flag => return None,
                Some(_) => {}
                None => found = Some(flag),
            }
        }
    }
    found
}

fn chain_title(chain: &[&'static CommandSpec]) -> Option<String> {
    if chain.is_empty() {
        return None;
    }
    Some(
        chain
            .iter()
            .map(|spec| spec.name)
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// Formats a highlighted flag candidate's own description as a flag help line.
fn selected_flag_line(selected: Option<&Candidate>) -> Option<String> {
    let cand = selected.filter(|cand| cand.kind == CandidateKind::Flag)?;
    let desc = cand.description.as_deref().and_then(non_empty)?;
    let label = non_empty(&cand.display).unwrap_or(&cand.value);
    Some(format!("{label} — {desc}"))
}

fn has_content(info: &CommandInfoData) -> bool {
    non_empty(&info.synopsis).is_some()
        || non_empty(&info.summary).is_some()
        || info.active_flag.as_deref().and_then(non_empty).is_some()
        || info.expected_arg.as_deref().and_then(non_empty).is_some()
        || info.examples.iter().any(|e| non_empty(e).is_some())
}

fn non_empty(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

pub(crate) fn basename(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

pub(super) fn is_flag_token(word: &str) -> bool {
    word.len() > 1 && word.starts_with('-')
}

/// Returns whether `word` is a shell assignment such as `RUST_LOG=debug`.
pub(super) fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    })
}

#[cfg(test)]
mod tests {
    use super::builtin::BUILTIN_SPECS;
    use super::*;

    #[test]
    fn every_builtin_spec_has_summary_and_unique_names() {
        fn check(spec: &CommandSpec, path: &str) {
            assert!(!spec.summary.trim().is_empty(), "{path} has no summary");
            let mut flag_spellings = Vec::new();
            for flag in spec.flags {
                assert!(
                    flag.short.is_some() || flag.long.is_some(),
                    "{path}: nameless flag"
                );
                if let Some(short) = flag.short {
                    let mut chars = short.chars();
                    assert!(
                        chars.next() == Some('-')
                            && chars.next().is_some_and(|ch| ch != '-')
                            && chars.next().is_none(),
                        "{path}: invalid short flag spelling {short:?}"
                    );
                    flag_spellings.push(short);
                }
                if let Some(long) = flag.long {
                    assert!(
                        long.starts_with('-') && long.len() > 1,
                        "{path}: invalid long flag spelling {long:?}"
                    );
                    flag_spellings.push(long);
                }
                assert!(
                    !flag.description.trim().is_empty(),
                    "{path}: empty flag description"
                );
            }
            let total_flags = flag_spellings.len();
            flag_spellings.sort_unstable();
            flag_spellings.dedup();
            assert_eq!(
                flag_spellings.len(),
                total_flags,
                "{path}: duplicate flag spellings"
            );
            let mut names: Vec<&str> = spec
                .subcommands
                .iter()
                .flat_map(|sub| std::iter::once(sub.name).chain(sub.aliases.iter().copied()))
                .collect();
            let total = names.len();
            names.sort_unstable();
            names.dedup();
            assert_eq!(names.len(), total, "{path}: duplicate subcommand names");
            assert!(spec.examples.len() <= 4, "{path}: too many examples");
            for example in spec.examples {
                assert!(!example.trim().is_empty(), "{path}: empty example");
                assert!(
                    !example.starts_with("$ "),
                    "{path}: example must not start with '$ ': {example}"
                );
                assert!(
                    !example.chars().any(char::is_control),
                    "{path}: control char in example: {example:?}"
                );
            }
            for sub in spec.subcommands {
                check(sub, &format!("{path} {}", sub.name));
            }
        }
        for spec in BUILTIN_SPECS {
            check(spec, spec.name);
        }
    }

    #[test]
    fn bundled_short_flags_resolve_to_last_value_flag() {
        let chain = [builtin::lookup("tar").unwrap()];
        let found = resolve_flag(&chain, "-xzf", false).unwrap();
        assert_eq!(found.flag.short, Some("-f"));
        assert!(found.needs_value);
        let attached = resolve_flag(&chain, "-fout.tar", false).unwrap();
        assert!(!attached.needs_value);
    }

    #[test]
    fn single_dash_long_flags_and_prefixes_resolve() {
        let chain = [builtin::lookup("find").unwrap()];
        assert_eq!(
            resolve_flag(&chain, "-name", false).unwrap().flag.long,
            Some("-name")
        );
        assert_eq!(
            resolve_flag(&chain, "-mt", true).unwrap().flag.long,
            Some("-mtime")
        );
        assert!(resolve_flag(&chain, "-n", true).is_none());
    }

    #[test]
    fn assignments_and_wrappers_are_skipped() {
        let words: Vec<String> = ["sudo", "-E", "RUST_LOG=debug", "cargo", "run"]
            .iter()
            .map(|w| (*w).to_owned())
            .collect();
        let cmd = command_slice(&words, 4).unwrap();
        assert_eq!(cmd.name, "cargo");
        assert_eq!(cmd.rest.len(), 1);
        assert_eq!(cmd.cursor_in_rest, Some(0));
    }
}
