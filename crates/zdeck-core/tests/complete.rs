//! Acceptance tests for completion merging, matching, ranking, and LCP.

use zdeck_core::complete::{RankedCandidate, longest_common_prefix, merge_and_rank, refilter};
use zdeck_core::{Candidate, CandidateKind, CursorPositionKind, SourceId, Suffix};

/// Deterministic `SplitMix64` generator so shuffles are reproducible from a seed.
struct SplitMix64(u64);

impl SplitMix64 {
    const fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Returns a value in `0..bound` (`0` when `bound` is zero).
    fn below(&mut self, bound: usize) -> usize {
        let bound = u64::try_from(bound).unwrap_or(u64::MAX);
        self.next()
            .checked_rem(bound)
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(0)
    }

    /// Fisher-Yates shuffle.
    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i.saturating_add(1));
            items.swap(i, j);
        }
    }
}

fn candidate(value: &str, kind: CandidateKind, source: SourceId) -> Candidate {
    Candidate {
        value: value.into(),
        display: value.into(),
        description: None,
        tag: None,
        kind,
        source,
        weight: None,
        suffix: Suffix::None,
    }
}

fn with(mut base: Candidate, edit: impl FnOnce(&mut Candidate)) -> Candidate {
    edit(&mut base);
    base
}

/// A realistic mix of overlapping replies from several providers.
fn corpus() -> Vec<Candidate> {
    use CandidateKind::{Command, Directory, File, Flag, Subcommand};
    use SourceId::{Builtin, Carapace, Filesystem, PathCommands, Zoxide, Zsh};
    vec![
        with(candidate("git", Command, PathCommands), |c| {
            c.weight = Some(40);
        }),
        with(candidate("git", Command, Zsh), |c| {
            c.description = Some("zsh: git".into());
            c.suffix = Suffix::Space;
        }),
        with(candidate("git", Command, Carapace), |c| {
            c.description = Some("distributed version control".into());
        }),
        candidate("git-checkout", Subcommand, Carapace),
        with(candidate("git-checkout", Subcommand, Zsh), |c| {
            c.description = Some("switch branches".into());
            c.tag = Some("subcommands".into());
        }),
        candidate("gitk", Command, PathCommands),
        with(candidate("gcc", Command, PathCommands), |c| {
            c.weight = Some(3);
        }),
        with(candidate("gco", Command, Builtin), |c| {
            c.description = Some("alias for git checkout".into());
        }),
        candidate("Gemfile", File, Filesystem),
        with(candidate("goals/", Directory, Zoxide), |c| {
            c.weight = Some(900);
        }),
        with(candidate("goals/", Directory, Filesystem), |c| {
            c.suffix = Suffix::Slash;
        }),
        candidate("--global", Flag, Carapace),
        with(candidate("--global", Flag, Zsh), |c| {
            c.description = Some("use global config".into());
        }),
        candidate("größe", File, Filesystem),
        candidate("grün", File, Filesystem),
        with(candidate("go", Command, PathCommands), |c| {
            c.display = "go (toolchain)".into();
        }),
        candidate("g", Command, Builtin),
        candidate("G", Command, Zsh),
        candidate("unrelated", Command, PathCommands),
    ]
}

fn positions() -> Vec<CursorPositionKind> {
    vec![
        CursorPositionKind::CommandPosition,
        CursorPositionKind::SubcommandOrArg,
        CursorPositionKind::FlagName,
        CursorPositionKind::DirectoryArg,
        CursorPositionKind::RedirectTarget,
        CursorPositionKind::Empty,
    ]
}

const QUERIES: [&str; 9] = ["", "g", "G", "gi", "gco", "git", "glo", "gr", "ö"];

#[test]
fn ranking_is_invariant_under_input_permutations() {
    let base = corpus();
    for position in positions() {
        for query in QUERIES {
            let expected = merge_and_rank(&base, query, &position);
            let mut rng = SplitMix64(0x5EED ^ u64::try_from(query.len()).unwrap());
            for _ in 0..48 {
                let mut shuffled = base.clone();
                rng.shuffle(&mut shuffled);
                let actual = merge_and_rank(&shuffled, query, &position);
                assert_eq!(
                    actual, expected,
                    "query {query:?} at {position:?} depends on input order"
                );
            }
        }
    }
}

#[test]
fn ranking_is_invariant_under_reply_batching() {
    let base = corpus();
    let position = CursorPositionKind::CommandPosition;
    let expected = merge_and_rank(&base, "g", &position);
    let mut rng = SplitMix64(7);
    for _ in 0..32 {
        let mut shuffled = base.clone();
        rng.shuffle(&mut shuffled);
        let split = rng.below(shuffled.len());
        let (first, second) = shuffled.split_at(split);
        // Replies arrive in two batches; the caller accumulates raw replies.
        let mut accumulated = second.to_vec();
        accumulated.extend_from_slice(first);
        assert_eq!(merge_and_rank(&accumulated, "g", &position), expected);
    }
}

#[test]
fn ranking_is_a_strict_total_order_without_duplicates() {
    let ranked = merge_and_rank(&corpus(), "", &CursorPositionKind::CommandPosition);
    let mut keys: Vec<_> = ranked
        .iter()
        .map(|r| (r.candidate.value.clone(), r.candidate.kind))
        .collect();
    let total = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), total, "merged output contains duplicates");
}

#[test]
fn carapace_description_wins_regardless_of_order() {
    let zsh = with(
        candidate("--global", CandidateKind::Flag, SourceId::Zsh),
        |c| c.description = Some("zsh text".into()),
    );
    let carapace = with(
        candidate("--global", CandidateKind::Flag, SourceId::Carapace),
        |c| c.description = Some("carapace text".into()),
    );
    let builtin = with(
        candidate("--global", CandidateKind::Flag, SourceId::Builtin),
        |c| {
            c.description = Some("builtin text".into());
            c.weight = Some(12);
            c.suffix = Suffix::Equals;
        },
    );
    let replies = [zsh, carapace, builtin];
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for order in orders {
        let input: Vec<_> = order.iter().map(|i| replies[*i].clone()).collect();
        let ranked = merge_and_rank(&input, "", &CursorPositionKind::FlagName);
        assert_eq!(ranked.len(), 1);
        let merged = &ranked[0].candidate;
        assert_eq!(merged.description.as_deref(), Some("carapace text"));
        assert_eq!(merged.weight, Some(12));
        assert_eq!(merged.suffix, Suffix::Equals);
        assert_eq!(merged.source, SourceId::Carapace);
    }
}

#[test]
fn match_indices_are_valid_char_indices_into_display() {
    let base = corpus();
    for position in positions() {
        for query in QUERIES {
            for ranked in merge_and_rank(&base, query, &position) {
                let len = ranked.candidate.display.chars().count();
                assert!(
                    ranked.match_indices.iter().all(|index| *index < len),
                    "indices {:?} out of bounds for {:?}",
                    ranked.match_indices,
                    ranked.candidate.display
                );
                assert!(
                    ranked.match_indices.windows(2).all(|w| w[0] < w[1]),
                    "indices {:?} not strictly increasing",
                    ranked.match_indices
                );
                if query.is_empty() {
                    assert_eq!(ranked.match_indices, Vec::<usize>::new());
                }
            }
        }
    }
}

#[test]
fn match_tiers_order_results() {
    use CandidateKind::Command;
    use SourceId::PathCommands;
    let input = [
        candidate("xgxixtx", Command, PathCommands),
        candidate("get-it", Command, PathCommands),
        candidate("Gitk", Command, PathCommands),
        candidate("gitk", Command, PathCommands),
        candidate("git", Command, PathCommands),
        candidate("nope", Command, PathCommands),
    ];
    let ranked = merge_and_rank(&input, "git", &CursorPositionKind::CommandPosition);
    let values: Vec<_> = ranked.iter().map(|r| r.candidate.value.as_str()).collect();
    assert_eq!(values, ["git", "gitk", "Gitk", "get-it", "xgxixtx"]);
}

#[test]
fn acronym_matches_rank_above_fuzzy_and_highlight_word_starts() {
    let input = [
        candidate("gxcxo", CandidateKind::Command, SourceId::PathCommands),
        candidate("gc-config", CandidateKind::Command, SourceId::PathCommands),
        candidate(
            "git-checkout",
            CandidateKind::Command,
            SourceId::PathCommands,
        ),
    ];
    let ranked = merge_and_rank(&input, "gco", &CursorPositionKind::CommandPosition);
    assert_eq!(ranked.len(), 3);
    assert_eq!(
        ranked[2].candidate.value, "gxcxo",
        "fuzzy-only match ranks last"
    );
    let indices = |value: &str| {
        ranked
            .iter()
            .find(|r| r.candidate.value == value)
            .map(|r| r.match_indices.clone())
            .unwrap()
    };
    assert_eq!(indices("git-checkout"), vec![0, 4, 9]);
    assert_eq!(indices("gc-config"), vec![0, 3, 4]);
}

#[test]
fn source_priority_follows_cursor_position() {
    let fs = candidate("docs", CandidateKind::Directory, SourceId::Filesystem);
    let z = candidate("dotfiles", CandidateKind::Directory, SourceId::Zoxide);
    let input = [fs, z];

    let dir = merge_and_rank(&input, "d", &CursorPositionKind::DirectoryArg);
    assert_eq!(dir[0].candidate.value, "dotfiles");

    let redirect = merge_and_rank(&input, "d", &CursorPositionKind::RedirectTarget);
    assert_eq!(redirect[0].candidate.value, "docs");
}

#[test]
fn refilter_matches_a_fresh_merge() {
    let base = corpus();
    let position = CursorPositionKind::CommandPosition;
    let broad: Vec<RankedCandidate> = merge_and_rank(&base, "g", &position);
    for query in ["gi", "git", "gco", "gr", "ö", "zzz"] {
        assert_eq!(
            refilter(&broad, query, &position),
            merge_and_rank(&base, query, &position),
            "refilter diverged for {query:?}"
        );
    }
}

fn ranked(values: &[&str]) -> Vec<RankedCandidate> {
    values
        .iter()
        .map(|value| RankedCandidate {
            candidate: candidate(value, CandidateKind::File, SourceId::Filesystem),
            match_indices: Vec::new(),
            class: zdeck_core::complete::MatchClass::Prefix,
        })
        .collect()
}

#[test]
fn longest_common_prefix_cases() {
    assert_eq!(longest_common_prefix(&[]), "");
    assert_eq!(longest_common_prefix(&ranked(&["solo"])), "solo");
    assert_eq!(longest_common_prefix(&ranked(&["alpha", "beta"])), "");
    assert_eq!(
        longest_common_prefix(&ranked(&["checkout", "cherry-pick"])),
        "che"
    );
    assert_eq!(
        longest_common_prefix(&ranked(&["größe", "größer"])),
        "größe"
    );
    assert_eq!(longest_common_prefix(&ranked(&["äpfel", "öl"])), "");
    assert_eq!(longest_common_prefix(&ranked(&["日本語", "日本"])), "日本");
}

// --- empty-query ordering --------------------------------------------------

fn values(ranked: &[RankedCandidate]) -> Vec<&str> {
    ranked.iter().map(|r| r.candidate.value.as_str()).collect()
}

#[test]
fn empty_query_sorts_by_name_not_shortest_first() {
    let input: Vec<_> = ["status", "add", "cherry-pick", "am", "bisect"]
        .iter()
        .map(|value| candidate(value, CandidateKind::Subcommand, SourceId::Carapace))
        .collect();
    let ranked = merge_and_rank(&input, "", &CursorPositionKind::SubcommandOrArg);
    assert_eq!(
        values(&ranked),
        ["add", "am", "bisect", "cherry-pick", "status"]
    );
}

#[test]
fn empty_query_orders_by_source_then_frecency_then_name() {
    use CandidateKind::Subcommand;
    let input = vec![
        candidate("zz-zsh", Subcommand, SourceId::Zsh),
        candidate("long-carapace-name", Subcommand, SourceId::Carapace),
        with(
            candidate("frequent-but-long", Subcommand, SourceId::Carapace),
            |c| {
                c.weight = Some(500);
            },
        ),
        candidate("ab", Subcommand, SourceId::Carapace),
    ];
    let ranked = merge_and_rank(&input, "", &CursorPositionKind::SubcommandOrArg);
    // Carapace outranks Zsh here; frecency first, then plain byte order.
    assert_eq!(
        values(&ranked),
        ["frequent-but-long", "ab", "long-carapace-name", "zz-zsh"]
    );
}

#[test]
fn empty_query_ordering_is_permutation_invariant() {
    let base: Vec<_> = ["push", "pull", "p", "prune", "pack-refs", "pr"]
        .iter()
        .map(|value| candidate(value, CandidateKind::Subcommand, SourceId::Carapace))
        .collect();
    let expected = merge_and_rank(&base, "", &CursorPositionKind::SubcommandOrArg);
    assert_eq!(
        values(&expected),
        ["p", "pack-refs", "pr", "prune", "pull", "push"]
    );
    let mut rng = SplitMix64(0xE4D7);
    for _ in 0..32 {
        let mut shuffled = base.clone();
        rng.shuffle(&mut shuffled);
        assert_eq!(
            merge_and_rank(&shuffled, "", &CursorPositionKind::SubcommandOrArg),
            expected
        );
    }
}

#[test]
fn non_empty_query_still_prefers_shorter_display_on_ties() {
    // "st" scores identically as a prefix of both names; the shorter wins.
    let input: Vec<_> = ["stash-list", "stat"]
        .iter()
        .map(|value| candidate(value, CandidateKind::Subcommand, SourceId::Carapace))
        .collect();
    let ranked = merge_and_rank(&input, "st", &CursorPositionKind::SubcommandOrArg);
    assert_eq!(values(&ranked), ["stat", "stash-list"]);
}

// --- behavioral parity tests against unoptimized reference oracle ----------

mod oracle {
    use std::cmp::{Ordering, Reverse};
    use std::collections::{BTreeMap, BTreeSet};

    use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
    use nucleo_matcher::{Config, Matcher, Utf32Str};
    use zdeck_core::complete::{MatchClass, RankedCandidate};
    use zdeck_core::{Candidate, CandidateKind, CursorPositionKind, SourceId, Suffix};

    const ALL_SOURCES: [SourceId; 9] = [
        SourceId::Filesystem,
        SourceId::PathCommands,
        SourceId::Carapace,
        SourceId::Zsh,
        SourceId::Atuin,
        SourceId::Zoxide,
        SourceId::Git,
        SourceId::Builtin,
        SourceId::Plugin,
    ];

    const fn preferred_sources(position: &CursorPositionKind) -> &'static [SourceId] {
        match position {
            CursorPositionKind::CommandPosition | CursorPositionKind::Empty => &[
                SourceId::Builtin,
                SourceId::PathCommands,
                SourceId::Plugin,
                SourceId::Carapace,
                SourceId::Zsh,
                SourceId::Filesystem,
            ],
            CursorPositionKind::DirectoryArg => &[
                SourceId::Zoxide,
                SourceId::Filesystem,
                SourceId::Plugin,
                SourceId::Carapace,
                SourceId::Zsh,
            ],
            CursorPositionKind::FlagName
            | CursorPositionKind::SubcommandOrArg
            | CursorPositionKind::FlagValue { .. } => &[
                SourceId::Plugin,
                SourceId::Packages,
                SourceId::Carapace,
                SourceId::Discovery,
                SourceId::Zsh,
                SourceId::Builtin,
                SourceId::Filesystem,
            ],
            CursorPositionKind::RedirectTarget => &[
                SourceId::Filesystem,
                SourceId::Plugin,
                SourceId::Zsh,
                SourceId::Carapace,
            ],
            CursorPositionKind::VariableName => &[
                SourceId::Zsh,
                SourceId::Builtin,
                SourceId::Plugin,
                SourceId::Carapace,
            ],
        }
    }

    fn source_priority(position: &CursorPositionKind, source: SourceId) -> usize {
        let preferred = preferred_sources(position);
        if let Some(index) = preferred.iter().position(|listed| *listed == source) {
            return index;
        }
        let unlisted = ALL_SOURCES
            .iter()
            .filter(|candidate| !preferred.contains(candidate))
            .position(|candidate| *candidate == source)
            .unwrap_or(ALL_SOURCES.len());
        preferred.len().saturating_add(unlisted)
    }

    const fn metadata_rank(source: SourceId) -> u8 {
        match source {
            SourceId::Plugin => 0,
            SourceId::Packages => 1,
            SourceId::Carapace => 2,
            SourceId::Discovery => 3,
            SourceId::Zsh => 4,
            SourceId::Builtin => 5,
            SourceId::Zoxide => 6,
            SourceId::PathCommands => 7,
            SourceId::Filesystem => 8,
            SourceId::Atuin => 9,
            SourceId::Git => 10,
            SourceId::Cobra => 11,
            SourceId::Files => 12,
            SourceId::XRay => 13,
            SourceId::CommandKnowledge => 14,
        }
    }

    const fn suffix_specificity(suffix: Suffix) -> u8 {
        match suffix {
            Suffix::None => 0,
            Suffix::Space => 1,
            Suffix::Equals => 2,
            Suffix::Slash => 3,
        }
    }

    const fn dedup_kind(kind: CandidateKind) -> CandidateKind {
        match kind {
            CandidateKind::UserCommand => CandidateKind::Command,
            CandidateKind::Package => CandidateKind::Value,
            other => other,
        }
    }

    const fn kind_specificity(kind: CandidateKind) -> u8 {
        match kind {
            CandidateKind::UserCommand | CandidateKind::Package => 1,
            _ => 0,
        }
    }

    fn non_empty(text: Option<&String>) -> Option<&str> {
        text.map(String::as_str).filter(|value| !value.is_empty())
    }

    fn pick_text<'a>(
        group: &[&'a Candidate],
        field: impl Fn(&'a Candidate) -> Option<&'a String>,
    ) -> Option<String> {
        group
            .iter()
            .filter_map(|candidate| {
                non_empty(field(candidate)).map(|text| (metadata_rank(candidate.source), text))
            })
            .min()
            .map(|(_, text)| text.to_owned())
    }

    fn pick_display(group: &[&Candidate], value: &str) -> String {
        group
            .iter()
            .map(|candidate| {
                (
                    Reverse(!candidate.display.is_empty()),
                    metadata_rank(candidate.source),
                    candidate.display.as_str(),
                )
            })
            .min()
            .map_or(
                value,
                |(Reverse(present), _, display)| if present { display } else { value },
            )
            .to_owned()
    }

    fn merge_candidates(candidates: &[Candidate], position: &CursorPositionKind) -> Vec<Candidate> {
        let mut groups: BTreeMap<(&str, CandidateKind), Vec<&Candidate>> = BTreeMap::new();
        for candidate in candidates {
            groups
                .entry((candidate.value.as_str(), dedup_kind(candidate.kind)))
                .or_default()
                .push(candidate);
        }
        groups
            .into_iter()
            .filter_map(|((value, bucket_kind), group)| {
                let kind = group
                    .iter()
                    .map(|c| (kind_specificity(c.kind), c.kind))
                    .max()
                    .map_or(bucket_kind, |(_, k)| k);
                let source = group
                    .iter()
                    .map(|c| (source_priority(position, c.source), c.source))
                    .min()
                    .map(|(_, s)| s)?;
                let weight = group.iter().filter_map(|c| c.weight).max();
                let suffix = group
                    .iter()
                    .map(|c| (suffix_specificity(c.suffix), c.suffix))
                    .max()
                    .map_or(Suffix::None, |(_, s)| s);
                Some(Candidate {
                    value: value.to_owned(),
                    display: pick_display(&group, value),
                    description: pick_text(&group, |c| c.description.as_ref()),
                    tag: pick_text(&group, |c| c.tag.as_ref()),
                    kind,
                    source,
                    weight,
                    suffix,
                })
            })
            .collect()
    }

    fn eq_ignore_case(a: char, b: char) -> bool {
        a == b || a.to_lowercase().eq(b.to_lowercase())
    }

    fn starts_with_ignore_case(text: &str, query: &[char]) -> bool {
        let mut chars = text.chars();
        query
            .iter()
            .all(|q| chars.next().is_some_and(|c| eq_ignore_case(c, *q)))
    }

    fn words(text: &str) -> Vec<Vec<(usize, char)>> {
        let mut words: Vec<Vec<(usize, char)>> = Vec::new();
        let mut current: Vec<(usize, char)> = Vec::new();
        let mut previous: Option<char> = None;
        for (index, ch) in text.chars().enumerate() {
            if ch.is_alphanumeric() {
                let camel_break = previous.is_some_and(|p| p.is_lowercase() && ch.is_uppercase());
                if camel_break && !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
                current.push((index, ch));
            } else if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            previous = Some(ch);
        }
        if !current.is_empty() {
            words.push(current);
        }
        words
    }

    fn anchored_subsequence(word: &[(usize, char)], query: &[char]) -> Vec<usize> {
        let mut positions = Vec::new();
        let mut letters = word.iter();
        let mut wanted = query.iter();
        match (letters.next(), wanted.next()) {
            (Some((index, letter)), Some(first)) if eq_ignore_case(*letter, *first) => {
                positions.push(*index);
            }
            _ => return positions,
        }
        for q in wanted {
            match letters.find(|(_, letter)| eq_ignore_case(*letter, *q)) {
                Some((index, _)) => positions.push(*index),
                None => break,
            }
        }
        positions
    }

    fn search_words(
        words: &[Vec<(usize, char)>],
        query: &[char],
        query_at: usize,
        word_at: usize,
        failed: &mut BTreeSet<(usize, usize)>,
        indices: &mut Vec<usize>,
    ) -> bool {
        let Some(rest) = query.get(query_at..) else {
            return false;
        };
        if rest.is_empty() {
            return true;
        }
        if failed.contains(&(query_at, word_at)) {
            return false;
        }
        for (offset, word) in words.iter().enumerate().skip(word_at) {
            let positions = anchored_subsequence(word, rest);
            for take in (1..=positions.len()).rev() {
                let mark = indices.len();
                indices.extend(positions.iter().take(take).copied());
                let (Some(next_query), Some(next_word)) =
                    (query_at.checked_add(take), offset.checked_add(1))
                else {
                    indices.truncate(mark);
                    continue;
                };
                if search_words(words, query, next_query, next_word, failed, indices) {
                    return true;
                }
                indices.truncate(mark);
            }
        }
        failed.insert((query_at, word_at));
        false
    }

    fn word_boundary_match(text: &str, query: &[char]) -> Option<Vec<usize>> {
        if query.is_empty() {
            return None;
        }
        let words = words(text);
        let mut failed = BTreeSet::new();
        let mut indices = Vec::with_capacity(query.len());
        search_words(&words, query, 0, 0, &mut failed, &mut indices).then_some(indices)
    }

    fn tier(text: &str, query: &str, query_chars: &[char]) -> Option<(MatchClass, Vec<usize>)> {
        let prefix = || (0..query_chars.len()).collect::<Vec<_>>();
        if text == query {
            return Some((MatchClass::Exact, prefix()));
        }
        if text.starts_with(query) {
            return Some((MatchClass::Prefix, prefix()));
        }
        if starts_with_ignore_case(text, query_chars) {
            return Some((MatchClass::PrefixIgnoreCase, prefix()));
        }
        word_boundary_match(text, query_chars).map(|indices| (MatchClass::WordBoundary, indices))
    }

    fn fuzzy(
        text: &str,
        atom: &Atom,
        matcher: &mut Matcher,
        haystack_buf: &mut Vec<char>,
        index_buf: &mut Vec<u32>,
    ) -> Option<(u16, Vec<usize>)> {
        let haystack = if text.is_ascii() {
            Utf32Str::Ascii(text.as_bytes())
        } else {
            haystack_buf.clear();
            haystack_buf.extend(text.chars());
            Utf32Str::Unicode(haystack_buf)
        };
        if u32::try_from(haystack.len()).is_err() {
            return None;
        }
        index_buf.clear();
        let score = atom.indices(haystack, matcher, index_buf)?;
        let indices: BTreeSet<usize> = index_buf
            .iter()
            .filter_map(|index| usize::try_from(*index).ok())
            .collect();
        Some((score, indices.into_iter().collect()))
    }

    fn frecency_bucket(weight: Option<u32>) -> u32 {
        weight.map_or(0, |weight| u32::BITS.saturating_sub(weight.leading_zeros()))
    }

    fn full_tiebreak(a: &Candidate, b: &Candidate) -> Ordering {
        a.display
            .cmp(&b.display)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.description.cmp(&b.description))
            .then_with(|| a.tag.cmp(&b.tag))
            .then_with(|| a.weight.cmp(&b.weight))
            .then_with(|| a.suffix.cmp(&b.suffix))
    }

    fn rank_key<'a>(
        c: &'a Candidate,
        class: MatchClass,
        score: u16,
        position: &CursorPositionKind,
        query: &str,
    ) -> (
        MatchClass,
        usize,
        Reverse<u32>,
        Reverse<u16>,
        usize,
        &'a [u8],
        CandidateKind,
    ) {
        (
            class,
            source_priority(position, c.source),
            Reverse(frecency_bucket(c.weight)),
            Reverse(score),
            if query.is_empty() {
                0
            } else {
                c.display.chars().count()
            },
            c.value.as_bytes(),
            c.kind,
        )
    }

    pub fn merge_and_rank(
        candidates: &[Candidate],
        query: &str,
        position: &CursorPositionKind,
    ) -> Vec<RankedCandidate> {
        let merged = merge_candidates(candidates, position);
        let query_chars: Vec<char> = query.chars().collect();
        let mut config = Config::DEFAULT;
        config.prefer_prefix = true;
        let mut matcher = Matcher::new(config);
        let atom = Atom::new(
            query,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
            false,
        );
        let mut haystack_buf = Vec::new();
        let mut index_buf = Vec::new();

        let mut hits: Vec<(Candidate, MatchClass, u16, Vec<usize>)> = merged
            .into_iter()
            .filter_map(|cand| {
                if query.is_empty() {
                    return Some((cand, MatchClass::Prefix, 0, Vec::new()));
                }
                let display = cand.display.as_str();
                let value = cand.value.as_str();
                let display_tier = tier(display, query, &query_chars);
                let value_tier = if value == display {
                    None
                } else {
                    tier(value, query, &query_chars)
                };
                let display_fuzzy = fuzzy(
                    display,
                    &atom,
                    &mut matcher,
                    &mut haystack_buf,
                    &mut index_buf,
                );
                let value_fuzzy = if value == display {
                    None
                } else {
                    fuzzy(
                        value,
                        &atom,
                        &mut matcher,
                        &mut haystack_buf,
                        &mut index_buf,
                    )
                };
                let class = [
                    display_tier.as_ref().map(|(c, _)| *c),
                    value_tier.as_ref().map(|(c, _)| *c),
                    display_fuzzy.as_ref().map(|_| MatchClass::Fuzzy),
                    value_fuzzy.as_ref().map(|_| MatchClass::Fuzzy),
                ]
                .into_iter()
                .flatten()
                .min()?;
                let score = display_fuzzy
                    .as_ref()
                    .map(|(s, _)| *s)
                    .max(value_fuzzy.as_ref().map(|(s, _)| *s))
                    .unwrap_or(0);
                let indices = display_tier
                    .map(|(_, idx)| idx)
                    .or_else(|| display_fuzzy.map(|(_, idx)| idx))
                    .unwrap_or_default();
                Some((cand, class, score, indices))
            })
            .collect();

        hits.sort_by(|(a, a_class, a_score, _), (b, b_class, b_score, _)| {
            rank_key(a, *a_class, *a_score, position, query)
                .cmp(&rank_key(b, *b_class, *b_score, position, query))
                .then_with(|| full_tiebreak(a, b))
        });

        hits.into_iter()
            .map(|(candidate, class, _, match_indices)| RankedCandidate {
                candidate,
                match_indices,
                class,
            })
            .collect()
    }
}

/// Rich adversarial corpus exercising every dedup rule, Unicode fold, empty
/// metadata normalization, `display != value` override, and all `SourceId`s.
fn parity_corpus() -> Vec<Candidate> {
    use CandidateKind::{
        Alias, Branch, Builtin as BuiltinKind, Command, Directory, File, Flag, Function,
        Subcommand, UserCommand, Value, Variable,
    };
    use SourceId::{
        Atuin, Builtin, Carapace, Cobra, CommandKnowledge, Discovery, Files, Filesystem, Git,
        PathCommands, Plugin, XRay, Zoxide, Zsh,
    };

    let mut items = corpus();
    items.extend([
        // Single-element empty display, empty description, and empty tag normalization.
        with(candidate("empty-meta", Value, Zsh), |c| {
            c.display = String::new();
            c.description = Some(String::new());
            c.tag = Some(String::new());
        }),
        // Higher-ranked source overrides custom display back to plain value:
        // a query matching only "shadowed" must NOT match the merged candidate.
        with(candidate("alias-target", Alias, Filesystem), |c| {
            c.display = "shadowed-label".into();
            c.description = Some("from fs".into());
        }),
        with(candidate("alias-target", Alias, Plugin), |c| {
            c.display = "plain-label".into();
            c.description = Some("from plugin".into());
            c.tag = Some("plugins".into());
        }),
        // Lower-ranked source has empty display; higher-ranked non-empty wins.
        with(candidate("go", Command, Carapace), |c| {
            c.display = String::new();
            c.description = Some("Go programming language".into());
        }),
        // UserCommand coalescing with Command across multiple providers and weights.
        with(candidate("cargo", UserCommand, PathCommands), |c| {
            c.weight = Some(10);
            c.tag = Some("user commands".into());
        }),
        with(candidate("cargo", Command, Zsh), |c| {
            c.weight = Some(50);
            c.description = Some("Rust package manager".into());
            c.suffix = Suffix::Space;
        }),
        with(candidate("cargo", Command, Cobra), |c| {
            c.description = Some("cobra cargo".into());
        }),
        // All extra SourceId variants not in legacy ALL_SOURCES.
        candidate("xray-preview", Value, XRay),
        candidate("knowledge-doc", Value, CommandKnowledge),
        candidate("files-hit", File, Files),
        candidate("cobra-cmd", Subcommand, Cobra),
        candidate("discovered-sub", Subcommand, Discovery),
        // Discovery outranks Zsh for metadata but yields to Carapace.
        with(candidate("about", Subcommand, Discovery), |c| {
            c.description = Some("from help".into());
        }),
        with(candidate("about", Subcommand, Zsh), |c| {
            c.description = Some("from zsh".into());
        }),
        with(candidate("status", Subcommand, Discovery), |c| {
            c.description = Some("from help".into());
        }),
        with(candidate("status", Subcommand, Carapace), |c| {
            c.description = Some("from carapace".into());
        }),
        candidate("atuin-cmd", Command, Atuin),
        candidate("git-branch", Branch, Git),
        candidate("my_func", Function, Builtin),
        candidate("PATH_VAR", Variable, Zsh),
        candidate("cd", BuiltinKind, Builtin),
        // Unicode normalization, case folding, multi-char fold, camelCase, and CJK.
        candidate("café", File, Filesystem),
        candidate("naïve-tool", Command, PathCommands),
        candidate("résumé", File, Filesystem),
        candidate("GRÖSSE", File, Filesystem),
        candidate("Straße", File, Filesystem),
        candidate("İstanbul", Directory, Zoxide),
        candidate("fooÜmlaut", Command, PathCommands),
        candidate("äpfelBaum", Command, PathCommands),
        candidate("\u{212A}elvin", Command, PathCommands),
        candidate("日本語-tool", Command, PathCommands),
        candidate("🚀-deploy", Command, PathCommands),
        // Backtracking and camelCase word-boundary cases.
        candidate("ab-bc", Subcommand, Carapace),
        candidate("a-ab-bc-cd", Subcommand, Carapace),
        candidate("fooBarBaz", Subcommand, Carapace),
        candidate("FOOBar", Subcommand, Carapace),
        candidate("a1B", Subcommand, Carapace),
        // Special ASCII characters that must be matched literally (not parsed as syntax).
        candidate("^start$end", Value, Zsh),
        candidate("!bang'quote", Value, Zsh),
        candidate("flag=val", Flag, Carapace),
        candidate("with space", Value, Zsh),
        // Same source metadata rank tiebreak (lexicographically smallest text wins).
        with(candidate("tie-meta", Flag, Carapace), |c| {
            c.description = Some("zeta desc".into());
            c.tag = Some("z-tag".into());
        }),
        with(candidate("tie-meta", Flag, Carapace), |c| {
            c.description = Some("alpha desc".into());
            c.tag = Some("a-tag".into());
        }),
    ]);
    items
}

#[test]
fn optimized_pipeline_matches_reference_oracle_across_positions_queries_and_unicode() {
    let base = parity_corpus();
    let all_positions = [
        CursorPositionKind::CommandPosition,
        CursorPositionKind::SubcommandOrArg,
        CursorPositionKind::FlagName,
        CursorPositionKind::FlagValue {
            flag: "--format".into(),
        },
        CursorPositionKind::RedirectTarget,
        CursorPositionKind::DirectoryArg,
        CursorPositionKind::VariableName,
        CursorPositionKind::Empty,
    ];
    let queries = [
        "",
        "g",
        "G",
        "git",
        "gco",
        "chec",
        "tool",
        "shadowed",
        "plain",
        "cargo",
        "cafe",
        "café",
        "naive",
        "grö",
        "GRÖ",
        "über",
        "i",
        "I",
        "k",
        "fÜ",
        "äB",
        "日本",
        "🚀",
        "abc",
        "abcd",
        "fbb",
        "fb",
        "^start",
        "$end",
        "!bang",
        "'quote",
        "flag=",
        "with ",
        "empty-meta",
        "tie",
        "zzzz-no-match",
    ];

    let mut rng = SplitMix64(0xCAFE_BABE);
    for position in &all_positions {
        for query in queries {
            let expected = oracle::merge_and_rank(&base, query, position);
            let actual = merge_and_rank(&base, query, position);
            assert_eq!(
                actual, expected,
                "parity mismatch for query={query:?} position={position:?}"
            );

            // Also verify permutation invariance against the oracle.
            let mut shuffled = base.clone();
            rng.shuffle(&mut shuffled);
            let actual_shuffled = merge_and_rank(&shuffled, query, position);
            assert_eq!(
                actual_shuffled, expected,
                "shuffled parity mismatch for query={query:?} position={position:?}"
            );
        }
    }
}

#[test]
fn all_display_eq_value_fast_path_matches_reference_oracle_on_1000_candidates() {
    let mut candidates = Vec::with_capacity(1_200);
    let prefixes = [
        "git-check",
        "cargo-clippy",
        "checkout",
        "deploy-tool",
        "café-build",
        "fooBarBaz",
    ];
    let sources = [
        SourceId::Builtin,
        SourceId::PathCommands,
        SourceId::Carapace,
        SourceId::Zsh,
        SourceId::Filesystem,
        SourceId::Plugin,
        SourceId::Packages,
        SourceId::Zoxide,
        SourceId::Discovery,
    ];
    // Values repeat every 700 rows, which pairs kinds four apart here:
    // `Command` with `UserCommand` and `Value` with `Package`.
    let kinds = [
        CandidateKind::Command,
        CandidateKind::Value,
        CandidateKind::Subcommand,
        CandidateKind::Flag,
        CandidateKind::UserCommand,
        CandidateKind::Package,
        CandidateKind::Alias,
        CandidateKind::File,
    ];
    for idx in 0..1_000_usize {
        let prefix = prefixes[idx % prefixes.len()];
        let source = sources[idx % sources.len()];
        let kind = kinds[idx % kinds.len()];
        let value = format!("{prefix}-{}", idx % 700);
        candidates.push(Candidate {
            display: if idx % 17 == 0 {
                String::new()
            } else {
                value.clone()
            },
            value,
            description: if idx % 11 == 0 {
                Some(String::new())
            } else {
                Some(format!("desc {idx}"))
            },
            tag: Some(format!("tag-{}", idx % 5)),
            kind,
            source,
            weight: (idx % 3 == 0).then_some(u32::try_from(idx).unwrap_or(0)),
            suffix: if idx % 4 == 0 {
                Suffix::Space
            } else {
                Suffix::None
            },
        });
    }

    let position = CursorPositionKind::SubcommandOrArg;
    for query in ["", "c", "ch", "che", "chec", "gch", "fbb", "cafe", "zzz"] {
        let expected = oracle::merge_and_rank(&candidates, query, &position);
        let actual = merge_and_rank(&candidates, query, &position);
        assert_eq!(actual, expected, "1000-candidate mismatch for {query:?}");
    }

    // Interactive narrowing via refilter must match fresh merge_and_rank at every keystroke.
    let mut current = merge_and_rank(&candidates, "", &position);
    for query in ["c", "ch", "che", "chec", "check", "checkout-1"] {
        current = refilter(&current, query, &position);
        let expected = oracle::merge_and_rank(&candidates, query, &position);
        assert_eq!(
            current, expected,
            "interactive refilter mismatch at {query:?}"
        );
    }
}

#[test]
fn lcp_handles_crlf_graphemes_and_unicode_parity() {
    use unicode_segmentation::UnicodeSegmentation;

    let reference_lcp = |items: &[&str]| -> String {
        let Some((&first, rest)) = items.split_first() else {
            return String::new();
        };
        let mut prefix = first;
        for &value in rest {
            let len = prefix
                .graphemes(true)
                .zip(value.graphemes(true))
                .take_while(|(x, y)| x == y)
                .fold(0_usize, |acc, (g, _)| acc.saturating_add(g.len()));
            prefix = prefix.get(..len).unwrap_or_default();
            if prefix.is_empty() {
                break;
            }
        }
        prefix.to_owned()
    };

    let cases: &[&[&str]] = &[
        &[],
        &["solo"],
        &["foo", "foobar", "foobaz"],
        &["line\r\nnext", "line\r"],
        &["line\r", "line\r\n"],
        &["line\r\na", "line\r\nb"],
        &["line\rx", "line\ry"],
        &["cafe\u{301}s", "cafe"],
        &["👍🏽ok", "👍🏻ok"],
        &["größe", "größer"],
        &["äpfel", "öl"],
    ];

    for &case in cases {
        let items = ranked(case);
        assert_eq!(
            longest_common_prefix(&items),
            reference_lcp(case),
            "LCP mismatch for {case:?}"
        );
    }
}

fn boot_prompt_deck() -> zdeck_core::Deck {
    use zdeck_core::{Deck, DeckConfig, Event, Mode, ShellFrame, ShellMeta, Size};

    let nonce = "0123456789abcdef0123456789abcdef";
    let mut deck = Deck::new(
        DeckConfig {
            session_nonce: nonce.to_owned(),
            ..DeckConfig::default()
        },
        Size {
            cols: 100,
            rows: 30,
        },
    );
    let mut effects = Vec::new();
    deck.handle(
        Event::Shell(ShellFrame::State(ShellMeta {
            cwd: "/tmp".to_owned(),
            ..ShellMeta::default()
        })),
        &mut effects,
    );
    let boot =
        format!("\x1b]7734;{nonce};end;1;0;1700000000.000000\x07\x1b]7734;{nonce};ready;1\x07");
    deck.handle(Event::Pty(boot.into_bytes()), &mut effects);
    deck.handle(
        Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }),
        &mut effects,
    );
    deck.handle(Event::Stdin(b"\x1b[1;1R".to_vec()), &mut effects);
    assert_eq!(deck.mode(), Mode::Prompt);
    deck
}

#[test]
fn deck_flag_equals_dedup_and_interactive_typing_on_many_candidates() {
    use zdeck_core::{Event, Generation, QueryData, QueryReply, TimerId};

    let mut deck = boot_prompt_deck();
    let mut effects = Vec::new();

    // Type a flag prefix and trigger completion.
    deck.handle(Event::Stdin(b"git log --".to_vec()), &mut effects);
    deck.handle(Event::Timer(TimerId::COMPLETION_DEBOUNCE), &mut effects);
    let generation = Generation(deck.generation().0);

    // Supply a large batch of flags including `--format=` from Carapace
    // (which must suppress built-in `--format` without dropping other flags).
    let mut batch: Vec<Candidate> = (0..600_usize)
        .map(|i| {
            let value = format!("--opt-{i}");
            Candidate {
                display: value.clone(),
                value,
                description: Some(format!("Option {i}")),
                tag: Some("flags".to_owned()),
                kind: CandidateKind::Flag,
                source: SourceId::Carapace,
                weight: None,
                suffix: Suffix::Space,
            }
        })
        .collect();
    batch.push(Candidate {
        value: "--format=".to_owned(),
        display: "--format=".to_owned(),
        description: Some("pretty format".to_owned()),
        tag: Some("flags".to_owned()),
        kind: CandidateKind::Flag,
        source: SourceId::Carapace,
        weight: None,
        suffix: Suffix::None,
    });
    batch.push(Candidate {
        value: "--format".to_owned(),
        display: "--format".to_owned(),
        description: Some("builtin format".to_owned()),
        tag: Some("flags".to_owned()),
        kind: CandidateKind::Flag,
        source: SourceId::Builtin,
        weight: None,
        suffix: Suffix::Equals,
    });

    deck.handle(
        Event::Query(QueryReply {
            generation,
            source: SourceId::Carapace,
            outcome: Ok(QueryData::Candidates(batch)),
        }),
        &mut effects,
    );
    assert!(deck.is_menu_open());
    assert!(
        deck.menu()
            .items()
            .iter()
            .any(|r| r.candidate.value == "--format="),
        "real --format= flag must be present"
    );
    assert!(
        !deck
            .menu()
            .items()
            .iter()
            .any(|r| r.candidate.value == "--format"),
        "builtin --format must be suppressed when real --format= exists"
    );

    // Interactive typing narrows the 600+ candidate menu without dropping matches.
    for ch in b"opt-59" {
        effects.clear();
        deck.handle(Event::Stdin(vec![*ch]), &mut effects);
        assert!(deck.is_menu_open());
    }
    let remaining: Vec<&str> = deck
        .menu()
        .items()
        .iter()
        .map(|r| r.candidate.value.as_str())
        .collect();
    assert!(remaining.contains(&"--opt-59"));
    assert!(remaining.contains(&"--opt-590"));
    assert!(remaining.contains(&"--opt-599"));
}

#[test]
fn typing_before_debounce_preserves_the_menu_for_early_shell_replies() {
    use zdeck_core::{Event, ShellFrame, ShellNames, TimerId};
    let mut deck = boot_prompt_deck();
    let mut out = Vec::new();
    deck.handle(Event::Stdin(b"z".to_vec()), &mut out);
    deck.handle(Event::Timer(TimerId::COMPLETION_DEBOUNCE), &mut out);
    deck.handle(
        Event::Shell(ShellFrame::Candidates {
            generation: deck.generation(),
            items: vec![
                candidate("zebra", CandidateKind::Command, SourceId::PathCommands),
                candidate("zip", CandidateKind::Command, SourceId::PathCommands),
            ],
        }),
        &mut out,
    );
    deck.handle(Event::Stdin(b"e".to_vec()), &mut out);
    assert_eq!(values(deck.menu().items()), ["zebra"]);
    deck.handle(
        Event::Shell(ShellFrame::Names(ShellNames {
            aliases: vec!["zen".to_owned()],
            ..ShellNames::default()
        })),
        &mut out,
    );
    assert_eq!(values(deck.menu().items()), ["zen", "zebra"]);
    deck.handle(Event::Stdin(b"\t".to_vec()), &mut out);
    deck.handle(
        Event::Shell(ShellFrame::Candidates {
            generation: deck.generation(),
            items: vec![candidate("zero", CandidateKind::Command, SourceId::Zsh)],
        }),
        &mut out,
    );
    assert_eq!(values(deck.menu().items()), ["zen", "zebra", "zero"]);
    deck.handle(Event::Timer(TimerId::COMPLETION_DEBOUNCE), &mut out);
    assert_eq!(values(deck.menu().items()), ["zen"]);
}

#[test]
fn internal_shell_functions_stay_hidden_until_the_query_starts_with_underscore() {
    let items = [
        candidate("_7zip", CandidateKind::Function, SourceId::Builtin),
        candidate("__atuin_mark", CandidateKind::Function, SourceId::Builtin),
        candidate("atuin", CandidateKind::UserCommand, SourceId::PathCommands),
        candidate("mkcd", CandidateKind::Function, SourceId::Builtin),
        candidate(
            "_private_tool",
            CandidateKind::Command,
            SourceId::PathCommands,
        ),
    ];
    let command = CursorPositionKind::CommandPosition;

    let all = merge_and_rank(&items, "", &command);
    let mut shown = values(&all);
    shown.sort_unstable();
    assert_eq!(shown, ["_private_tool", "atuin", "mkcd"]);
    let atuin = merge_and_rank(&items, "atuin", &command);
    assert_eq!(values(&atuin), ["atuin"]);

    let underscore = merge_and_rank(&items, "_", &command);
    assert!(values(&underscore).contains(&"_7zip"), "{underscore:?}");
    assert!(
        values(&underscore).contains(&"__atuin_mark"),
        "{underscore:?}"
    );

    // Refiltering an open menu applies the same rule.
    let typed = merge_and_rank(&items, "__", &command);
    assert_eq!(
        values(&refilter(&typed, "__atuin", &command)),
        ["__atuin_mark"]
    );

    // Outside command position an underscore name is an ordinary value.
    let arg = merge_and_rank(&items, "", &CursorPositionKind::SubcommandOrArg);
    assert!(values(&arg).contains(&"_7zip"), "{arg:?}");
}
