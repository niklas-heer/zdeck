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

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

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
    pattern: Pattern,
    matcher: Matcher,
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
            pattern: Pattern::parse(query, CaseMatching::Smart, Normalization::Smart),
            matcher: Matcher::new(config),
            haystack: Vec::new(),
            indices: Vec::new(),
        }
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
        let haystack = load_haystack(&mut self.haystack, text)?;
        self.pattern.score(haystack, &mut self.matcher)
    }

    /// Returns the sorted, deduplicated `char` indices of `text` matched by the query.
    ///
    /// Every index is below `text.chars().count()`. Returns an empty list when
    /// the query is empty or does not match.
    pub fn match_indices(&mut self, text: &str) -> Vec<usize> {
        if self.is_empty() {
            return Vec::new();
        }
        let Some(haystack) = load_haystack(&mut self.haystack, text) else {
            return Vec::new();
        };
        let len = haystack.len();
        self.indices.clear();
        if self
            .pattern
            .indices(haystack, &mut self.matcher, &mut self.indices)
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

/// Builds a `char`-indexed haystack for `text`, reusing `buf` for non-ASCII input.
///
/// Returns `None` for text longer than `u32::MAX` characters, which `nucleo`
/// cannot index.
fn load_haystack<'a>(buf: &'a mut Vec<char>, text: &'a str) -> Option<Utf32Str<'a>> {
    let haystack = if text.is_ascii() {
        Utf32Str::Ascii(text.as_bytes())
    } else {
        buf.clear();
        buf.extend(text.chars());
        Utf32Str::Unicode(buf)
    };
    u32::try_from(haystack.len()).ok().map(|_| haystack)
}
