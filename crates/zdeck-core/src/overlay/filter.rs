//! Ranking of overlay rows through the shared fuzzy [`OverlayMatcher`].

use std::cmp::Ordering;

use super::matcher::OverlayMatcher;

/// Returns the indices of the rows in `texts` that match, best score first.
///
/// Equal scores are ordered by `tie_break(a, b)` on raw indices, then by raw
/// index, so the result is a total, deterministic order. With an empty query
/// every row scores `0` and the order is the tie-break order alone.
pub(super) fn rank<'a>(
    matcher: &mut OverlayMatcher,
    texts: impl IntoIterator<Item = &'a str>,
    tie_break: impl Fn(usize, usize) -> Ordering,
) -> Vec<usize> {
    let mut scored: Vec<(u32, usize)> = texts
        .into_iter()
        .enumerate()
        .filter_map(|(index, text)| matcher.score_text(text).map(|score| (score, index)))
        .collect();
    scored.sort_unstable_by(|(score_a, a), (score_b, b)| {
        score_b
            .cmp(score_a)
            .then_with(|| tie_break(*a, *b))
            .then_with(|| a.cmp(b))
    });
    scored.into_iter().map(|(_, index)| index).collect()
}
