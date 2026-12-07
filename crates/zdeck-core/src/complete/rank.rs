//! Context-aware source priorities and the strict total-order ranking key.

use std::cmp::{Ordering, Reverse};

use crate::proto::{Candidate, CursorPositionKind, SourceId};

use super::matching::{MatchClass, MatchOutcome};

/// Every provider, in `SourceId` order, used to rank sources a position does not list.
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

/// Preferred provider order for a cursor position (earlier ranks first).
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
            SourceId::Carapace,
            SourceId::Zsh,
            SourceId::Filesystem,
            SourceId::Builtin,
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

/// Priority of `source` at `position` (lower ranks first).
///
/// Listed sources rank by their list position. Unlisted sources follow in
/// `SourceId` order, so every source has a distinct, deterministic priority.
pub fn source_priority(position: &CursorPositionKind, source: SourceId) -> usize {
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

/// Coarse frecency bucket: the bit length of the weight (`0` when absent).
///
/// Bucketing keeps small weight differences from overriding fuzzy quality
/// while letting order-of-magnitude frecency gaps rank first.
fn frecency_bucket(weight: Option<u32>) -> u32 {
    weight.map_or(0, |weight| u32::BITS.saturating_sub(weight.leading_zeros()))
}

/// Total-order ranking key for a matched candidate.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RankKey<'a> {
    class: MatchClass,
    source: usize,
    frecency: Reverse<u32>,
    score: Reverse<u16>,
    display_len: usize,
    value: &'a [u8],
    kind: crate::proto::CandidateKind,
}

impl<'a> RankKey<'a> {
    /// Builds the ranking key for `candidate` with its match `outcome` for `query`.
    ///
    /// Display length only breaks ties for a non-empty query, where a shorter
    /// name is a tighter match. An empty query has nothing to match, so the
    /// list keeps `(source, frecency, value)` order instead of shortest-first.
    pub fn new(
        candidate: &'a Candidate,
        outcome: &MatchOutcome,
        position: &CursorPositionKind,
        query: &str,
    ) -> Self {
        Self {
            class: outcome.class,
            source: source_priority(position, candidate.source),
            frecency: Reverse(frecency_bucket(candidate.weight)),
            score: Reverse(outcome.score),
            display_len: if query.is_empty() {
                0
            } else {
                candidate.display.chars().count()
            },
            value: candidate.value.as_bytes(),
            kind: candidate.kind,
        }
    }
}

/// Compares two candidates by every remaining field so ties never depend on input order.
///
/// Merged candidates are unique per `(value, kind)`, so [`RankKey`] alone is a
/// strict order for them; this guards callers that rank unmerged input.
pub fn full_tiebreak(a: &Candidate, b: &Candidate) -> Ordering {
    a.display
        .cmp(&b.display)
        .then_with(|| a.source.cmp(&b.source))
        .then_with(|| a.description.cmp(&b.description))
        .then_with(|| a.tag.cmp(&b.tag))
        .then_with(|| a.weight.cmp(&b.weight))
        .then_with(|| a.suffix.cmp(&b.suffix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priorities_are_distinct_per_position() {
        let positions = [
            CursorPositionKind::CommandPosition,
            CursorPositionKind::SubcommandOrArg,
            CursorPositionKind::FlagName,
            CursorPositionKind::FlagValue { flag: "-o".into() },
            CursorPositionKind::RedirectTarget,
            CursorPositionKind::DirectoryArg,
            CursorPositionKind::VariableName,
            CursorPositionKind::Empty,
        ];
        for position in positions {
            let mut priorities: Vec<usize> = ALL_SOURCES
                .iter()
                .map(|source| source_priority(&position, *source))
                .collect();
            priorities.sort_unstable();
            assert_eq!(priorities, (0..ALL_SOURCES.len()).collect::<Vec<_>>());
        }
    }

    #[test]
    fn directory_arg_prefers_zoxide() {
        let position = CursorPositionKind::DirectoryArg;
        assert!(
            source_priority(&position, SourceId::Zoxide)
                < source_priority(&position, SourceId::Filesystem)
        );
    }

    #[test]
    fn frecency_buckets_by_magnitude() {
        assert_eq!(frecency_bucket(None), 0);
        assert_eq!(frecency_bucket(Some(0)), 0);
        assert_eq!(frecency_bucket(Some(1)), 1);
        assert_eq!(frecency_bucket(Some(5)), 3);
        assert_eq!(frecency_bucket(Some(7)), 3);
        assert_eq!(frecency_bucket(Some(u32::MAX)), 32);
    }
}
