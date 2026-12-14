//! Query matching: deterministic match tiers plus `nucleo-matcher` fuzzy scoring.
//!
//! Every reported match index is a `char` index into `candidate.display`.

use std::cell::RefCell;
use std::collections::BTreeSet;

use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// Maximum flat memo table cells (`query_len * word_count`) before falling back to a sparse set.
const MAX_FLAT_MEMO: usize = 4096;

/// Stack-inline capacity for ASCII query `(lower, case_mask)` pairs.
const INLINE_ASCII_QUERY_CAP: usize = 32;

/// Reusable scratch memory bundled in thread-local storage so repeated ranking
/// and refiltering calls allocate neither `nucleo`'s ~135 KB matrix slab nor
/// per-call word-boundary working buffers.
struct MatcherScratch {
    matcher: Matcher,
    haystack_buf: Vec<char>,
    index_buf: Vec<u32>,
    wb: WordBoundaryScratch,
}

impl MatcherScratch {
    fn new() -> Self {
        let mut config = Config::DEFAULT;
        config.prefer_prefix = true;
        Self {
            matcher: Matcher::new(config),
            haystack_buf: Vec::new(),
            index_buf: Vec::new(),
            wb: WordBoundaryScratch::default(),
        }
    }
}

thread_local! {
    static SCRATCH: RefCell<Option<MatcherScratch>> = const { RefCell::new(None) };
}

fn checkout_scratch() -> MatcherScratch {
    let cached = SCRATCH
        .try_with(|cell| cell.try_borrow_mut().ok().and_then(|mut slot| slot.take()))
        .ok()
        .flatten();
    if let Some(mut scratch) = cached {
        scratch.matcher.config.prefer_prefix = true;
        scratch
    } else {
        MatcherScratch::new()
    }
}

fn return_scratch(scratch: MatcherScratch) {
    let _ = SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut()
            && slot.is_none()
        {
            *slot = Some(scratch);
        }
    });
}

/// Precomputed ASCII query bytes paired with a branchless case-fold mask:
/// `(lower_byte, 0x20)` for ASCII letters, `(byte, 0x00)` for non-letters.
pub struct AsciiQuery {
    storage: AsciiQueryStorage,
}

enum AsciiQueryStorage {
    Inline {
        buf: [(u8, u8); INLINE_ASCII_QUERY_CAP],
        len: usize,
    },
    Heap(Vec<(u8, u8)>),
}

impl AsciiQuery {
    /// Builds an ASCII prefilter query when `query` is non-empty ASCII.
    #[must_use]
    pub fn from_query(query: &str) -> Option<Self> {
        if query.is_empty() || !query.is_ascii() {
            return None;
        }
        let bytes = query.as_bytes();
        if bytes.len() <= INLINE_ASCII_QUERY_CAP {
            let mut buf = [(0_u8, 0_u8); INLINE_ASCII_QUERY_CAP];
            for (slot, &b) in buf.iter_mut().zip(bytes.iter()) {
                let lower = b.to_ascii_lowercase();
                let mask = if lower.is_ascii_lowercase() { 0x20 } else { 0 };
                *slot = (lower, mask);
            }
            Some(Self {
                storage: AsciiQueryStorage::Inline {
                    buf,
                    len: bytes.len(),
                },
            })
        } else {
            let pairs = bytes
                .iter()
                .map(|&b| {
                    let lower = b.to_ascii_lowercase();
                    let mask = if lower.is_ascii_lowercase() { 0x20 } else { 0 };
                    (lower, mask)
                })
                .collect();
            Some(Self {
                storage: AsciiQueryStorage::Heap(pairs),
            })
        }
    }

    #[inline]
    #[must_use]
    pub fn as_pairs(&self) -> &[(u8, u8)] {
        match &self.storage {
            AsciiQueryStorage::Inline { buf, len } => buf.get(..*len).unwrap_or_default(),
            AsciiQueryStorage::Heap(vec) => vec.as_slice(),
        }
    }

    /// Returns `false` only when `text` is ASCII and guaranteed not to match
    /// under any tier or `nucleo` fuzzy rule.
    #[inline]
    #[must_use]
    pub fn may_match_text(&self, text: &str) -> bool {
        if !text.is_ascii() {
            return true;
        }
        is_ascii_subsequence_ignore_case(text.as_bytes(), self.as_pairs())
    }
}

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

/// Result of matching a candidate's `display` string.
struct DisplayMatch {
    tier: Option<(MatchClass, Vec<usize>)>,
    score: Option<u16>,
    fuzzy_indices: Option<Vec<usize>>,
}

impl DisplayMatch {
    const NONE: Self = Self {
        tier: None,
        score: None,
        fuzzy_indices: None,
    };
}

/// Reusable scratch buffers for word-boundary matching across candidates.
#[derive(Default)]
struct WordBoundaryScratch {
    word_ranges: Vec<(usize, usize)>,
    word_chars: Vec<(usize, char)>,
    pos_buf: Vec<usize>,
    indices_buf: Vec<usize>,
    failed_bits: Vec<bool>,
}

/// Memo table for failed `(query_at, word_at)` search states.
enum FailedMemo<'a> {
    Table {
        bits: &'a mut Vec<bool>,
        stride: usize,
    },
    Sparse(BTreeSet<(usize, usize)>),
}

impl<'a> FailedMemo<'a> {
    fn new(bits: &'a mut Vec<bool>, query_len: usize, word_count: usize) -> Self {
        if let Some(total) = query_len.checked_mul(word_count)
            && total <= MAX_FLAT_MEMO
        {
            bits.clear();
            bits.resize(total, false);
            Self::Table {
                bits,
                stride: word_count,
            }
        } else {
            Self::Sparse(BTreeSet::new())
        }
    }

    #[inline]
    fn contains(&self, query_at: usize, word_at: usize) -> bool {
        match self {
            Self::Table { bits, stride } => query_at
                .checked_mul(*stride)
                .and_then(|base| base.checked_add(word_at))
                .and_then(|idx| bits.get(idx).copied())
                .unwrap_or(false),
            Self::Sparse(set) => set.contains(&(query_at, word_at)),
        }
    }

    #[inline]
    fn insert(&mut self, query_at: usize, word_at: usize) {
        match self {
            Self::Table { bits, stride } => {
                if let Some(slot) = query_at
                    .checked_mul(*stride)
                    .and_then(|base| base.checked_add(word_at))
                    .and_then(|idx| bits.get_mut(idx))
                {
                    *slot = true;
                }
            }
            Self::Sparse(set) => {
                set.insert((query_at, word_at));
            }
        }
    }
}

/// Reusable query matcher holding the `nucleo` scratch memory and word buffers.
pub struct QueryMatcher<'q> {
    query: &'q str,
    ascii_query: Option<AsciiQuery>,
    query_chars: Vec<char>,
    query_char_len: usize,
    atom: Option<Atom>,
    scratch: Option<MatcherScratch>,
}

impl Drop for QueryMatcher<'_> {
    fn drop(&mut self) {
        if let Some(scratch) = self.scratch.take() {
            return_scratch(scratch);
        }
    }
}

impl<'q> QueryMatcher<'q> {
    /// Prepares a matcher for `query`, optionally reusing an already-built [`AsciiQuery`].
    pub fn with_ascii(query: &'q str, ascii_query: Option<AsciiQuery>) -> Self {
        if query.is_empty() {
            return Self {
                query,
                ascii_query: None,
                query_chars: Vec::new(),
                query_char_len: 0,
                atom: None,
                scratch: None,
            };
        }
        let (ascii_query, query_chars, query_char_len) = ascii_query
            .or_else(|| AsciiQuery::from_query(query))
            .map_or_else(
                || {
                    let chars: Vec<char> = query.chars().collect();
                    let len = chars.len();
                    (None, chars, len)
                },
                |ascii| {
                    let len = ascii.as_pairs().len();
                    (Some(ascii), Vec::new(), len)
                },
            );
        Self {
            query,
            ascii_query,
            query_chars,
            query_char_len,
            atom: Some(Atom::new(
                query,
                CaseMatching::Ignore,
                Normalization::Smart,
                AtomKind::Fuzzy,
                false,
            )),
            scratch: Some(checkout_scratch()),
        }
    }

    /// Prepares a matcher for `query`.
    #[cfg(test)]
    pub fn new(query: &'q str) -> Self {
        Self::with_ascii(query, None)
    }

    /// Matches a `(display, value)` pair, returning `None` when neither matches.
    ///
    /// When `pre_verified_ascii_subseq` is `true`, the caller guarantees that
    /// `display == value` and that any ASCII text already passed the case-insensitive
    /// ASCII subsequence prefilter, avoiding a redundant scan.
    pub fn match_pair(
        &mut self,
        display: &str,
        value: &str,
        pre_verified_ascii_subseq: bool,
    ) -> Option<MatchOutcome> {
        if self.query.is_empty() {
            return Some(MatchOutcome {
                class: MatchClass::Prefix,
                score: 0,
                indices: Vec::new(),
            });
        }

        let same = pre_verified_ascii_subseq || value == display;
        let display_match = self.match_display(display, pre_verified_ascii_subseq);

        if same {
            let class = display_match
                .tier
                .as_ref()
                .map(|(class, _)| *class)
                .or_else(|| display_match.score.map(|_| MatchClass::Fuzzy))?;
            let score = display_match.score.unwrap_or(0);
            let indices = display_match
                .tier
                .map(|(_, indices)| indices)
                .or(display_match.fuzzy_indices)
                .unwrap_or_default();
            return Some(MatchOutcome {
                class,
                score,
                indices,
            });
        }

        let need_value_tier = display_match
            .tier
            .as_ref()
            .is_none_or(|(class, _)| *class != MatchClass::Exact);
        let (value_tier_class, value_score) = self.match_value(value, need_value_tier);

        let class = [
            display_match.tier.as_ref().map(|(class, _)| *class),
            value_tier_class,
            display_match.score.map(|_| MatchClass::Fuzzy),
            value_score.map(|_| MatchClass::Fuzzy),
        ]
        .into_iter()
        .flatten()
        .min()?;

        let score = display_match.score.max(value_score).unwrap_or(0);
        let indices = display_match
            .tier
            .map(|(_, indices)| indices)
            .or(display_match.fuzzy_indices)
            .unwrap_or_default();

        Some(MatchOutcome {
            class,
            score,
            indices,
        })
    }

    /// Evaluates tier and fuzzy score/indices for `display`.
    ///
    /// Only requests `nucleo` indices when no non-fuzzy tier matched, avoiding
    /// traceback and allocation whenever a tier already provides `indices`.
    fn match_display(&mut self, display: &str, pre_verified_subseq: bool) -> DisplayMatch {
        if self.ascii_query.is_some() && display.is_ascii() {
            let d_bytes = display.as_bytes();
            let q_bytes = self.query.as_bytes();
            if d_bytes.len() < q_bytes.len() {
                return DisplayMatch::NONE;
            }
            if d_bytes == q_bytes {
                let score = self.fuzzy_score_ascii(d_bytes);
                return DisplayMatch {
                    tier: Some((MatchClass::Exact, self.prefix_indices())),
                    score,
                    fuzzy_indices: None,
                };
            }
            if let Some(prefix) = d_bytes.get(..q_bytes.len()) {
                if prefix == q_bytes {
                    let score = self.fuzzy_score_ascii(d_bytes);
                    return DisplayMatch {
                        tier: Some((MatchClass::Prefix, self.prefix_indices())),
                        score,
                        fuzzy_indices: None,
                    };
                }
                if prefix.eq_ignore_ascii_case(q_bytes) {
                    let score = self.fuzzy_score_ascii(d_bytes);
                    return DisplayMatch {
                        tier: Some((MatchClass::PrefixIgnoreCase, self.prefix_indices())),
                        score,
                        fuzzy_indices: None,
                    };
                }
            }
            if !pre_verified_subseq
                && self
                    .ascii_query
                    .as_ref()
                    .is_some_and(|aq| !is_ascii_subsequence_ignore_case(d_bytes, aq.as_pairs()))
            {
                return DisplayMatch::NONE;
            }
            if let Some(indices) = self.word_boundary_match_ascii(d_bytes, true) {
                let score = self.fuzzy_score_ascii(d_bytes);
                return DisplayMatch {
                    tier: Some((MatchClass::WordBoundary, indices)),
                    score,
                    fuzzy_indices: None,
                };
            }
            return match self.fuzzy_indices_ascii(d_bytes) {
                Some((score, indices)) => DisplayMatch {
                    tier: None,
                    score: Some(score),
                    fuzzy_indices: Some(indices),
                },
                None => DisplayMatch::NONE,
            };
        }

        let display_tier = self.tier_unicode(display, true);
        if display_tier.is_some() {
            let score = self.fuzzy_score(display);
            DisplayMatch {
                tier: display_tier,
                score,
                fuzzy_indices: None,
            }
        } else {
            match self.fuzzy_indices(display) {
                Some((score, indices)) => DisplayMatch {
                    tier: None,
                    score: Some(score),
                    fuzzy_indices: Some(indices),
                },
                None => DisplayMatch::NONE,
            }
        }
    }

    /// Evaluates tier class (never indices) and fuzzy score (never indices) for `value`.
    fn match_value(&mut self, value: &str, need_tier: bool) -> (Option<MatchClass>, Option<u16>) {
        if self.ascii_query.is_some() && value.is_ascii() {
            let v_bytes = value.as_bytes();
            let q_bytes = self.query.as_bytes();
            if v_bytes.len() < q_bytes.len() {
                return (None, None);
            }
            if need_tier {
                if v_bytes == q_bytes {
                    return (Some(MatchClass::Exact), self.fuzzy_score_ascii(v_bytes));
                }
                if let Some(prefix) = v_bytes.get(..q_bytes.len()) {
                    if prefix == q_bytes {
                        return (Some(MatchClass::Prefix), self.fuzzy_score_ascii(v_bytes));
                    }
                    if prefix.eq_ignore_ascii_case(q_bytes) {
                        return (
                            Some(MatchClass::PrefixIgnoreCase),
                            self.fuzzy_score_ascii(v_bytes),
                        );
                    }
                }
            }
            if self
                .ascii_query
                .as_ref()
                .is_some_and(|aq| !is_ascii_subsequence_ignore_case(v_bytes, aq.as_pairs()))
            {
                return (None, None);
            }
            let tier_class =
                if need_tier && self.word_boundary_match_ascii(v_bytes, false).is_some() {
                    Some(MatchClass::WordBoundary)
                } else {
                    None
                };
            let score = self.fuzzy_score_ascii(v_bytes);
            return (tier_class, score);
        }

        let tier_class = if need_tier {
            self.tier_unicode(value, false).map(|(class, _)| class)
        } else {
            None
        };
        let score = self.fuzzy_score(value);
        (tier_class, score)
    }

    #[inline]
    fn prefix_indices(&self) -> Vec<usize> {
        (0..self.query_char_len).collect()
    }

    /// Classifies `text` into the best non-fuzzy tier (Unicode-aware).
    fn tier_unicode(&mut self, text: &str, need_indices: bool) -> Option<(MatchClass, Vec<usize>)> {
        let make_prefix = |len: usize| {
            if need_indices {
                (0..len).collect()
            } else {
                Vec::new()
            }
        };
        if text == self.query {
            return Some((MatchClass::Exact, make_prefix(self.query_char_len)));
        }
        if text.starts_with(self.query) {
            return Some((MatchClass::Prefix, make_prefix(self.query_char_len)));
        }
        if self.starts_with_ignore_case_unicode(text) {
            return Some((
                MatchClass::PrefixIgnoreCase,
                make_prefix(self.query_char_len),
            ));
        }
        self.word_boundary_match_unicode(text, need_indices)
            .map(|indices| (MatchClass::WordBoundary, indices))
    }

    fn starts_with_ignore_case_unicode(&self, text: &str) -> bool {
        let mut chars = text.chars();
        if let Some(aq) = &self.ascii_query {
            aq.as_pairs().iter().all(|&(q, _)| {
                chars
                    .next()
                    .is_some_and(|c| eq_ignore_case(c, char::from(q)))
            })
        } else {
            self.query_chars
                .iter()
                .all(|&q| chars.next().is_some_and(|c| eq_ignore_case(c, q)))
        }
    }

    /// Runs `nucleo` fuzzy score-only matching against ASCII bytes.
    #[inline]
    fn fuzzy_score_ascii(&mut self, bytes: &[u8]) -> Option<u16> {
        if u32::try_from(bytes.len()).is_err() {
            return None;
        }
        let atom = self.atom.as_ref()?;
        let scratch = self.scratch.as_mut()?;
        atom.score(Utf32Str::Ascii(bytes), &mut scratch.matcher)
    }

    /// Runs `nucleo` fuzzy matching with indices against ASCII bytes.
    fn fuzzy_indices_ascii(&mut self, bytes: &[u8]) -> Option<(u16, Vec<usize>)> {
        if u32::try_from(bytes.len()).is_err() {
            return None;
        }
        let atom = self.atom.as_ref()?;
        let scratch = self.scratch.as_mut()?;
        scratch.index_buf.clear();
        let score = atom.indices(
            Utf32Str::Ascii(bytes),
            &mut scratch.matcher,
            &mut scratch.index_buf,
        )?;
        Some((score, finalize_indices(&mut scratch.index_buf)))
    }

    /// Runs `nucleo` fuzzy score-only matching against arbitrary UTF-8 `text`.
    fn fuzzy_score(&mut self, text: &str) -> Option<u16> {
        let atom = self.atom.as_ref()?;
        let scratch = self.scratch.as_mut()?;
        let haystack = if text.is_ascii() {
            Utf32Str::Ascii(text.as_bytes())
        } else {
            scratch.haystack_buf.clear();
            scratch.haystack_buf.extend(text.chars());
            Utf32Str::Unicode(&scratch.haystack_buf)
        };
        if u32::try_from(haystack.len()).is_err() {
            return None;
        }
        atom.score(haystack, &mut scratch.matcher)
    }

    /// Runs `nucleo` fuzzy matching with indices against arbitrary UTF-8 `text`.
    fn fuzzy_indices(&mut self, text: &str) -> Option<(u16, Vec<usize>)> {
        let atom = self.atom.as_ref()?;
        let scratch = self.scratch.as_mut()?;
        let haystack = if text.is_ascii() {
            Utf32Str::Ascii(text.as_bytes())
        } else {
            scratch.haystack_buf.clear();
            scratch.haystack_buf.extend(text.chars());
            Utf32Str::Unicode(&scratch.haystack_buf)
        };
        // `nucleo` panics on haystacks longer than `u32::MAX` codepoints.
        if u32::try_from(haystack.len()).is_err() {
            return None;
        }
        scratch.index_buf.clear();
        let score = atom.indices(haystack, &mut scratch.matcher, &mut scratch.index_buf)?;
        Some((score, finalize_indices(&mut scratch.index_buf)))
    }

    /// Zero-allocation ASCII word-boundary matching using reusable scratch buffers.
    fn word_boundary_match_ascii(
        &mut self,
        bytes: &[u8],
        need_indices: bool,
    ) -> Option<Vec<usize>> {
        let pairs = self.ascii_query.as_ref()?.as_pairs();
        let &(first_q, first_mask) = pairs.first()?;
        let scratch = self.scratch.as_mut()?;
        let first_word =
            split_words_ascii(bytes, &mut scratch.wb.word_ranges, first_q, first_mask)?;

        // Fast path: if the first matching word satisfies the entire query in one
        // anchored subsequence (e.g. `chec` in `git-check`), skip memo setup and DFS.
        scratch.wb.pos_buf.clear();
        if let Some(&(word_start, word_end)) = scratch.wb.word_ranges.get(first_word) {
            anchored_subsequence_ascii(bytes, word_start, word_end, pairs, &mut scratch.wb.pos_buf);
            if scratch.wb.pos_buf.len() == pairs.len() {
                return Some(if need_indices {
                    scratch.wb.pos_buf.clone()
                } else {
                    Vec::new()
                });
            }
        }

        scratch.wb.pos_buf.clear();
        scratch.wb.indices_buf.clear();
        let mut failed = FailedMemo::new(
            &mut scratch.wb.failed_bits,
            pairs.len(),
            scratch.wb.word_ranges.len(),
        );
        let matched = search_words_ascii(
            bytes,
            &scratch.wb.word_ranges,
            pairs,
            0,
            first_word,
            &mut failed,
            &mut scratch.wb.pos_buf,
            &mut scratch.wb.indices_buf,
        );
        if matched {
            Some(if need_indices {
                scratch.wb.indices_buf.clone()
            } else {
                Vec::new()
            })
        } else {
            None
        }
    }

    /// Zero-allocation Unicode word-boundary matching using reusable scratch buffers.
    fn word_boundary_match_unicode(
        &mut self,
        text: &str,
        need_indices: bool,
    ) -> Option<Vec<usize>> {
        if self.query_char_len == 0 {
            return None;
        }
        // Populate `query_chars` lazily only if an ASCII query meets non-ASCII text.
        if self.query_chars.is_empty()
            && let Some(aq) = &self.ascii_query
        {
            self.query_chars
                .extend(aq.as_pairs().iter().map(|&(b, _)| char::from(b)));
        }
        let first_q = *self.query_chars.first()?;
        let scratch = self.scratch.as_mut()?;
        if !split_words_unicode(
            text,
            &mut scratch.wb.word_chars,
            &mut scratch.wb.word_ranges,
            first_q,
        ) {
            return None;
        }
        scratch.wb.pos_buf.clear();
        scratch.wb.indices_buf.clear();
        let mut failed = FailedMemo::new(
            &mut scratch.wb.failed_bits,
            self.query_chars.len(),
            scratch.wb.word_ranges.len(),
        );
        let matched = search_words_unicode(
            &scratch.wb.word_chars,
            &scratch.wb.word_ranges,
            &self.query_chars,
            0,
            0,
            &mut failed,
            &mut scratch.wb.pos_buf,
            &mut scratch.wb.indices_buf,
        );
        if matched {
            Some(if need_indices {
                scratch.wb.indices_buf.clone()
            } else {
                Vec::new()
            })
        } else {
            None
        }
    }
}

/// Converts raw `nucleo` match indices into sorted, deduplicated `usize` indices.
#[inline]
fn finalize_indices(index_buf: &mut Vec<u32>) -> Vec<usize> {
    index_buf.sort_unstable();
    index_buf.dedup();
    index_buf
        .iter()
        .filter_map(|index| usize::try_from(*index).ok())
        .collect()
}

/// Returns whether precomputed ASCII `(lower, case_mask)` `query_pairs` is a
/// case-insensitive subsequence of ASCII `text`.
#[inline]
fn is_ascii_subsequence_ignore_case(text: &[u8], query_pairs: &[(u8, u8)]) -> bool {
    if text.len() < query_pairs.len() {
        return false;
    }
    let mut hay = text;
    for (rem_idx, &(needle, mask)) in query_pairs.iter().enumerate() {
        let remaining_after = query_pairs.len().saturating_sub(rem_idx.saturating_add(1));
        let search_len = hay.len().saturating_sub(remaining_after);
        let Some(window) = hay.get(..search_len) else {
            return false;
        };
        let Some(pos) = window.iter().position(|&b| (b | mask) == needle) else {
            return false;
        };
        hay = hay.get(pos.saturating_add(1)..).unwrap_or_default();
    }
    true
}

/// Compares two characters ignoring case (Unicode-aware, multi-char folds included).
#[inline]
fn eq_ignore_case(a: char, b: char) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b || a.to_lowercase().eq(b.to_lowercase())
    }
}

/// Splits ASCII `bytes` into `(start, end)` word ranges (alphanumeric runs split
/// on lower-to-upper camelCase transitions). Returns the index of the first word
/// starting with `(first_q, first_mask)`, or `None` if no word does.
fn split_words_ascii(
    bytes: &[u8],
    ranges: &mut Vec<(usize, usize)>,
    first_q: u8,
    first_mask: u8,
) -> Option<usize> {
    ranges.clear();
    let mut start: Option<usize> = None;
    let mut prev: Option<u8> = None;
    let mut first_match: Option<usize> = None;
    for (idx, &b) in bytes.iter().enumerate() {
        if b.is_ascii_alphanumeric() {
            let camel_break =
                prev.is_some_and(|p| p.is_ascii_lowercase() && b.is_ascii_uppercase());
            if camel_break && let Some(word_start) = start.take() {
                ranges.push((word_start, idx));
            }
            if start.is_none() {
                start = Some(idx);
                if first_match.is_none() && (b | first_mask) == first_q {
                    first_match = Some(ranges.len());
                }
            }
        } else if let Some(word_start) = start.take() {
            ranges.push((word_start, idx));
        }
        prev = Some(b);
    }
    if let Some(word_start) = start {
        ranges.push((word_start, bytes.len()));
    }
    first_match
}

/// Splits Unicode `text` into flat `(char_index, char)` storage plus `(start, end)`
/// slices inside `word_chars`. Returns whether any word begins with `first_q`.
fn split_words_unicode(
    text: &str,
    word_chars: &mut Vec<(usize, char)>,
    ranges: &mut Vec<(usize, usize)>,
    first_q: char,
) -> bool {
    word_chars.clear();
    ranges.clear();
    let mut start: Option<usize> = None;
    let mut prev: Option<char> = None;
    let mut has_first = false;
    for (char_idx, ch) in text.chars().enumerate() {
        if ch.is_alphanumeric() {
            let camel_break = prev.is_some_and(|p| p.is_lowercase() && ch.is_uppercase());
            if camel_break && let Some(word_start) = start.take() {
                ranges.push((word_start, word_chars.len()));
            }
            if start.is_none() {
                start = Some(word_chars.len());
                if eq_ignore_case(ch, first_q) {
                    has_first = true;
                }
            }
            word_chars.push((char_idx, ch));
        } else if let Some(word_start) = start.take() {
            ranges.push((word_start, word_chars.len()));
        }
        prev = Some(ch);
    }
    if let Some(word_start) = start {
        ranges.push((word_start, word_chars.len()));
    }
    has_first
}

/// Greedily matches the longest prefix of `query_pairs` as an anchored subsequence
/// of the ASCII word at `bytes[word_start..word_end]`, appending char indices to `out`.
fn anchored_subsequence_ascii(
    bytes: &[u8],
    word_start: usize,
    word_end: usize,
    query_pairs: &[(u8, u8)],
    out: &mut Vec<usize>,
) {
    let Some(word) = bytes.get(word_start..word_end) else {
        return;
    };
    let Some((&(first_q, first_mask), rest_q)) = query_pairs.split_first() else {
        return;
    };
    let Some((&first_b, rest_b)) = word.split_first() else {
        return;
    };
    if (first_b | first_mask) != first_q {
        return;
    }
    out.push(word_start);
    let mut cursor = 0_usize;
    for &(q, mask) in rest_q {
        let Some(slice) = rest_b.get(cursor..) else {
            break;
        };
        match slice.iter().position(|&b| (b | mask) == q) {
            Some(rel) => {
                let pos = cursor.saturating_add(rel);
                out.push(word_start.saturating_add(1).saturating_add(pos));
                cursor = pos.saturating_add(1);
            }
            None => break,
        }
    }
}

/// Greedily matches the longest prefix of `query` as an anchored subsequence
/// of the Unicode `word`, appending char indices to `out`.
fn anchored_subsequence_unicode(word: &[(usize, char)], query: &[char], out: &mut Vec<usize>) {
    let mut letters = word.iter();
    let mut wanted = query.iter();
    match (letters.next(), wanted.next()) {
        (Some(&(index, letter)), Some(&first)) if eq_ignore_case(letter, first) => {
            out.push(index);
        }
        _ => return,
    }
    for &q in wanted {
        match letters.find(|&&(_, letter)| eq_ignore_case(letter, q)) {
            Some(&(index, _)) => out.push(index),
            None => break,
        }
    }
}

/// Depth-first search over `(query offset, word offset)` on ASCII bytes.
#[allow(clippy::too_many_arguments)]
fn search_words_ascii(
    bytes: &[u8],
    ranges: &[(usize, usize)],
    query_pairs: &[(u8, u8)],
    query_at: usize,
    word_at: usize,
    failed: &mut FailedMemo<'_>,
    pos_buf: &mut Vec<usize>,
    indices: &mut Vec<usize>,
) -> bool {
    let Some(rest) = query_pairs.get(query_at..) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    if failed.contains(query_at, word_at) {
        return false;
    }
    for (offset, &(word_start, word_end)) in ranges.iter().enumerate().skip(word_at) {
        let pos_start = pos_buf.len();
        anchored_subsequence_ascii(bytes, word_start, word_end, rest, pos_buf);
        let pos_len = pos_buf.len().saturating_sub(pos_start);
        for take in (1..=pos_len).rev() {
            let mark = indices.len();
            if let Some(slice) = pos_buf.get(pos_start..pos_start.saturating_add(take)) {
                indices.extend_from_slice(slice);
            }
            if take == rest.len() {
                pos_buf.truncate(pos_start);
                return true;
            }
            let (Some(next_query), Some(next_word)) =
                (query_at.checked_add(take), offset.checked_add(1))
            else {
                indices.truncate(mark);
                continue;
            };
            if search_words_ascii(
                bytes,
                ranges,
                query_pairs,
                next_query,
                next_word,
                failed,
                pos_buf,
                indices,
            ) {
                pos_buf.truncate(pos_start);
                return true;
            }
            indices.truncate(mark);
        }
        pos_buf.truncate(pos_start);
    }
    failed.insert(query_at, word_at);
    false
}

/// Depth-first search over `(query offset, word offset)` on Unicode chars.
#[allow(clippy::too_many_arguments)]
fn search_words_unicode(
    word_chars: &[(usize, char)],
    ranges: &[(usize, usize)],
    query: &[char],
    query_at: usize,
    word_at: usize,
    failed: &mut FailedMemo<'_>,
    pos_buf: &mut Vec<usize>,
    indices: &mut Vec<usize>,
) -> bool {
    let Some(rest) = query.get(query_at..) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    if failed.contains(query_at, word_at) {
        return false;
    }
    for (offset, &(word_start, word_end)) in ranges.iter().enumerate().skip(word_at) {
        let Some(word) = word_chars.get(word_start..word_end) else {
            continue;
        };
        let pos_start = pos_buf.len();
        anchored_subsequence_unicode(word, rest, pos_buf);
        let pos_len = pos_buf.len().saturating_sub(pos_start);
        for take in (1..=pos_len).rev() {
            let mark = indices.len();
            if let Some(slice) = pos_buf.get(pos_start..pos_start.saturating_add(take)) {
                indices.extend_from_slice(slice);
            }
            if take == rest.len() {
                pos_buf.truncate(pos_start);
                return true;
            }
            let (Some(next_query), Some(next_word)) =
                (query_at.checked_add(take), offset.checked_add(1))
            else {
                indices.truncate(mark);
                continue;
            };
            if search_words_unicode(
                word_chars, ranges, query, next_query, next_word, failed, pos_buf, indices,
            ) {
                pos_buf.truncate(pos_start);
                return true;
            }
            indices.truncate(mark);
        }
        pos_buf.truncate(pos_start);
    }
    failed.insert(query_at, word_at);
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Candidate, CandidateKind, SourceId, Suffix};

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
        let c = candidate(display);
        QueryMatcher::new(query).match_pair(&c.display, &c.value, false)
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
        let mut matcher = QueryMatcher::new("abc");
        assert_eq!(
            matcher.word_boundary_match_ascii(b"ab-bc", true),
            Some(vec![0, 3, 4])
        );
        assert_eq!(
            matcher.word_boundary_match_unicode("ab-bc", true),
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
            .match_pair(&c.display, &c.value, false)
            .unwrap();
        assert_eq!(result.class, MatchClass::Exact);
        let len = c.display.chars().count();
        assert!(result.indices.iter().all(|index| *index < len));
    }
}
