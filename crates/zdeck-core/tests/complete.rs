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
