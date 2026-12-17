//! Offline, zero-I/O subcommand and flag completions built from static specs.
//!
//! All candidates produced here are pure functions of the [`CursorContext`],
//! live [`ShellNames`] (for alias resolution), and the `&'static` tables in
//! [`super::builtin`]. They never spawn subprocesses or touch the filesystem
//! and always carry [`SourceId::Builtin`]. Shell, plugin and Carapace replies
//! take precedence over this metadata.

use std::collections::BTreeSet;

use crate::proto::{
    Candidate, CandidateKind, CursorContext, CursorPositionKind, ShellNames, SourceId, Suffix,
};

use super::builtin;
use super::spec::{CommandSpec, FlagSpec};
use super::{
    CommandWords, WRAPPERS, basename, command_slice, is_assignment, is_flag_token, resolve_flag,
};

/// Maximum alias expansion chain length to prevent cycles.
const MAX_ALIAS_DEPTH: usize = 4;

/// Result of walking the built-in spec tree strictly before the cursor word.
struct PreCursorWalk {
    /// Root spec followed by every recognized subcommand before the cursor.
    chain: Vec<&'static CommandSpec>,
    /// Whether the cursor is still in a position where a subcommand may appear.
    descending: bool,
    /// Preceding flag whose value the cursor word is supplying, if any.
    value_flag: Option<&'static FlagSpec>,
    /// Whether an end-of-options `--` token appeared before the cursor.
    after_double_dash: bool,
    /// Flags already passed in words strictly before the cursor.
    used_flags: Vec<&'static FlagSpec>,
}

/// Synthesizes offline subcommand or flag candidates from built-in specs.
#[must_use]
pub fn builtin_candidates(ctx: &CursorContext) -> Vec<Candidate> {
    builtin_candidates_with_names(ctx, &ShellNames::default())
}

/// Synthesizes offline subcommand or flag candidates, respecting shell aliases in `names`.
#[must_use]
pub fn builtin_candidates_with_names(ctx: &CursorContext, names: &ShellNames) -> Vec<Candidate> {
    match ctx.position_kind {
        CursorPositionKind::FlagName | CursorPositionKind::SubcommandOrArg => {}
        _ => return Vec::new(),
    }
    let Some(walk) = walk_for_context(ctx, names) else {
        return Vec::new();
    };
    if walk.after_double_dash || walk.value_flag.is_some() {
        return Vec::new();
    }
    match ctx.position_kind {
        CursorPositionKind::SubcommandOrArg => subcommand_candidates(&walk, &ctx.current_word),
        CursorPositionKind::FlagName => flag_candidates(&walk, &ctx.current_word),
        _ => Vec::new(),
    }
}

/// Enrich untyped provider replies before merging. Resolve aliases, the
/// command tree and active flags just once per batch, even in a large directory.
pub(crate) fn enrich(ctx: &CursorContext, names: &ShellNames, items: &mut [Candidate]) {
    if !items.iter().any(|item| {
        item.source != SourceId::Builtin
            && matches!(
                item.kind,
                CandidateKind::Value | CandidateKind::Flag | CandidateKind::Subcommand
            )
    }) {
        return;
    }
    let walk = walk_for_context(ctx, names)
        .filter(|walk| !walk.after_double_dash && walk.value_flag.is_none());
    let flags = walk
        .as_ref()
        .filter(|_| ctx.position_kind == CursorPositionKind::FlagName)
        .map(|walk| active_flag_specs(walk, true));
    let subs = walk
        .as_ref()
        .filter(|walk| walk.descending)
        .and_then(|walk| walk.chain.last())
        .map_or(&[][..], |cmd| cmd.subcommands);
    for candidate in items
        .iter_mut()
        .filter(|item| item.source != SourceId::Builtin)
    {
        let description = match ctx.position_kind {
            CursorPositionKind::FlagName => {
                if candidate.kind == CandidateKind::Value && candidate.value.starts_with('-') {
                    candidate.kind = CandidateKind::Flag;
                }
                if candidate.kind != CandidateKind::Flag
                    || candidate
                        .description
                        .as_deref()
                        .is_some_and(|s| !s.is_empty())
                {
                    continue;
                }
                let cleaned = candidate
                    .value
                    .strip_suffix('=')
                    .unwrap_or(&candidate.value);
                flags
                    .as_deref()
                    .and_then(|specs| {
                        specs
                            .iter()
                            .find(|flag| flag.matches(cleaned))
                            .map(|flag| flag.description)
                    })
                    .or_else(|| {
                        resolve_flag(&walk.as_ref()?.chain, cleaned, false)
                            .map(|found| found.flag.description)
                    })
            }
            CursorPositionKind::SubcommandOrArg
                if matches!(
                    candidate.kind,
                    CandidateKind::Value | CandidateKind::Subcommand
                ) =>
            {
                let Some(sub) = subs.iter().find(|sub| sub.name == candidate.value) else {
                    continue;
                };
                candidate.kind = CandidateKind::Subcommand;
                Some(sub.summary)
            }
            _ => continue,
        };
        if let Some(text) = description
            && candidate.description.as_deref().is_none_or(str::is_empty)
        {
            candidate.description = Some(text.to_owned());
        }
    }
}

/// Resolves aliases and precommand wrappers, then walks the spec tree strictly before the cursor.
fn walk_for_context(ctx: &CursorContext, names: &ShellNames) -> Option<PreCursorWalk> {
    let (words, cursor_idx) = expanded_words(ctx, names)?;
    let cmd = command_slice(&words, cursor_idx)?;
    walk_before_cursor(&cmd)
}

/// Returns the active simple-command words up to the cursor, expanding simple
/// user aliases at command position while respecting wrappers like `command`
/// and preventing cycles.
pub(crate) fn expanded_words(
    ctx: &CursorContext,
    names: &ShellNames,
) -> Option<(Vec<String>, usize)> {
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
    let mut cursor_idx = ctx.word_index;
    let mut cmd_idx = first_command_index(&words)?;
    if cmd_idx >= cursor_idx {
        return None;
    }

    let mut visited: Vec<String> = Vec::new();
    for _ in 0..MAX_ALIAS_DEPTH {
        let word = words.get(cmd_idx)?;
        if word.contains('/') || WRAPPERS.contains(&basename(word)) {
            break;
        }
        if visited.iter().any(|seen| seen == word) {
            break;
        }
        let Some(body) = names.alias_values.get(word) else {
            break;
        };
        let Some(expanded) = split_simple_alias(body) else {
            // Alias expands to a pipeline, list, or complex shell expression:
            // do not misinterpret it as a simple invocation of the original name.
            return None;
        };
        visited.push(word.clone());
        let added = expanded.len().saturating_sub(1);
        words.splice(cmd_idx..=cmd_idx, expanded);
        cursor_idx = cursor_idx.saturating_add(added);
        let next_cmd = first_command_index(&words)?;
        cmd_idx = next_cmd;
        if cmd_idx >= cursor_idx {
            return None;
        }
    }

    Some((words, cursor_idx))
}

/// Index of the first non-assignment word in `words`.
fn first_command_index(words: &[String]) -> Option<usize> {
    words.iter().position(|word| !is_assignment(word))
}

/// Splits a simple single-command alias body into words, returning `None` when
/// the alias is empty or contains shell control operators or expansions.
fn split_simple_alias(body: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut in_token = false;

    for ch in body.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            in_token = true;
            continue;
        }
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => match ch {
                '"' => quote = None,
                '\\' => escaped = true,
                '$' | '`' => return None,
                _ => current.push(ch),
            },
            Some(_) => {}
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    in_token = true;
                }
                '\\' => {
                    escaped = true;
                    in_token = true;
                }
                '|' | '&' | ';' | '(' | ')' | '<' | '>' | '`' | '$' | '\n' => return None,
                c if c.is_whitespace() => {
                    if in_token {
                        out.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                _ => {
                    current.push(ch);
                    in_token = true;
                }
            },
        }
    }

    if quote.is_some() || escaped {
        return None;
    }
    if in_token {
        out.push(current);
    }
    (!out.is_empty()).then_some(out)
}

/// Walks subcommands, flags, and `--` strictly before the cursor word.
fn walk_before_cursor(command: &CommandWords<'_>) -> Option<PreCursorWalk> {
    let cursor_in_rest = command.cursor_in_rest?;
    let before_cursor = command.rest.get(..cursor_in_rest)?;
    let root = builtin::lookup(&command.name)?;

    let mut chain = vec![root];
    let mut descending = true;
    let mut pending: Option<&'static FlagSpec> = None;
    let mut after_double_dash = false;
    let mut used_flags: Vec<&'static FlagSpec> = Vec::new();

    for word in before_cursor {
        if pending.take().is_some() {
            continue;
        }
        if word == "--" {
            after_double_dash = true;
            break;
        }
        if is_flag_token(word) {
            pending = record_used_flag(&chain, word, &mut used_flags);
            continue;
        }
        if !descending {
            continue;
        }
        let current = chain.last().copied().unwrap_or(root);
        match current.subcommand(word) {
            Some(sub) => chain.push(sub),
            None => descending = false,
        }
    }

    Some(PreCursorWalk {
        chain,
        descending,
        value_flag: pending,
        after_double_dash,
        used_flags,
    })
}

/// Records every [`FlagSpec`] invoked by `token` and returns the flag still
/// expecting a value in the next word, if any.
fn record_used_flag(
    chain: &[&'static CommandSpec],
    token: &str,
    used_flags: &mut Vec<&'static FlagSpec>,
) -> Option<&'static FlagSpec> {
    let (name, inline_value) = token
        .split_once('=')
        .filter(|_| token.starts_with("--"))
        .map_or((token, false), |(name, _)| (name, true));

    if let Some(flag) = chain.iter().rev().find_map(|spec| spec.flag(name)) {
        push_unique(used_flags, flag);
        return (flag.takes_value() && !inline_value).then_some(flag);
    }

    let rest = name
        .strip_prefix('-')
        .filter(|rest| !rest.starts_with('-'))?;
    let mut chars = rest.chars().peekable();
    let mut buf = String::with_capacity(4);
    let mut matched = Vec::new();
    while let Some(ch) = chars.next() {
        buf.clear();
        buf.push('-');
        buf.push(ch);
        let flag = chain.iter().rev().find_map(|spec| {
            spec.flags
                .iter()
                .find(|flag| flag.short == Some(buf.as_str()))
        })?;
        matched.push(flag);
        if flag.takes_value() {
            for f in matched {
                push_unique(used_flags, f);
            }
            return chars.peek().is_none().then_some(flag);
        }
    }
    for f in matched {
        push_unique(used_flags, f);
    }
    None
}

fn push_unique(list: &mut Vec<&'static FlagSpec>, flag: &'static FlagSpec) {
    if !list.contains(&flag) {
        list.push(flag);
    }
}

/// Collects flags valid at the deepest spec, plus inherited ancestor flags,
/// deduplicating by spelling (innermost spec wins).
fn active_flag_specs(walk: &PreCursorWalk, include_used: bool) -> Vec<&'static FlagSpec> {
    let Some((&deepest, ancestors)) = walk.chain.split_last() else {
        return Vec::new();
    };
    let mut seen_spellings: BTreeSet<&'static str> = BTreeSet::new();
    let mut out = Vec::new();

    let mut push_from = |spec: &'static CommandSpec| {
        for flag in spec.flags {
            let duplicate = [flag.short, flag.long]
                .into_iter()
                .flatten()
                .any(|spelling| seen_spellings.contains(spelling));
            if duplicate {
                continue;
            }
            for spelling in [flag.short, flag.long].into_iter().flatten() {
                seen_spellings.insert(spelling);
            }
            if !include_used && !flag.repeatable && walk.used_flags.contains(&flag) {
                continue;
            }
            out.push(flag);
        }
    };

    push_from(deepest);
    for ancestor in ancestors.iter().rev() {
        if ancestor.inherit_flags {
            push_from(ancestor);
        }
    }
    out
}

/// Builds subcommand candidates matching `query` at the active spec level.
fn subcommand_candidates(walk: &PreCursorWalk, query: &str) -> Vec<Candidate> {
    if !walk.descending {
        return Vec::new();
    }
    let Some(&deepest) = walk.chain.last() else {
        return Vec::new();
    };
    if deepest.subcommands.is_empty() {
        return Vec::new();
    }
    let to_candidate = |sub: &'static CommandSpec| Candidate {
        value: sub.name.to_owned(),
        display: sub.name.to_owned(),
        description: Some(sub.summary.to_owned()),
        tag: Some("subcommands".to_owned()),
        kind: CandidateKind::Subcommand,
        source: SourceId::Builtin,
        weight: None,
        suffix: Suffix::Space,
    };

    if query.is_empty() {
        return deepest.subcommands.iter().map(to_candidate).collect();
    }

    let strong: Vec<Candidate> = deepest
        .subcommands
        .iter()
        .filter(|sub| starts_with_ignore_case(sub.name, query) || sub.is_named(query))
        .map(to_candidate)
        .collect();
    if !strong.is_empty() {
        return strong;
    }

    let boundary: Vec<Candidate> = deepest
        .subcommands
        .iter()
        .filter(|sub| matches_word_boundary(sub.name, query))
        .map(to_candidate)
        .collect();
    if !boundary.is_empty() {
        return boundary;
    }

    deepest
        .subcommands
        .iter()
        .filter(|sub| is_subsequence_ignore_case(sub.name, query))
        .map(to_candidate)
        .collect()
}

/// Builds flag candidates matching `query` at the active spec level.
fn flag_candidates(walk: &PreCursorWalk, query: &str) -> Vec<Candidate> {
    let available = active_flag_specs(walk, false);
    if available.is_empty() {
        return Vec::new();
    }

    if query == "-" {
        let mut out = Vec::new();
        for flag in &available {
            if let Some(short) = flag.short {
                out.push(flag_candidate(short, flag.description));
            }
            if let Some(long) = flag.long {
                out.push(flag_candidate(long, flag.description));
            }
        }
        return out;
    }

    if query == "--" {
        return available
            .iter()
            .filter_map(|flag| {
                flag.long
                    .filter(|long| long.starts_with("--"))
                    .map(|long| flag_candidate(long, flag.description))
            })
            .collect();
    }

    if let Some(long_rest) = query.strip_prefix("--") {
        return match_double_dash_flags(&available, query, long_rest);
    }

    let Some(rest) = query.strip_prefix('-') else {
        return Vec::new();
    };
    match_single_dash_flags(walk, &available, query, rest)
}

/// Matches `--long` flags with prefix priority, then word-boundary, then subsequence.
fn match_double_dash_flags(
    available: &[&'static FlagSpec],
    query: &str,
    long_rest: &str,
) -> Vec<Candidate> {
    let longs = || {
        available.iter().filter_map(|flag| {
            flag.long
                .filter(|long| long.starts_with("--"))
                .map(|long| (long, flag.description))
        })
    };

    let prefix: Vec<Candidate> = longs()
        .filter(|(long, _)| starts_with_ignore_case(long, query))
        .map(|(long, desc)| flag_candidate(long, desc))
        .collect();
    if !prefix.is_empty() {
        return prefix;
    }

    let boundary: Vec<Candidate> = longs()
        .filter(|(long, _)| {
            long.strip_prefix("--")
                .is_some_and(|name| matches_word_boundary(name, long_rest))
        })
        .map(|(long, desc)| flag_candidate(long, desc))
        .collect();
    if !boundary.is_empty() {
        return boundary;
    }

    longs()
        .filter(|(long, _)| {
            long.strip_prefix("--")
                .is_some_and(|name| is_subsequence_ignore_case(name, long_rest))
        })
        .map(|(long, desc)| flag_candidate(long, desc))
        .collect()
}

/// Matches single-dash short flags (`-x`), single-dash long flags (`find -name`),
/// short-flag bundles (`tar -xz` -> `-xzf`), and single-dash typos (`tar -extr` -> `--extract`).
fn match_single_dash_flags(
    walk: &PreCursorWalk,
    available: &[&'static FlagSpec],
    query: &str,
    rest: &str,
) -> Vec<Candidate> {
    if rest.chars().count() == 1 {
        let mut out = Vec::new();
        for flag in available {
            if let Some(short) = flag.short
                && short == query
            {
                out.push(flag_candidate(short, flag.description));
            }
            if let Some(long) = flag.long
                && !long.starts_with("--")
                && long.starts_with(query)
            {
                out.push(flag_candidate(long, flag.description));
            }
        }
        if !out.is_empty() {
            return out;
        }
        // Fallback: case-insensitive short/single-dash long, or `--<rest>...`.
        for flag in available {
            if let Some(short) = flag.short
                && short.eq_ignore_ascii_case(query)
            {
                out.push(flag_candidate(short, flag.description));
            }
            if let Some(long) = flag.long {
                let single_dash_match =
                    !long.starts_with("--") && starts_with_ignore_case(long, query);
                let double_dash_match = long
                    .strip_prefix("--")
                    .is_some_and(|name| starts_with_ignore_case(name, rest));
                if single_dash_match || double_dash_match {
                    out.push(flag_candidate(long, flag.description));
                }
            }
        }
        return out;
    }

    let mut out = Vec::new();
    for flag in available {
        if let Some(long) = flag.long
            && !long.starts_with("--")
            && starts_with_ignore_case(long, query)
        {
            out.push(flag_candidate(long, flag.description));
        }
    }

    match classify_short_bundle(walk, query, rest) {
        BundleState::Extendable => {
            for flag in available {
                if let Some(short) = flag.short
                    && let Some(ch) = single_short_char(short)
                    && !rest.contains(ch)
                {
                    let mut combined = String::with_capacity(query.len().saturating_add(1));
                    combined.push_str(query);
                    combined.push(ch);
                    out.push(flag_candidate(&combined, flag.description));
                }
            }
            return out;
        }
        BundleState::ExpectsValue => return out,
        BundleState::NotBundle => {}
    }

    if !out.is_empty() {
        return out;
    }

    // Typo recovery: `-extr` -> `--extract`.
    available
        .iter()
        .filter_map(|flag| {
            flag.long
                .and_then(|long| long.strip_prefix("--").map(|name| (long, name)))
                .filter(|(_, name)| starts_with_ignore_case(name, rest))
                .map(|(long, _)| flag_candidate(long, flag.description))
        })
        .collect()
}

/// Classification of a multi-character single-dash token like `-xz` or `-xzf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BundleState {
    /// Every character is a known boolean short flag, so another short flag may be appended.
    Extendable,
    /// A valid short bundle that already ends in (or passed) a value-taking flag.
    ExpectsValue,
    /// Not a valid short-flag bundle for the active spec.
    NotBundle,
}

fn classify_short_bundle(walk: &PreCursorWalk, query: &str, rest: &str) -> BundleState {
    let all_flags = active_flag_specs(walk, true);
    if all_flags.iter().any(|flag| flag.long == Some(query)) {
        return BundleState::NotBundle;
    }
    let mut buf = String::with_capacity(4);
    for ch in rest.chars() {
        if !ch.is_ascii_alphanumeric() {
            return BundleState::NotBundle;
        }
        buf.clear();
        buf.push('-');
        buf.push(ch);
        let Some(flag) = all_flags
            .iter()
            .copied()
            .find(|flag| flag.short == Some(buf.as_str()))
        else {
            return BundleState::NotBundle;
        };
        if flag.takes_value() {
            return BundleState::ExpectsValue;
        }
    }
    BundleState::Extendable
}

fn flag_candidate(spelling: &str, description: &str) -> Candidate {
    Candidate {
        value: spelling.to_owned(),
        display: spelling.to_owned(),
        description: Some(description.to_owned()),
        tag: Some("flags".to_owned()),
        kind: CandidateKind::Flag,
        source: SourceId::Builtin,
        weight: None,
        suffix: Suffix::Space,
    }
}

fn single_short_char(flag: &str) -> Option<char> {
    let mut chars = flag.chars();
    let dash = chars.next()?;
    let ch = chars.next()?;
    (dash == '-' && ch != '-' && chars.next().is_none()).then_some(ch)
}

fn starts_with_ignore_case(haystack: &str, prefix: &str) -> bool {
    let mut h = haystack.chars();
    prefix
        .chars()
        .all(|p| h.next().is_some_and(|c| c.eq_ignore_ascii_case(&p)))
}

fn is_subsequence_ignore_case(haystack: &str, query: &str) -> bool {
    let mut h = haystack.chars();
    query.chars().all(|q| h.any(|c| c.eq_ignore_ascii_case(&q)))
}

/// Returns whether `query` matches word initials / prefixes of `-`/`_`-separated
/// segments in `text` (for example `cp` -> `cherry-pick`, `at` -> `all-targets`).
fn matches_word_boundary(text: &str, query: &str) -> bool {
    let words: Vec<&str> = text
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect();
    if words.len() < 2 {
        return false;
    }
    let query_chars: Vec<char> = query.chars().collect();
    if query_chars.is_empty() {
        return false;
    }
    match_segments(&words, &query_chars)
}

fn match_segments(words: &[&str], query: &[char]) -> bool {
    if query.is_empty() {
        return true;
    }
    for (idx, word) in words.iter().enumerate() {
        let mut chars = word.chars();
        let Some(first) = chars.next() else {
            continue;
        };
        let Some(&q0) = query.first() else {
            return true;
        };
        if !first.eq_ignore_ascii_case(&q0) {
            continue;
        }
        // Try taking 1..=k characters anchored at this word's start.
        let mut matched = 1_usize;
        for &q in query.get(1..).unwrap_or_default() {
            if chars.any(|c| c.eq_ignore_ascii_case(&q)) {
                matched = matched.saturating_add(1);
            } else {
                break;
            }
        }
        let rest_words = words.get(idx.saturating_add(1)..).unwrap_or_default();
        for take in (1..=matched).rev() {
            let rest_query = query.get(take..).unwrap_or_default();
            if match_segments(rest_words, rest_query) {
                return true;
            }
        }
    }
    false
}
