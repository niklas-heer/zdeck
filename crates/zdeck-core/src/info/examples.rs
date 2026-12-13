//! Contextual example ranking and merging for the command info panel.
//!
//! Pure and deterministic: scores candidate examples from both live providers
//! (such as Carapace or local `tldr` pages) and the built-in static knowledge
//! base against the active command, subcommand chain, active flag, and already
//! typed flags, returning at most [`MAX_EXAMPLES`] concise, deduplicated lines.

use std::cmp::Reverse;

use crate::proto::{Candidate, CandidateKind, CommandInfoData, CursorContext, CursorPositionKind};

use super::spec::{CommandSpec, FlagSpec};
use super::{
    CommandWords, MAX_EXAMPLES, WRAPPERS, basename, is_assignment, is_flag_token, resolve_flag,
};

/// Where a candidate example originated (used as a tie-breaker on equal relevance).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExampleOrigin {
    /// Live provider metadata (Carapace, local `tldr`, or `CommandKnowledge`).
    Provider,
    /// The deepest matched built-in [`CommandSpec`] in the active chain.
    BuiltinDeepest,
    /// An ancestor [`CommandSpec`] in the active chain (fallback only).
    BuiltinAncestor,
}

impl ExampleOrigin {
    const fn priority(self) -> u8 {
        match self {
            Self::Provider => 3,
            Self::BuiltinDeepest => 2,
            Self::BuiltinAncestor => 1,
        }
    }
}

/// Extracted context used to score candidate examples for the current cursor.
struct ExampleContext<'a> {
    command: Option<&'a str>,
    command_aliases: &'a [&'static str],
    chain: &'a [&'static CommandSpec],
    subcommand_specs: &'a [&'static CommandSpec],
    raw_subcommands: Vec<&'a str>,
    cursor_word: Option<&'a str>,
    active_builtin_flag: Option<&'static FlagSpec>,
    active_raw_flag: Option<&'a str>,
    typed_builtin_flags: Vec<&'static FlagSpec>,
    typed_raw_flags: Vec<&'a str>,
}

/// Candidate example together with its source and deterministic original order.
struct ExampleCandidate<'a> {
    text: &'a str,
    origin: ExampleOrigin,
    order: usize,
}

/// Deterministic relevance key for ranking candidate examples (higher wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ExampleScore {
    /// How well the example matches the active subcommand chain (or lacks conflict).
    subcommand: u16,
    /// Match against the flag currently being typed, highlighted, or given a value.
    active_flag: u16,
    /// Match against other flags already typed earlier on the command line.
    typed_flags: u16,
    /// Source preference when contextual relevance is equal.
    origin: u8,
    /// Stable tie-breaker keeping earlier examples first.
    order: Reverse<usize>,
}

/// Merges and ranks provider and built-in examples against the full cursor context.
pub(super) fn rank_and_merge_examples(
    ctx: &CursorContext,
    selected: Option<&Candidate>,
    command: Option<&CommandWords<'_>>,
    provider: Option<&CommandInfoData>,
    chain: &[&'static CommandSpec],
    active_builtin_flag: Option<&'static FlagSpec>,
) -> Vec<String> {
    let example_ctx = build_example_context(ctx, selected, command, chain, active_builtin_flag);
    let mut candidates: Vec<ExampleCandidate<'_>> = Vec::new();
    let mut order: usize = 0;

    if let Some(info) = provider {
        for raw in &info.examples {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                candidates.push(ExampleCandidate {
                    text: trimmed,
                    origin: ExampleOrigin::Provider,
                    order,
                });
                order = order.saturating_add(1);
            }
        }
    }

    collect_builtin_candidates(&example_ctx, chain, &mut candidates, &mut order);

    if candidates.is_empty() {
        return Vec::new();
    }

    let mut scored: Vec<(ExampleScore, &str)> = candidates
        .into_iter()
        .map(|cand| (score_candidate(&cand, &example_ctx), cand.text))
        .collect();

    scored.sort_by_key(|row| Reverse(row.0));

    let mut out: Vec<String> = Vec::with_capacity(MAX_EXAMPLES);
    for (_, text) in scored {
        if out.len() >= MAX_EXAMPLES {
            break;
        }
        if !out.iter().any(|existing| existing == text) {
            out.push(text.to_owned());
        }
    }
    out
}

/// Collects built-in examples from the deepest spec and, when helpful, matching ancestors.
fn collect_builtin_candidates(
    ctx: &ExampleContext<'_>,
    chain: &[&'static CommandSpec],
    out: &mut Vec<ExampleCandidate<'_>>,
    order: &mut usize,
) {
    let Some((&deepest, ancestors)) = chain.split_last() else {
        return;
    };
    let mut deepest_count: usize = 0;
    for raw in deepest.examples {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            out.push(ExampleCandidate {
                text: trimmed,
                origin: ExampleOrigin::BuiltinDeepest,
                order: *order,
            });
            *order = order.saturating_add(1);
            deepest_count = deepest_count.saturating_add(1);
        }
    }
    if deepest_count >= MAX_EXAMPLES {
        return;
    }
    let expected_sub_score = u16::try_from(ctx.subcommand_specs.len())
        .unwrap_or(u16::MAX)
        .saturating_mul(100);
    for ancestor in ancestors.iter().rev() {
        let mut added_any = false;
        for raw in ancestor.examples {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if deepest_count > 0 && expected_sub_score > 0 {
                // Only borrow ancestor examples that match the full active
                // subcommand chain so sibling subcommands (e.g. `rollout restart`
                // while typing `rollout undo`) never leak into the panel.
                let tokens = parse_example_tokens(trimmed, ctx.command, ctx.command_aliases);
                if score_subcommands(ExampleOrigin::BuiltinAncestor, &tokens, ctx)
                    < expected_sub_score
                {
                    continue;
                }
            }
            out.push(ExampleCandidate {
                text: trimmed,
                origin: ExampleOrigin::BuiltinAncestor,
                order: *order,
            });
            *order = order.saturating_add(1);
            added_any = true;
        }
        if deepest_count == 0 && added_any {
            break;
        }
    }
}

/// Extracts subcommand, cursor word, active flag, and typed flag signals.
fn build_example_context<'a>(
    ctx: &'a CursorContext,
    selected: Option<&'a Candidate>,
    command: Option<&'a CommandWords<'a>>,
    chain: &'a [&'static CommandSpec],
    active_builtin_flag: Option<&'static FlagSpec>,
) -> ExampleContext<'a> {
    let root = chain.first().copied();
    let subcommand_specs = chain.get(1..).unwrap_or_default();

    let highlighted_flag = selected
        .filter(|cand| cand.kind == CandidateKind::Flag && !cand.value.is_empty())
        .map(|cand| cand.value.as_str());

    let active_raw_flag = highlighted_flag.or_else(|| match &ctx.position_kind {
        CursorPositionKind::FlagName if is_flag_token(&ctx.current_word) => {
            Some(ctx.current_word.as_str())
        }
        CursorPositionKind::FlagValue { flag } if is_flag_token(flag) => Some(flag.as_str()),
        _ => None,
    });

    let substituted_subcommand = selected.is_some_and(|cand| {
        cand.kind == CandidateKind::Subcommand
            && ctx.position_kind == CursorPositionKind::SubcommandOrArg
            && !cand.value.is_empty()
    });

    let mut raw_subcommands: Vec<&'a str> = Vec::new();
    let mut cursor_word: Option<&'a str> = None;
    let mut typed_builtin_flags: Vec<&'static FlagSpec> = Vec::new();
    let mut typed_raw_flags: Vec<&'a str> = Vec::new();

    if let Some(cmd) = command {
        let mut pending_value = false;
        for (index, word) in cmd.rest.iter().enumerate() {
            let is_cursor = cmd.cursor_in_rest == Some(index);
            if pending_value {
                pending_value = false;
                continue;
            }
            if word == "--" {
                break;
            }
            if is_flag_token(word) {
                if !is_cursor {
                    if let Some(found) = resolve_flag(chain, word, false) {
                        if !typed_builtin_flags.contains(&found.flag) {
                            typed_builtin_flags.push(found.flag);
                        }
                        if found.needs_value {
                            pending_value = true;
                        }
                    }
                    let flag_name = strip_flag_value(word);
                    if !typed_raw_flags.contains(&flag_name) {
                        typed_raw_flags.push(flag_name);
                    }
                }
                continue;
            }
            if word.trim().is_empty() {
                continue;
            }
            if is_cursor && !substituted_subcommand {
                if !matches!(ctx.position_kind, CursorPositionKind::FlagValue { .. }) {
                    cursor_word = Some(word.as_str());
                }
            } else if raw_subcommands.len() < 3 && is_subcommand_like(word) {
                raw_subcommands.push(word.as_str());
            }
        }
    }

    ExampleContext {
        command: root
            .map(|spec| spec.name)
            .or_else(|| command.map(|cmd| basename(&cmd.name))),
        command_aliases: root.map_or(&[], |spec| spec.aliases),
        chain,
        subcommand_specs,
        raw_subcommands,
        cursor_word,
        active_builtin_flag,
        active_raw_flag,
        typed_builtin_flags,
        typed_raw_flags,
    }
}

fn score_candidate(cand: &ExampleCandidate<'_>, ctx: &ExampleContext<'_>) -> ExampleScore {
    let tokens = parse_example_tokens(cand.text, ctx.command, ctx.command_aliases);
    let subcommand = score_subcommands(cand.origin, &tokens, ctx);
    let active_flag = score_active_flag(&tokens, ctx);
    let typed_flags = score_typed_flags(&tokens, ctx);

    ExampleScore {
        subcommand,
        active_flag,
        typed_flags,
        origin: cand.origin.priority(),
        order: Reverse(cand.order),
    }
}

/// Parsed tokens from the relevant pipeline segment of a single example.
struct ExampleTokens<'a> {
    /// Non-flag words following the command name (stopping at `--`).
    positionals: Vec<&'a str>,
    /// Flag tokens (such as `-b`, `-czf`, `--all-targets`, `--dry-run=client`).
    flags: Vec<&'a str>,
}

/// Extracts positional and flag tokens from the segment of `example` that
/// invokes `command` (handling pipelines such as `curl ... | jq ...`).
fn parse_example_tokens<'a>(
    example: &'a str,
    command: Option<&str>,
    command_aliases: &[&str],
) -> ExampleTokens<'a> {
    let segment = select_command_segment(example, command, command_aliases);
    let mut positionals = Vec::new();
    let mut flags = Vec::new();
    let mut found_command = false;
    let mut after_wrapper = false;

    for raw in segment.split_whitespace() {
        let token = trim_shell_punctuation(raw);
        if token.is_empty() {
            continue;
        }
        if !found_command {
            let base = basename(token);
            let skip = is_assignment(token)
                || WRAPPERS.contains(&base)
                || (after_wrapper && token.starts_with('-'));
            if skip {
                after_wrapper = after_wrapper || WRAPPERS.contains(&base);
                continue;
            }
            found_command = true;
            continue;
        }
        if token == "--" {
            break;
        }
        if is_flag_token(token) {
            flags.push(token);
        } else {
            positionals.push(token);
        }
    }

    ExampleTokens { positionals, flags }
}

fn select_command_segment<'a>(
    example: &'a str,
    command: Option<&str>,
    command_aliases: &[&str],
) -> &'a str {
    let Some(cmd) = command else {
        return example;
    };
    for segment in example.split('|') {
        if let Some(first) = first_command_word(segment) {
            let base = basename(first);
            if base == cmd || command_aliases.contains(&base) {
                return segment;
            }
        }
    }
    example
}

fn first_command_word(segment: &str) -> Option<&str> {
    let mut after_wrapper = false;
    for raw in segment.split_whitespace() {
        let token = trim_shell_punctuation(raw);
        if token.is_empty() {
            continue;
        }
        let base = basename(token);
        let skip = is_assignment(token)
            || WRAPPERS.contains(&base)
            || (after_wrapper && token.starts_with('-'));
        if skip {
            after_wrapper = after_wrapper || WRAPPERS.contains(&base);
            continue;
        }
        return Some(token);
    }
    None
}

fn score_subcommands(
    origin: ExampleOrigin,
    tokens: &ExampleTokens<'_>,
    ctx: &ExampleContext<'_>,
) -> u16 {
    if !ctx.subcommand_specs.is_empty() {
        let mut matched: u16 = 0;
        let mut search_from: usize = 0;
        for spec in ctx.subcommand_specs {
            let pos = tokens
                .positionals
                .get(search_from..)
                .and_then(|slice| slice.iter().position(|tok| spec.is_named(tok)));
            if let Some(offset) = pos {
                matched = matched.saturating_add(1);
                search_from = search_from.saturating_add(offset).saturating_add(1);
            } else {
                break;
            }
        }
        let expected = u16::try_from(ctx.subcommand_specs.len()).unwrap_or(u16::MAX);
        // Examples authored directly on the deepest matched built-in spec belong
        // to that full subcommand chain even if written with a shorthand form.
        if origin == ExampleOrigin::BuiltinDeepest {
            return expected.saturating_mul(100);
        }
        return matched.saturating_mul(100);
    }

    let mut score: u16 = 0;
    if !ctx.raw_subcommands.is_empty() {
        let mut search_from: usize = 0;
        for sub in &ctx.raw_subcommands {
            let pos = tokens
                .positionals
                .get(search_from..)
                .and_then(|slice| slice.iter().position(|tok| tok.eq_ignore_ascii_case(sub)));
            if let Some(offset) = pos {
                score = score.saturating_add(100);
                search_from = search_from.saturating_add(offset).saturating_add(1);
            } else {
                break;
            }
        }
    }

    if let Some(word) = ctx.cursor_word
        && let Some(first_pos) = tokens.positionals.first()
    {
        if first_pos.eq_ignore_ascii_case(word) {
            score = score.saturating_add(80);
        } else if word.len() >= 2
            && first_pos
                .get(..word.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(word))
        {
            score = score.saturating_add(30);
        }
    }

    score
}

fn score_active_flag(tokens: &ExampleTokens<'_>, ctx: &ExampleContext<'_>) -> u16 {
    let mut best: u16 = 0;

    if let Some(raw) = ctx.active_raw_flag {
        let raw_score = match_raw_flag_score(tokens, raw, ctx.chain);
        best = best.max(raw_score);
    }

    if let Some(flag) = ctx.active_builtin_flag
        && example_matches_flag_spec(tokens, flag, ctx.chain)
    {
        // Boost builtin flag match (supports short/long equivalence such as
        // typing `--create` matching `-c` in `tar -czf`) while still letting
        // multi-flag bundles (`-cz` matching `-czf`) outrank single-flag hits.
        best = best.max(190);
    }

    best
}

fn score_typed_flags(tokens: &ExampleTokens<'_>, ctx: &ExampleContext<'_>) -> u16 {
    let mut score: u16 = 0;
    for flag in &ctx.typed_builtin_flags {
        if Some(*flag) == ctx.active_builtin_flag {
            continue;
        }
        if example_matches_flag_spec(tokens, flag, ctx.chain) {
            score = score.saturating_add(50);
        }
    }
    for raw in &ctx.typed_raw_flags {
        if Some(*raw) == ctx.active_raw_flag {
            continue;
        }
        if resolve_flag(ctx.chain, raw, false).is_some() {
            continue;
        }
        if match_raw_flag_score(tokens, raw, ctx.chain) > 0 {
            score = score.saturating_add(40);
        }
    }
    score
}

/// Returns whether `tokens` uses `flag` (exact spelling, `--long=val`, or
/// inside a short-flag bundle such as `-czf` or `-sb`).
fn example_matches_flag_spec(
    tokens: &ExampleTokens<'_>,
    flag: &FlagSpec,
    chain: &[&'static CommandSpec],
) -> bool {
    let short_char = flag.short.and_then(single_short_char);
    for token in &tokens.flags {
        let name = strip_flag_value(token);
        if flag.matches(name) {
            return true;
        }
        if let Some(target_ch) = short_char
            && short_bundle_contains(token, target_ch, chain)
        {
            return true;
        }
    }
    false
}

/// Scores how well `tokens` matches a raw flag token (exact, short bundle
/// overlap, or long-flag prefix).
fn match_raw_flag_score(
    tokens: &ExampleTokens<'_>,
    raw_flag: &str,
    chain: &[&'static CommandSpec],
) -> u16 {
    let raw = strip_flag_value(raw_flag);
    let mut best: u16 = 0;

    for token in &tokens.flags {
        let name = strip_flag_value(token);
        if name == raw {
            return 260;
        }
        if raw.starts_with("--") && raw.len() >= 4 && name.starts_with(raw) {
            best = best.max(120);
        }
    }

    if let Some(bundle_chars) = short_bundle_chars(raw, chain) {
        for token in &tokens.flags {
            let mut matched: u16 = 0;
            for ch in bundle_chars.chars() {
                if short_bundle_contains(token, ch, chain)
                    || single_short_char(strip_flag_value(token)) == Some(ch)
                {
                    matched = matched.saturating_add(1);
                }
            }
            if matched > 0 {
                // Prefer examples matching more flags from a typed bundle (e.g.
                // `tar -cz` prefers `-czf` over `-xzf`).
                let score = 160_u16.saturating_add(matched.saturating_mul(25));
                best = best.max(score);
            }
        }
    }

    best
}

fn short_bundle_chars<'a>(token: &'a str, chain: &[&'static CommandSpec]) -> Option<&'a str> {
    let rest = token.strip_prefix('-')?;
    if rest.is_empty() || rest.starts_with('-') {
        return None;
    }
    // Single-dash long flags such as `find -name` are not short-flag bundles.
    if is_known_single_dash_long_flag(token, chain) {
        return None;
    }
    if rest.len() > 6 || !rest.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    Some(rest)
}

/// Checks whether a single-dash short bundle such as `-czf` or `-sb` contains
/// `target`, respecting getopt value-taking short flags (`-fout.tar`).
fn short_bundle_contains(token: &str, target: char, chain: &[&'static CommandSpec]) -> bool {
    let Some(rest) = token.strip_prefix('-') else {
        return false;
    };
    if rest.len() < 2 || rest.starts_with('-') {
        return false;
    }
    if is_known_single_dash_long_flag(token, chain) {
        return false;
    }
    // Without a spec chain, skip words that look like single-dash long flags
    // (long lowercase words such as `-maxdepth` or `-iname`).
    if chain.is_empty() && rest.len() > 5 && rest.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }

    let mut buf = String::with_capacity(2);
    for ch in rest.chars() {
        if !ch.is_ascii_alphanumeric() {
            return false;
        }
        if ch == target {
            return true;
        }
        buf.clear();
        buf.push('-');
        buf.push(ch);
        let takes_value = chain
            .iter()
            .rev()
            .find_map(|spec| spec.flags.iter().find(|f| f.short == Some(buf.as_str())))
            .is_some_and(FlagSpec::takes_value);
        if takes_value {
            // Remaining characters belong to this flag's attached value.
            return false;
        }
    }
    false
}

fn is_known_single_dash_long_flag(token: &str, chain: &[&'static CommandSpec]) -> bool {
    chain
        .iter()
        .any(|spec| spec.flags.iter().any(|flag| flag.long == Some(token)))
}

fn single_short_char(flag: &str) -> Option<char> {
    let mut chars = flag.chars();
    let dash = chars.next()?;
    let ch = chars.next()?;
    (dash == '-' && ch != '-' && chars.next().is_none()).then_some(ch)
}

fn strip_flag_value(token: &str) -> &str {
    token
        .split_once('=')
        .filter(|_| token.starts_with("--"))
        .map_or(token, |(name, _)| name)
}

fn trim_shell_punctuation(token: &str) -> &str {
    token.trim_matches(|ch: char| matches!(ch, ';' | '&' | '(' | ')'))
}

fn is_subcommand_like(word: &str) -> bool {
    !word.is_empty()
        && !word.contains('/')
        && !word.starts_with('<')
        && !word.starts_with('$')
        && !word.starts_with('\'')
        && !word.starts_with('"')
        && !word.contains('=')
}
