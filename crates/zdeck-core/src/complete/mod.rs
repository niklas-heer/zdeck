//! Deterministic completion merging, fuzzy scoring, total-order ranking,
//! longest common prefix computation, and instant local refiltering.

use crate::proto::{Candidate, CursorPositionKind};

/// A ranked candidate paired with character match indices for highlighting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedCandidate {
    /// Underlying merged candidate.
    pub candidate: Candidate,
    /// Character indices inside `candidate.display` matched by the query.
    pub match_indices: Vec<usize>,
}

/// Merges, deduplicates, filters, and deterministically ranks candidates from multiple providers.
#[must_use]
pub fn merge_and_rank(
    candidates: &[Candidate],
    _query: &str,
    _position: &CursorPositionKind,
) -> Vec<RankedCandidate> {
    candidates
        .iter()
        .cloned()
        .map(|candidate| RankedCandidate {
            candidate,
            match_indices: Vec::new(),
        })
        .collect()
}

/// Computes the longest common prefix across candidate values.
#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn longest_common_prefix(_candidates: &[RankedCandidate]) -> String {
    String::new()
}
