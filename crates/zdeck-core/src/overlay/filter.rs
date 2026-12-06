//! Local case-insensitive multi-term matching for overlay rows.

/// Splits a query into lowercase terms. Whitespace separates terms; an empty query has none.
pub(super) fn terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// Returns `true` when every term occurs as a substring of `text`, ignoring case.
///
/// With no terms, every text matches.
pub(super) fn matches(terms: &[String], text: &str) -> bool {
    if terms.is_empty() {
        return true;
    }
    let haystack = text.to_lowercase();
    terms.iter().all(|term| haystack.contains(term.as_str()))
}
