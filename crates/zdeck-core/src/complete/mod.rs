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
//!
//! In command position, shell functions named `_*` are internal helpers and
//! stay out of the result unless the query starts with `_`.

mod lcp;
mod matching;
mod merge;
pub mod packages;
mod rank;

pub use matching::{MatchClass, ScoreMatcher, ascii_char_mask, match_score_only};
pub(crate) use merge::{GroupHasher, dedup_kind};
pub use packages::{detect_package_query, is_safe_package_name, sanitize_package_description};

use crate::proto::{Candidate, CandidateKind, CursorPositionKind};

use matching::{AsciiQuery, QueryMatcher};
use merge::MergedCandidate;
use rank::{PositionBucket, SortKey};

/// A ranked candidate paired with character match indices for highlighting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedCandidate {
    /// Underlying merged candidate.
    pub candidate: Candidate,
    /// Character indices inside `candidate.display` matched by the query.
    pub match_indices: Vec<usize>,
    /// How well `candidate` matched, judged on its display or its value,
    /// whichever is better. Unfiltered rows count as [`MatchClass::Prefix`].
    pub class: MatchClass,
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
    if candidates.is_empty() {
        return Vec::new();
    }
    merge_and_rank_refs(candidates.iter(), candidates.len(), query, position)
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
    if existing.is_empty() {
        return Vec::new();
    }
    merge_and_rank_refs(
        existing.iter().map(|ranked| &ranked.candidate),
        existing.len(),
        new_query,
        position,
    )
}

/// Merges and ranks borrowed candidates, leaving out internal shell helpers.
///
/// In command position, a shell function whose name starts with `_` is a
/// completion function (`_git`) or a plugin internal (`__atuin_mark_output_end`)
/// that nobody types by hand. Those rows stay hidden until the query itself
/// starts with `_`.
pub(crate) fn merge_and_rank_refs<'a, I>(
    candidates: I,
    capacity_hint: usize,
    query: &str,
    position: &CursorPositionKind,
) -> Vec<RankedCandidate>
where
    I: Iterator<Item = &'a Candidate> + Clone,
{
    if matches!(position, CursorPositionKind::CommandPosition) && !query.starts_with('_') {
        let visible = candidates.filter(|candidate| !is_internal_function(candidate));
        return rank_refs(visible, capacity_hint, query, position);
    }
    rank_refs(candidates, capacity_hint, query, position)
}

/// Whether `candidate` is a shell function named like an internal helper.
fn is_internal_function(candidate: &Candidate) -> bool {
    candidate.kind == CandidateKind::Function && candidate.value.starts_with('_')
}

/// Zero-copy merge, match, and total-order ranking over borrowed candidates.
///
/// For non-empty ASCII queries, performs a single pass to check whether every
/// candidate has `display.is_empty() || display == value` while prefiltering
/// ASCII values. When that invariant holds, merged displays are guaranteed to
/// equal `value`, so non-matching candidates never enter the dedup table and
/// the table is sized to the exact survivor count.
fn rank_refs<'a, I>(
    candidates: I,
    capacity_hint: usize,
    query: &str,
    position: &CursorPositionKind,
) -> Vec<RankedCandidate>
where
    I: Iterator<Item = &'a Candidate> + Clone,
{
    let bucket = PositionBucket::from_position(position);

    if query.is_empty() {
        let merged = merge::merge_borrowed(candidates, capacity_hint, bucket);
        let mut entries: Vec<(SortKey, MergedCandidate<'a>)> = merged
            .into_values()
            .map(|candidate| {
                let key = SortKey::for_empty_query(candidate.source(), candidate.weight(), bucket);
                (key, candidate)
            })
            .collect();
        entries.sort_unstable_by(|(a_key, a), (b_key, b)| {
            a_key
                .cmp(b_key)
                .then_with(|| a.value().as_bytes().cmp(b.value().as_bytes()))
                .then_with(|| a.kind().cmp(&b.kind()))
        });
        return entries
            .into_iter()
            .map(|(_, candidate)| RankedCandidate {
                candidate: candidate.into_owned(),
                match_indices: Vec::new(),
                class: MatchClass::Prefix,
            })
            .collect();
    }

    let ascii_query = AsciiQuery::from_query(query);
    if let Some(aq) = ascii_query {
        let mut all_display_eq_value = true;
        let mut survivors: Vec<&'a Candidate> = Vec::with_capacity(capacity_hint.min(1024));
        for cand in candidates.clone() {
            if !cand.display.is_empty() && cand.display != cand.value {
                all_display_eq_value = false;
                break;
            }
            if aq.may_match_text(&cand.value) {
                survivors.push(cand);
            }
        }
        if all_display_eq_value {
            if survivors.is_empty() {
                return Vec::new();
            }
            let mut query_matcher = QueryMatcher::with_ascii(query, Some(aq));
            if let [only] = survivors.as_slice() {
                let merged_one = MergedCandidate::Single(only);
                let display = merged_one.display();
                let value = merged_one.value();
                return query_matcher
                    .match_pair(display, value, true)
                    .map(|outcome| {
                        vec![RankedCandidate {
                            candidate: merged_one.into_owned(),
                            match_indices: outcome.indices,
                            class: outcome.class,
                        }]
                    })
                    .unwrap_or_default();
            }
            let merged = merge::merge_borrowed(survivors.iter().copied(), survivors.len(), bucket);
            return score_and_sort(merged.into_values(), &mut query_matcher, bucket, true);
        }
        let merged = merge::merge_borrowed(candidates, capacity_hint, bucket);
        if merged.is_empty() {
            return Vec::new();
        }
        let mut query_matcher = QueryMatcher::with_ascii(query, Some(aq));
        return score_and_sort(merged.into_values(), &mut query_matcher, bucket, false);
    }

    let merged = merge::merge_borrowed(candidates, capacity_hint, bucket);
    if merged.is_empty() {
        return Vec::new();
    }
    let mut query_matcher = QueryMatcher::with_ascii(query, None);
    score_and_sort(merged.into_values(), &mut query_matcher, bucket, false)
}

/// Scores merged candidates, sorts compact entries, and materializes survivors.
fn score_and_sort<'a>(
    merged: impl ExactSizeIterator<Item = MergedCandidate<'a>>,
    query_matcher: &mut QueryMatcher<'_>,
    bucket: PositionBucket,
    pre_verified_ascii_subseq: bool,
) -> Vec<RankedCandidate> {
    let mut matched: Vec<ScoredEntry<'a>> = Vec::with_capacity(merged.len());
    for candidate in merged {
        let display = candidate.display();
        let value = candidate.value();
        if let Some(outcome) = query_matcher.match_pair(display, value, pre_verified_ascii_subseq) {
            let key = SortKey::new(
                display,
                candidate.source(),
                candidate.weight(),
                &outcome,
                bucket,
            );
            matched.push(ScoredEntry {
                key,
                candidate,
                indices: outcome.indices,
            });
        }
    }

    matched.sort_unstable_by(|a, b| {
        a.key
            .cmp(&b.key)
            .then_with(|| {
                a.candidate
                    .value()
                    .as_bytes()
                    .cmp(b.candidate.value().as_bytes())
            })
            .then_with(|| a.candidate.kind().cmp(&b.candidate.kind()))
    });

    matched
        .into_iter()
        .map(|entry| RankedCandidate {
            candidate: entry.candidate.into_owned(),
            match_indices: entry.indices,
            class: entry.key.class(),
        })
        .collect()
}

/// Compact pre-materialized entry sorted before cloning surviving candidates.
struct ScoredEntry<'a> {
    key: SortKey,
    candidate: MergedCandidate<'a>,
    indices: Vec<usize>,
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
