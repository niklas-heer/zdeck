//! Deterministic completion merging, fuzzy scoring, total-order ranking,
//! longest common prefix computation, and instant local refiltering.
//!
//! The pipeline is:
//!
//! 1. **Merge**: deduplicate provider replies by `(value, kind)` and fold their
//!    metadata in an order-independent way (Carapace descriptions win, non-empty
//!    tags are kept, the maximum weight and most specific suffix are taken).
//! 2. **Match**: classify each candidate into a [`MatchClass`] tier and score it
//!    with `nucleo-matcher`, recording `char` match indices into `display`.
//! 3. **Rank**: sort by `(match class, source priority for the cursor position,
//!    frecency bucket desc, fuzzy score desc, display length, value bytes)`.
//!    Display length is skipped for an empty query, so a bare `git <Tab>`
//!    lists by source, frecency, and name rather than shortest name first.
//!    The final `value` and `kind` tiebreak makes this a strict total order, so
//!    provider arrival order never changes the result.

mod lcp;
mod matching;
mod merge;
mod rank;

pub use matching::MatchClass;

use crate::proto::{Candidate, CursorPositionKind};

use matching::QueryMatcher;
use rank::{RankKey, full_tiebreak};

/// A ranked candidate paired with character match indices for highlighting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedCandidate {
    /// Underlying merged candidate.
    pub candidate: Candidate,
    /// Character indices inside `candidate.display` matched by the query.
    pub match_indices: Vec<usize>,
}

/// Merges, deduplicates, filters, and deterministically ranks candidates from multiple providers.
///
/// Pass every raw provider reply received so far. The result depends only on
/// the multiset of `candidates`, never on their order or on how replies were
/// batched. Candidates that do not match `query` are dropped; an empty query
/// keeps every candidate with empty `match_indices`.
///
/// ```
/// use zdeck_core::complete::merge_and_rank;
/// use zdeck_core::{Candidate, CandidateKind, CursorPositionKind, SourceId, Suffix};
///
/// let candidate = |value: &str| Candidate {
///     value: value.into(),
///     display: value.into(),
///     description: None,
///     tag: None,
///     kind: CandidateKind::Subcommand,
///     source: SourceId::Carapace,
///     weight: None,
///     suffix: Suffix::Space,
/// };
/// let ranked = merge_and_rank(
///     &[candidate("commit"), candidate("checkout"), candidate("cherry-pick")],
///     "co",
///     &CursorPositionKind::SubcommandOrArg,
/// );
/// let values: Vec<_> = ranked.iter().map(|r| r.candidate.value.as_str()).collect();
/// assert_eq!(values, ["commit", "checkout"]);
/// ```
#[must_use]
pub fn merge_and_rank(
    candidates: &[Candidate],
    query: &str,
    position: &CursorPositionKind,
) -> Vec<RankedCandidate> {
    rank(
        merge::merge_candidates(candidates, position),
        query,
        position,
    )
}

/// Instantly refilters and re-ranks an existing ranked list for a new query.
///
/// Use this while the user keeps typing and provider replies are still in
/// flight: it re-runs matching and ranking over the already merged
/// candidates without touching any provider. Duplicates in `existing` are
/// merged the same way as [`merge_and_rank`] merges them.
#[must_use]
pub fn refilter(
    existing: &[RankedCandidate],
    new_query: &str,
    position: &CursorPositionKind,
) -> Vec<RankedCandidate> {
    let candidates: Vec<Candidate> = existing
        .iter()
        .map(|ranked| ranked.candidate.clone())
        .collect();
    merge_and_rank(&candidates, new_query, position)
}

/// Matches and sorts merged candidates into a strict total order.
fn rank(
    candidates: Vec<Candidate>,
    query: &str,
    position: &CursorPositionKind,
) -> Vec<RankedCandidate> {
    let mut query_matcher = QueryMatcher::new(query);
    let mut matched: Vec<_> = candidates
        .into_iter()
        .filter_map(|candidate| {
            query_matcher
                .match_candidate(&candidate)
                .map(|outcome| (candidate, outcome))
        })
        .collect();
    matched.sort_by(|(a, a_outcome), (b, b_outcome)| {
        RankKey::new(a, a_outcome, position, query)
            .cmp(&RankKey::new(b, b_outcome, position, query))
            .then_with(|| full_tiebreak(a, b))
    });
    matched
        .into_iter()
        .map(|(candidate, outcome)| RankedCandidate {
            candidate,
            match_indices: outcome.indices,
        })
        .collect()
}

/// Computes the longest common prefix across candidate values.
///
/// The prefix never splits a grapheme cluster, so it is always valid UTF-8
/// and safe to insert into the buffer. An empty list yields an empty string.
#[must_use]
pub fn longest_common_prefix(candidates: &[RankedCandidate]) -> String {
    lcp::longest_common_prefix(
        candidates
            .iter()
            .map(|ranked| ranked.candidate.value.as_str()),
    )
}
