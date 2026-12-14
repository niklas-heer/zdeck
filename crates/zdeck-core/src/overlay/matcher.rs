//! Unified multi-term fuzzy matcher for every overlay (`Ctrl-R`, `Alt-C`, `Ctrl-T`, `F2`).
//!
//! The query is parsed with [`Pattern::parse`], so whitespace-separated terms
//! must all match (AND), and each term supports the fzf-style operators:
//!
//! | Term     | Meaning                          |
//! | -------- | -------------------------------- |
//! | `foo`    | fuzzy subsequence                |
//! | `'foo`   | exact substring                  |
//! | `^foo`   | prefix                           |
//! | `foo$`   | suffix                           |
//! | `!foo`   | must not contain `foo`           |
//!
//! Matching uses smart case (an uppercase letter in a term makes that term
//! case-sensitive) and smart Unicode normalization (`e` matches `é`).
//!
//! Two entry points keep the hot path cheap: [`OverlayMatcher::score_text`]
//! scores every row without computing highlight positions, and
//! [`OverlayMatcher::match_indices`] runs only for the rows the overlay
//! actually renders. Both reuse the matcher's scratch memory, so scoring a
//! row allocates nothing.
//!
//! Every index returned by [`OverlayMatcher::match_indices`] is a `char` index
//! into the text passed in. The haystack is built from `str::chars` rather
//! than grapheme clusters, so combining marks and multi-byte characters keep a
//! one-to-one mapping between haystack positions and `char` positions.

use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// Bit 63 marks text containing non-ASCII bytes (or a positive non-ASCII needle).
pub(super) const NON_ASCII_BIT: u64 = 1_u64 << 63;

/// Maps each ASCII byte (`0..128`) to a case-folded bit in `0..63`, or `0` for
/// unmapped rare punctuation/control bytes.
const fn ascii_byte_bit(byte: u8) -> u64 {
    match byte {
        b'a'..=b'z' => 1_u64 << byte.saturating_sub(b'a'),
        b'A'..=b'Z' => 1_u64 << byte.saturating_sub(b'A'),
        b'0'..=b'9' => 1_u64 << byte.saturating_sub(b'0').saturating_add(26),
        b'/' => 1_u64 << 36,
        b'.' => 1_u64 << 37,
        b'_' => 1_u64 << 38,
        b'-' => 1_u64 << 39,
        b' ' => 1_u64 << 40,
        b'@' => 1_u64 << 41,
        b'+' => 1_u64 << 42,
        b'~' => 1_u64 << 43,
        b':' => 1_u64 << 44,
        b',' => 1_u64 << 45,
        b'#' => 1_u64 << 46,
        b'%' => 1_u64 << 47,
        b'=' => 1_u64 << 48,
        b'(' => 1_u64 << 49,
        b')' => 1_u64 << 50,
        b'[' => 1_u64 << 51,
        b']' => 1_u64 << 52,
        b'{' => 1_u64 << 53,
        b'}' => 1_u64 << 54,
        b'$' => 1_u64 << 55,
        b'!' => 1_u64 << 56,
        b'\'' => 1_u64 << 57,
        b'"' => 1_u64 << 58,
        b'\\' => 1_u64 << 59,
        b'&' => 1_u64 << 60,
        b';' => 1_u64 << 61,
        b'^' => 1_u64 << 62,
        _ => 0,
    }
}

const ASCII_BIT_TABLE: [u64; 128] = {
    let mut table = [0; 128];
    let mut rest = table.as_mut_slice();
    let mut byte = 0_u8;
    while let Some((slot, tail)) = rest.split_first_mut() {
        *slot = ascii_byte_bit(byte);
        byte = byte.saturating_add(1);
        rest = tail;
    }
    table
};

/// Computes a conservative 64-bit ASCII character presence bitmask for `text`.
///
/// Any non-ASCII text returns `u64::MAX` (setting [`NON_ASCII_BIT`] and every
/// character bit), so bitmask rejection never drops a non-ASCII haystack that
/// could match via Unicode normalization.
#[must_use]
pub(super) fn text_bitmask(text: &str) -> u64 {
    let mut mask = 0_u64;
    for &byte in text.as_bytes() {
        if let Some(&bit) = ASCII_BIT_TABLE.get(usize::from(byte)) {
            mask |= bit;
        } else {
            return u64::MAX;
        }
    }
    mask
}

/// Computes the required character bitmask for a single parsed [`Atom`].
///
/// For any haystack `h`, `(text_bitmask(h) & atom_required_mask(atom)) != atom_required_mask(atom)`
/// guarantees `atom.score(h)` returns `None`.
#[must_use]
pub(super) fn atom_required_mask(atom: &Atom) -> u64 {
    if atom.negative {
        return 0;
    }
    match atom.needle_text() {
        Utf32Str::Ascii(bytes) => {
            let mut mask = 0_u64;
            for &byte in bytes {
                if let Some(&bit) = ASCII_BIT_TABLE.get(usize::from(byte)) {
                    mask |= bit;
                }
            }
            mask
        }
        // Under nucleo-matcher, a purely ASCII haystack can never match a
        // Unicode needle, while non-ASCII haystacks have `u64::MAX`.
        Utf32Str::Unicode(_) => NON_ASCII_BIT,
    }
}

/// Computes the combined required bitmask for all atoms in `atoms`.
#[must_use]
pub(super) fn atoms_required_mask(atoms: &[Atom]) -> u64 {
    let mut mask = 0_u64;
    for atom in atoms {
        mask |= atom_required_mask(atom);
    }
    mask
}

/// Returns `true` when every haystack matched by `child` is mathematically
/// guaranteed to also match `parent` under `CaseMatching::Smart` and
/// `Normalization::Smart`.
#[must_use]
pub(super) fn atom_subsumes(parent: &Atom, child: &Atom) -> bool {
    if parent == child {
        return true;
    }
    if parent.negative || child.negative {
        return false;
    }
    let (Utf32Str::Ascii(p_bytes), Utf32Str::Ascii(c_bytes)) =
        (parent.needle_text(), child.needle_text())
    else {
        return false;
    };
    let p_ic = !p_bytes.iter().any(u8::is_ascii_uppercase);
    let c_ic = !c_bytes.iter().any(u8::is_ascii_uppercase);
    if !p_ic && c_ic {
        return false;
    }
    match (parent.kind, child.kind) {
        (
            AtomKind::Fuzzy,
            AtomKind::Fuzzy
            | AtomKind::Substring
            | AtomKind::Prefix
            | AtomKind::Postfix
            | AtomKind::Exact,
        ) => ascii_subsequence_match(c_bytes, p_bytes, p_ic),
        (AtomKind::Prefix, AtomKind::Prefix | AtomKind::Exact) if p_ic && c_ic => {
            c_bytes.len() >= p_bytes.len()
                && c_bytes
                    .iter()
                    .zip(p_bytes.iter())
                    .all(|(&c, &p)| c.to_ascii_lowercase() == p)
        }
        (AtomKind::Postfix, AtomKind::Exact) if p_ic && c_ic => {
            c_bytes.len() >= p_bytes.len()
                && c_bytes
                    .iter()
                    .rev()
                    .zip(p_bytes.iter().rev())
                    .all(|(&c, &p)| c.to_ascii_lowercase() == p)
        }
        _ => false,
    }
}

/// Checks whether `needle` occurs as an ASCII subsequence of `haystack`.
///
/// When `ignore_case` is `true`, `needle` must already contain no ASCII
/// uppercase bytes (as ensured by `CaseMatching::Smart`).
#[inline]
fn ascii_subsequence_match(haystack: &[u8], needle: &[u8], ignore_case: bool) -> bool {
    if haystack.len() < needle.len() {
        return false;
    }
    let mut needle_iter = needle.iter().copied();
    let Some(mut target) = needle_iter.next() else {
        return true;
    };
    if ignore_case {
        for &byte in haystack {
            if byte.to_ascii_lowercase() == target {
                let Some(next) = needle_iter.next() else {
                    return true;
                };
                target = next;
            }
        }
    } else {
        for &byte in haystack {
            if byte == target {
                let Some(next) = needle_iter.next() else {
                    return true;
                };
                target = next;
            }
        }
    }
    false
}

/// Reusable matcher for one overlay query.
///
/// ```
/// use zdeck_core::overlay::matcher::OverlayMatcher;
///
/// let mut matcher = OverlayMatcher::new("crg tst");
/// assert!(matcher.score_text("cargo test").is_some());
/// assert!(matcher.score_text("cargo build").is_none());
/// assert_eq!(matcher.match_indices("cargo test"), vec![0, 2, 3, 6, 8, 9]);
/// ```
pub struct OverlayMatcher {
    config: Config,
    pattern: Pattern,
    matcher: Option<Matcher>,
    haystack: Vec<char>,
    indices: Vec<u32>,
}

impl std::fmt::Debug for OverlayMatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayMatcher")
            .field("terms", &self.pattern.atoms.len())
            .finish_non_exhaustive()
    }
}

impl OverlayMatcher {
    /// Prepares a matcher for free-form text such as command lines and theme names.
    #[must_use]
    pub fn new(query: &str) -> Self {
        Self::with_config(query, Config::DEFAULT)
    }

    /// Prepares a matcher tuned for filesystem paths.
    ///
    /// Path separators count as word boundaries, so `sdm` ranks `src/deck/mod.rs` highly.
    #[must_use]
    pub fn for_paths(query: &str) -> Self {
        Self::with_config(query, Config::DEFAULT.match_paths())
    }

    fn with_config(query: &str, config: Config) -> Self {
        Self {
            config,
            pattern: Pattern::parse(query, CaseMatching::Smart, Normalization::Smart),
            matcher: None,
            haystack: Vec::new(),
            indices: Vec::new(),
        }
    }

    /// Reparses `query` while reusing the allocated `nucleo` scratch slab and buffers.
    pub(super) fn reparse(&mut self, query: &str) {
        self.pattern
            .reparse(query, CaseMatching::Smart, Normalization::Smart);
    }

    /// Ensures the inner `nucleo` scratch slab is allocated once before a tight loop.
    pub(super) fn warm(&mut self) {
        let _ = self
            .matcher
            .get_or_insert_with(|| Matcher::new(self.config.clone()));
    }

    /// Returns the parsed atoms of the current query.
    #[must_use]
    pub(super) fn atoms(&self) -> &[Atom] {
        &self.pattern.atoms
    }

    /// Returns `true` when the query has no terms, so every row matches with score `0`.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.pattern.atoms.is_empty()
    }

    /// Scores `text` against every term, or returns `None` when any term fails.
    ///
    /// Higher scores are better. An empty query matches everything with score `0`.
    pub fn score_text(&mut self, text: &str) -> Option<u32> {
        if self.is_empty() {
            return Some(0);
        }
        let is_ascii = text.is_ascii();
        let haystack = load_haystack(&mut self.haystack, text, is_ascii)?;
        let matcher = self
            .matcher
            .get_or_insert_with(|| Matcher::new(self.config.clone()));
        score_parts(&self.pattern.atoms, haystack, matcher)
            .map(|(prefix, last)| prefix.saturating_add(last))
    }

    /// Scores a single `atom` against `text` using the caller-known ASCII flag.
    pub(super) fn score_atom_with_ascii_hint(
        &mut self,
        atom: &Atom,
        text: &str,
        is_ascii: bool,
    ) -> Option<u16> {
        let haystack = load_haystack(&mut self.haystack, text, is_ascii)?;
        let matcher = self
            .matcher
            .get_or_insert_with(|| Matcher::new(self.config.clone()));
        atom.score(haystack, matcher)
    }

    /// Scores a non-empty slice of `atoms` against `text`, returning
    /// `(prefix_score, last_score)` where `prefix_score` is the sum of
    /// `atoms[..atoms.len() - 1]` and `last_score` is the score of the last atom.
    pub(super) fn score_atoms_split(
        &mut self,
        atoms: &[Atom],
        text: &str,
        is_ascii: bool,
    ) -> Option<(u32, u32)> {
        let haystack = load_haystack(&mut self.haystack, text, is_ascii)?;
        let matcher = self
            .matcher
            .get_or_insert_with(|| Matcher::new(self.config.clone()));

        score_parts(atoms, haystack, matcher)
    }

    /// Returns the sorted, deduplicated `char` indices of `text` matched by the query.
    ///
    /// Every index is below `text.chars().count()`. Returns an empty list when
    /// the query is empty or does not match.
    pub fn match_indices(&mut self, text: &str) -> Vec<usize> {
        if self.is_empty() {
            return Vec::new();
        }
        let is_ascii = text.is_ascii();
        let Some(haystack) = load_haystack(&mut self.haystack, text, is_ascii) else {
            return Vec::new();
        };
        let len = haystack.len();
        self.indices.clear();
        let matcher = self
            .matcher
            .get_or_insert_with(|| Matcher::new(self.config.clone()));
        if self
            .pattern
            .indices(haystack, matcher, &mut self.indices)
            .is_none()
        {
            return Vec::new();
        }
        let mut indices: Vec<usize> = self
            .indices
            .iter()
            .filter_map(|index| usize::try_from(*index).ok())
            .filter(|index| *index < len)
            .collect();
        indices.sort_unstable();
        indices.dedup();
        indices
    }
}

/// Keep the final term separate so the picker can reuse the prefix score.
fn score_parts(
    atoms: &[Atom],
    haystack: Utf32Str<'_>,
    matcher: &mut Matcher,
) -> Option<(u32, u32)> {
    let (last, prefix) = atoms.split_last()?;
    if let Utf32Str::Ascii(bytes) = haystack
        && atoms.len() >= 2
    {
        // Check all positive fuzzy terms before scoring any of them
        // so we avoid running Smith-Waterman DP on paths that another term rejects.
        for atom in atoms {
            if !atom.negative && atom.kind == AtomKind::Fuzzy {
                match atom.needle_text() {
                    Utf32Str::Ascii(needle) => {
                        let ignore_case = !needle.iter().any(u8::is_ascii_uppercase);
                        if !ascii_subsequence_match(bytes, needle, ignore_case) {
                            return None;
                        }
                    }
                    Utf32Str::Unicode(_) => return None,
                }
            }
        }

        // Test exclusions and literal terms before expensive fuzzy matches.
        let fuzzy = |atom: &Atom| !atom.negative && atom.kind == AtomKind::Fuzzy;
        let mut total = 0_u32;
        let mut last_score = 0_u32;
        for pass in [false, true] {
            for atom in prefix {
                if fuzzy(atom) == pass {
                    total = total.saturating_add(u32::from(atom.score(haystack, matcher)?));
                }
            }
            if fuzzy(last) == pass {
                last_score = u32::from(last.score(haystack, matcher)?);
            }
        }
        return Some((total, last_score));
    }
    let mut total = 0_u32;
    for atom in prefix {
        total = total.saturating_add(u32::from(atom.score(haystack, matcher)?));
    }
    Some((total, u32::from(last.score(haystack, matcher)?)))
}

/// Builds a `char`-indexed haystack for `text`, reusing `buf` for non-ASCII input.
///
/// Returns `None` for text longer than `u32::MAX` characters, which `nucleo`
/// cannot index.
fn load_haystack<'a>(
    buf: &'a mut Vec<char>,
    text: &'a str,
    is_ascii: bool,
) -> Option<Utf32Str<'a>> {
    let haystack = if is_ascii {
        Utf32Str::Ascii(text.as_bytes())
    } else {
        buf.clear();
        buf.extend(text.chars());
        Utf32Str::Unicode(buf)
    };
    u32::try_from(haystack.len()).ok().map(|_| haystack)
}
