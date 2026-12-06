//! Query matching: deterministic match tiers plus `nucleo-matcher` fuzzy scoring.
//!
//! Every reported match index is a `char` index into `candidate.display`.

use std::collections::BTreeSet;

use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::proto::Candidate;

/// Match quality tier (lower is better).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchClass {
    /// `display` or `value` equals the query.
    Exact,
    /// `display` or `value` starts with the query, respecting case.
    Prefix,
    /// `display` or `value` starts with the query, ignoring case.
    PrefixIgnoreCase,
    /// The query splits into chunks, each anchored at the start of a later
    /// word and matching within it (`gco` -> `git-checkout`, `fb` -> `fooBar`).
    WordBoundary,
    /// The query is a fuzzy subsequence.
    Fuzzy,
}

/// Outcome of matching one candidate against the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchOutcome {
    /// Match quality tier.
    pub class: MatchClass,
    /// `nucleo-matcher` score (higher is better, `0` when unavailable).
    pub score: u16,
    /// Sorted, deduplicated `char` indices into `display`.
    pub indices: Vec<usize>,
}

/// Reusable query matcher holding the `nucleo` scratch memory.
pub struct QueryMatcher {
    query: String,
    query_chars: Vec<char>,
    atom: Atom,
    matcher: Matcher,
    haystack_buf: Vec<char>,
    index_buf: Vec<u32>,
}

impl QueryMatcher {
    /// Prepares a matcher for `query`.
    pub fn new(query: &str) -> Self {
        let mut config = Config::DEFAULT;
        config.prefer_prefix = true;
        Self {
            query: query.to_owned(),
            query_chars: query.chars().collect(),
            atom: Atom::new(
                query,
                CaseMatching::Ignore,
                Normalization::Smart,
                AtomKind::Fuzzy,
                false,
            ),
            matcher: Matcher::new(config),
            haystack_buf: Vec::new(),
            index_buf: Vec::new(),
        }
    }

    /// Matches a candidate, returning `None` when it does not match at all.
    pub fn match_candidate(&mut self, candidate: &Candidate) -> Option<MatchOutcome> {
        if self.query.is_empty() {
            return Some(MatchOutcome {
                class: MatchClass::Prefix,
                score: 0,
                indices: Vec::new(),
            });
        }

        let display = candidate.display.as_str();
        let value = candidate.value.as_str();
        let display_tier = self.tier(display);
        let value_tier = if value == display {
            None
        } else {
            self.tier(value)
        };

        let display_fuzzy = self.fuzzy(display);
        let value_fuzzy = if value == display {
            None
        } else {
            self.fuzzy(value)
        };

        let class = [
            display_tier.as_ref().map(|(class, _)| *class),
            value_tier.as_ref().map(|(class, _)| *class),
            display_fuzzy.as_ref().map(|_| MatchClass::Fuzzy),
            value_fuzzy.as_ref().map(|_| MatchClass::Fuzzy),
        ]
        .into_iter()
        .flatten()
        .min()?;

        let score = display_fuzzy
            .as_ref()
            .map(|(score, _)| *score)
            .max(value_fuzzy.as_ref().map(|(score, _)| *score))
            .unwrap_or(0);
        let indices = display_tier
            .map(|(_, indices)| indices)
            .or_else(|| display_fuzzy.map(|(_, indices)| indices))
            .unwrap_or_default();

        Some(MatchOutcome {
            class,
            score,
            indices,
        })
    }

    /// Classifies `text` into the best non-fuzzy tier, with `char` indices into `text`.
    fn tier(&self, text: &str) -> Option<(MatchClass, Vec<usize>)> {
        let prefix_indices = || (0..self.query_chars.len()).collect::<Vec<_>>();
        if text == self.query {
            return Some((MatchClass::Exact, prefix_indices()));
        }
        if text.starts_with(&self.query) {
            return Some((MatchClass::Prefix, prefix_indices()));
        }
        if starts_with_ignore_case(text, &self.query_chars) {
            return Some((MatchClass::PrefixIgnoreCase, prefix_indices()));
        }
        word_boundary_match(text, &self.query_chars)
            .map(|indices| (MatchClass::WordBoundary, indices))
    }

    /// Runs `nucleo` fuzzy matching against `text`.
    fn fuzzy(&mut self, text: &str) -> Option<(u16, Vec<usize>)> {
        let haystack = if text.is_ascii() {
            Utf32Str::Ascii(text.as_bytes())
        } else {
            self.haystack_buf.clear();
            self.haystack_buf.extend(text.chars());
            Utf32Str::Unicode(&self.haystack_buf)
        };
        // `nucleo` panics on haystacks longer than `u32::MAX` codepoints.
        if u32::try_from(haystack.len()).is_err() {
            return None;
        }
        self.index_buf.clear();
        let score = self
            .atom
            .indices(haystack, &mut self.matcher, &mut self.index_buf)?;
        let indices: BTreeSet<usize> = self
            .index_buf
            .iter()
            .filter_map(|index| usize::try_from(*index).ok())
            .collect();
        Some((score, indices.into_iter().collect()))
    }
}

/// Compares two characters ignoring case (Unicode-aware, multi-char folds included).
fn eq_ignore_case(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// Returns whether `text` starts with `query`, comparing each `char` case-insensitively.
fn starts_with_ignore_case(text: &str, query: &[char]) -> bool {
    let mut chars = text.chars();
    query
        .iter()
        .all(|q| chars.next().is_some_and(|c| eq_ignore_case(c, *q)))
}

/// Splits `text` into words of `(char index, char)` pairs.
///
/// Words are maximal alphanumeric runs, additionally split on lower-to-upper
/// camel-case transitions. Separators (`-`, `_`, `.`, `/`, spaces, ...) are
/// not part of any word.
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

/// Matches `query` as word-anchored chunks taken from words in order.
///
/// The query is split into consecutive chunks. Each chunk must start on the
/// first character of a word and continue as a subsequence inside that same
/// word. For example `gco` matches `git-checkout` as `g` + `c(heck)o`, and
/// `fb` matches `fooBar`. Returns the matched `char` indices into `text`. The
/// search prefers the earliest word and the longest chunk, matching chunk
/// characters at their earliest positions, so it is deterministic.
fn word_boundary_match(text: &str, query: &[char]) -> Option<Vec<usize>> {
    if query.is_empty() {
        return None;
    }
    let words = words(text);
    let mut failed = BTreeSet::new();
    let mut indices = Vec::with_capacity(query.len());
    if search_words(&words, query, 0, 0, &mut failed, &mut indices) {
        Some(indices)
    } else {
        None
    }
}

/// Greedily matches the longest prefix of `query` as a subsequence of `word`
/// whose first character is anchored on the word's first character.
///
/// Returns the `char` indices of the matched characters; empty when the word
/// does not start with the query's first character. Greedy earliest matching
/// is optimal here: every shorter chunk reuses the same leading positions.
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

/// Depth-first search over `(query offset, word offset)` with failure memoization.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{CandidateKind, SourceId, Suffix};

    fn candidate(display: &str) -> Candidate {
        Candidate {
            value: display.into(),
            display: display.into(),
            description: None,
            tag: None,
            kind: CandidateKind::Command,
            source: SourceId::Zsh,
            weight: None,
            suffix: Suffix::None,
        }
    }

    fn outcome(query: &str, display: &str) -> Option<MatchOutcome> {
        QueryMatcher::new(query).match_candidate(&candidate(display))
    }

    #[test]
    fn classifies_tiers() {
        assert_eq!(outcome("git", "git").unwrap().class, MatchClass::Exact);
        assert_eq!(outcome("gi", "git").unwrap().class, MatchClass::Prefix);
        assert_eq!(
            outcome("GI", "git").unwrap().class,
            MatchClass::PrefixIgnoreCase
        );
        assert_eq!(
            outcome("gco", "git-checkout").unwrap().class,
            MatchClass::WordBoundary
        );
        assert_eq!(outcome("it", "git").unwrap().class, MatchClass::Fuzzy);
        assert_eq!(outcome("xyz", "git"), None);
    }

    #[test]
    fn word_boundary_indices_follow_words() {
        assert_eq!(
            outcome("gco", "git-checkout").unwrap().indices,
            vec![0, 4, 9]
        );
        assert_eq!(outcome("fb", "fooBar").unwrap().indices, vec![0, 3]);
        assert_eq!(outcome("co", "git-checkout").unwrap().indices, vec![4, 9]);
    }

    #[test]
    fn word_boundary_backtracks_past_greedy_dead_ends() {
        // Greedy `ab` from word 1 strands `c`; backtracking takes `a` then `bc`.
        assert_eq!(
            word_boundary_match("ab-bc", &['a', 'b', 'c']),
            Some(vec![0, 3, 4])
        );
    }

    #[test]
    fn fuzzy_indices_are_char_indices_for_unicode() {
        let result = outcome("ür", "größer-überall").unwrap();
        let len = "größer-überall".chars().count();
        assert!(result.indices.iter().all(|index| *index < len));
        assert_ne!(result.indices, Vec::<usize>::new());
    }

    #[test]
    fn empty_query_matches_everything_without_indices() {
        let result = outcome("", "anything").unwrap();
        assert_eq!(result.indices, Vec::<usize>::new());
    }

    #[test]
    fn value_match_keeps_display_indices_valid() {
        let mut c = candidate("short");
        c.value = "much-longer-value".into();
        let result = QueryMatcher::new("much-longer-value")
            .match_candidate(&c)
            .unwrap();
        assert_eq!(result.class, MatchClass::Exact);
        let len = c.display.chars().count();
        assert!(result.indices.iter().all(|index| *index < len));
    }
}
