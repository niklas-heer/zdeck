//! Context-aware source priorities and the strict total-order ranking key.

use std::cmp::Reverse;

use crate::proto::{CursorPositionKind, SourceId};

use super::matching::{MatchClass, MatchOutcome};

/// Every provider, in `SourceId` order, used to rank sources a position does not list.
#[cfg(test)]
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

/// Coarse cursor-position bucket sharing an identical source priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionBucket {
    Command,
    Directory,
    Arg,
    Redirect,
    Variable,
}

impl PositionBucket {
    /// Maps a [`CursorPositionKind`] to its source-priority bucket.
    #[inline]
    #[must_use]
    pub const fn from_position(position: &CursorPositionKind) -> Self {
        match position {
            CursorPositionKind::CommandPosition | CursorPositionKind::Empty => Self::Command,
            CursorPositionKind::DirectoryArg => Self::Directory,
            CursorPositionKind::FlagName
            | CursorPositionKind::SubcommandOrArg
            | CursorPositionKind::FlagValue { .. } => Self::Arg,
            CursorPositionKind::RedirectTarget => Self::Redirect,
            CursorPositionKind::VariableName => Self::Variable,
        }
    }

    /// Priority of `source` in this position bucket (lower ranks first).
    ///
    /// Listed sources rank by their list position. Unlisted sources from the
    /// legacy `ALL_SOURCES` list follow in `SourceId` order, and any remaining
    /// sources receive `preferred.len() + 9` so every pair matches the
    /// reference priority table exactly.
    #[inline]
    #[must_use]
    pub const fn source_priority(self, source: SourceId) -> u8 {
        match self {
            Self::Command => match source {
                SourceId::Builtin => 0,
                SourceId::PathCommands => 1,
                SourceId::Plugin => 2,
                SourceId::Carapace => 3,
                SourceId::Zsh => 4,
                SourceId::Filesystem => 5,
                SourceId::Atuin => 6,
                SourceId::Zoxide => 7,
                SourceId::Git => 8,
                SourceId::Files
                | SourceId::Cobra
                | SourceId::XRay
                | SourceId::CommandKnowledge
                | SourceId::Packages
                | SourceId::Discovery => 15,
            },
            Self::Directory => match source {
                SourceId::Zoxide => 0,
                SourceId::Filesystem => 1,
                SourceId::Plugin => 2,
                SourceId::Carapace => 3,
                SourceId::Zsh => 4,
                SourceId::PathCommands => 5,
                SourceId::Atuin => 6,
                SourceId::Git => 7,
                SourceId::Builtin => 8,
                SourceId::Files
                | SourceId::Cobra
                | SourceId::XRay
                | SourceId::CommandKnowledge
                | SourceId::Packages
                | SourceId::Discovery => 14,
            },
            // Discovery follows Carapace: both describe the command itself, so
            // its subcommands rank above Zsh's and the filesystem's fallback
            // file lists for a command without a completion function.
            Self::Arg => match source {
                SourceId::Plugin => 0,
                SourceId::Packages => 1,
                SourceId::Carapace => 2,
                SourceId::Discovery => 3,
                SourceId::Zsh => 4,
                SourceId::Builtin => 5,
                SourceId::Filesystem => 6,
                SourceId::PathCommands => 7,
                SourceId::Atuin => 8,
                SourceId::Zoxide => 9,
                SourceId::Git => 10,
                SourceId::Files | SourceId::Cobra | SourceId::XRay | SourceId::CommandKnowledge => {
                    16
                }
            },
            Self::Redirect => match source {
                SourceId::Filesystem => 0,
                SourceId::Plugin => 1,
                SourceId::Zsh => 2,
                SourceId::Carapace => 3,
                SourceId::PathCommands => 4,
                SourceId::Atuin => 5,
                SourceId::Zoxide => 6,
                SourceId::Git => 7,
                SourceId::Builtin => 8,
                SourceId::Files
                | SourceId::Cobra
                | SourceId::XRay
                | SourceId::CommandKnowledge
                | SourceId::Packages
                | SourceId::Discovery => 13,
            },
            Self::Variable => match source {
                SourceId::Zsh => 0,
                SourceId::Builtin => 1,
                SourceId::Plugin => 2,
                SourceId::Carapace => 3,
                SourceId::Filesystem => 4,
                SourceId::PathCommands => 5,
                SourceId::Atuin => 6,
                SourceId::Zoxide => 7,
                SourceId::Git => 8,
                SourceId::Files
                | SourceId::Cobra
                | SourceId::XRay
                | SourceId::CommandKnowledge
                | SourceId::Packages
                | SourceId::Discovery => 13,
            },
        }
    }
}

/// Priority of `source` at `position` (lower ranks first).
///
/// Retains the legacy priority for unlisted sources.
#[cfg(test)]
#[inline]
#[must_use]
pub fn source_priority(position: &CursorPositionKind, source: SourceId) -> usize {
    usize::from(PositionBucket::from_position(position).source_priority(source))
}

/// Coarse frecency bucket: the bit length of the weight (`0` when absent).
///
/// Bucketing keeps small weight differences from overriding fuzzy quality
/// while letting order-of-magnitude frecency gaps rank first.
#[inline]
const fn frecency_bucket(weight: Option<u32>) -> u32 {
    match weight {
        Some(value) => u32::BITS.saturating_sub(value.leading_zeros()),
        None => 0,
    }
}

/// ASCII bytes each count as one character.
#[inline]
fn char_len(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.chars().count()
    }
}

/// Precomputed numeric prefix of the total-order ranking key.
///
/// Computing this once per matched candidate avoids repeating source priority
/// lookups and UTF-8 character counting on every sort comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SortKey {
    class: MatchClass,
    source: u8,
    frecency: Reverse<u32>,
    score: Reverse<u16>,
    display_len: usize,
}

impl SortKey {
    /// Builds the precomputed sort key for a matched candidate.
    ///
    /// Display length only breaks ties for a non-empty query, where a shorter
    /// name is a tighter match. An empty query has nothing to match, so the
    /// list keeps `(source, frecency, value)` order instead of shortest-first.
    #[inline]
    #[must_use]
    pub fn new(
        display: &str,
        source: SourceId,
        weight: Option<u32>,
        outcome: &MatchOutcome,
        bucket: PositionBucket,
    ) -> Self {
        Self {
            class: outcome.class,
            source: bucket.source_priority(source),
            frecency: Reverse(frecency_bucket(weight)),
            score: Reverse(outcome.score),
            display_len: char_len(display),
        }
    }

    /// The match class this key ranks first by.
    #[inline]
    #[must_use]
    pub const fn class(&self) -> MatchClass {
        self.class
    }

    /// Builds the precomputed sort key for an empty-query candidate.
    #[inline]
    #[must_use]
    pub const fn for_empty_query(
        source: SourceId,
        weight: Option<u32>,
        bucket: PositionBucket,
    ) -> Self {
        Self {
            class: MatchClass::Prefix,
            source: bucket.source_priority(source),
            frecency: Reverse(frecency_bucket(weight)),
            score: Reverse(0),
            display_len: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_SOURCE_VARIANTS: [SourceId; 15] = [
        SourceId::Filesystem,
        SourceId::PathCommands,
        SourceId::Carapace,
        SourceId::Zsh,
        SourceId::Atuin,
        SourceId::Zoxide,
        SourceId::Git,
        SourceId::Builtin,
        SourceId::Files,
        SourceId::Cobra,
        SourceId::Plugin,
        SourceId::XRay,
        SourceId::CommandKnowledge,
        SourceId::Packages,
        SourceId::Discovery,
    ];

    const fn reference_preferred(position: &CursorPositionKind) -> &'static [SourceId] {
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

    fn reference_source_priority(position: &CursorPositionKind, source: SourceId) -> usize {
        let preferred = reference_preferred(position);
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

    #[test]
    fn priorities_match_reference_for_all_positions_and_sources() {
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
            for source in ALL_SOURCE_VARIANTS {
                assert_eq!(
                    source_priority(&position, source),
                    reference_source_priority(&position, source),
                    "mismatch for position={position:?}, source={source:?}"
                );
            }
        }
    }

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
            let preferred = reference_preferred(&position);
            let extra = [SourceId::Packages, SourceId::Discovery]
                .into_iter()
                .filter(|source| preferred.contains(source));
            let mut priorities: Vec<usize> = ALL_SOURCES
                .iter()
                .copied()
                .chain(extra)
                .map(|source| source_priority(&position, source))
                .collect();
            priorities.sort_unstable();
            assert_eq!(priorities, (0..priorities.len()).collect::<Vec<_>>());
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
