//! Up-key history recall state backing [`UpKeyMode::Search`](crate::UpKeyMode).
//!
//! Recall keeps the selected command in the live editor, so `Enter` submits
//! exactly what is visible (invariant I1). Provider replies only enrich row
//! metadata and append older rows below the selection; they never change the
//! selected command or the editor text (invariant I14).
//!
//! Ranking keeps `Up Up Enter` muscle memory:
//!
//! - With an empty seed, matches are newest first.
//! - Otherwise entries containing every whitespace-separated seed term
//!   (case-insensitive) come first, newest first, followed by fuzzy-only
//!   matches ordered by `nucleo` score, ties newest first.

mod abbr;

use std::collections::{HashMap, HashSet};

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::proto::{Generation, HistoryEntry, OverlayRowView, RecallView, RowMeta};

pub use abbr::abbr_expansion;

/// Pure state for an open Up-key recall list.
///
/// ```
/// use zdeck_core::recall::RecallState;
/// use zdeck_core::{Generation, HistoryEntry};
///
/// let entry = |command: &str| HistoryEntry {
///     command: command.into(),
///     cwd: None,
///     exit_code: None,
///     duration_ms: None,
///     age_secs: None,
/// };
/// // Local history is passed oldest first.
/// let local = [entry("ls"), entry("git status"), entry("pwd")];
/// let mut recall = RecallState::new("", 0, Generation(1), &local);
/// assert_eq!(recall.select_older(), Some("pwd"));
/// assert_eq!(recall.select_older(), Some("git status"));
/// assert_eq!(recall.select_newer(), Some("pwd"));
/// assert_eq!(recall.select_newer(), None);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecallState {
    /// Editor buffer before recall opened.
    draft: String,
    /// Editor cursor byte offset before recall opened.
    draft_cursor: usize,
    /// Filter text recall started from (the draft).
    seed: String,
    /// Generation recall opened under; its provider reply carries it.
    open_generation: Generation,
    /// Deduplicated entries, newest first, with remote additions appended.
    items: Vec<HistoryEntry>,
    /// Indices into `items` in display order.
    matched: Vec<usize>,
    /// Position of the selected match in `matched` (`0` = best match).
    selected: usize,
    /// Whether the selected match is loaded into the editor.
    engaged: bool,
    /// Whether the provider enrichment reply is still pending.
    loading: bool,
}

impl RecallState {
    /// Starts recall from the editor `draft` and `draft_cursor`, seeded with
    /// `local` history entries ordered oldest first (as
    /// [`LocalHistory::records`](crate::session::LocalHistory::records)
    /// returns them).
    ///
    /// The state starts loading (awaiting a provider reply) and with no
    /// match selected; call [`select_older`](Self::select_older) to select
    /// the best match.
    #[must_use]
    pub fn new(
        draft: impl Into<String>,
        draft_cursor: usize,
        open_generation: Generation,
        local: &[HistoryEntry],
    ) -> Self {
        let draft = draft.into();
        let mut items: Vec<HistoryEntry> = Vec::with_capacity(local.len());
        let mut index: HashMap<&str, usize> = HashMap::with_capacity(local.len());
        for entry in local.iter().rev() {
            if entry.command.trim().is_empty() {
                continue;
            }
            if let Some(existing) = index.get(entry.command.as_str()).copied() {
                if let Some(item) = items.get_mut(existing) {
                    enrich(item, entry);
                }
                continue;
            }
            index.insert(entry.command.as_str(), items.len());
            items.push(entry.clone());
        }
        let matched = rank(&items, &draft);
        Self {
            seed: draft.clone(),
            draft,
            draft_cursor,
            open_generation,
            items,
            matched,
            selected: 0,
            engaged: false,
            loading: true,
        }
    }

    /// Returns the editor buffer recall started from.
    #[must_use]
    pub fn draft(&self) -> &str {
        &self.draft
    }

    /// Returns the editor cursor byte offset recall started from.
    #[must_use]
    pub const fn draft_cursor(&self) -> usize {
        self.draft_cursor
    }

    /// Returns the buffer text recall started from, used as the filter.
    #[must_use]
    pub fn seed(&self) -> &str {
        &self.seed
    }

    /// Returns the generation recall opened under.
    #[must_use]
    pub const fn open_generation(&self) -> Generation {
        self.open_generation
    }

    /// Returns the selected position across all matches (`0` = best match).
    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }

    /// Returns whether a match is selected and loaded into the editor.
    #[must_use]
    pub const fn is_engaged(&self) -> bool {
        self.engaged
    }

    /// Returns whether the provider enrichment reply is still pending.
    #[must_use]
    pub const fn is_loading(&self) -> bool {
        self.loading
    }

    /// Returns the number of matching entries.
    #[must_use]
    pub const fn total_count(&self) -> usize {
        self.matched.len()
    }

    /// Returns all known entries (deduplicated, local newest first, then
    /// provider additions).
    #[must_use]
    pub fn items(&self) -> &[HistoryEntry] {
        &self.items
    }

    /// Returns the matching commands in display order.
    pub fn matches(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.matched
            .iter()
            .filter_map(|index| self.items.get(*index))
    }

    /// Returns the selected entry while a match is engaged.
    #[must_use]
    pub fn selected_entry(&self) -> Option<&HistoryEntry> {
        if !self.engaged {
            return None;
        }
        self.matched
            .get(self.selected)
            .and_then(|index| self.items.get(*index))
    }

    /// Returns the selected command while a match is engaged.
    #[must_use]
    pub fn selected_command(&self) -> Option<&str> {
        self.selected_entry().map(|entry| entry.command.as_str())
    }

    /// Selects the next older match (or the best match when none is
    /// selected yet) and returns its command.
    ///
    /// Returns `None` without changing anything at the oldest match or when
    /// nothing matches.
    pub fn select_older(&mut self) -> Option<&str> {
        if self.engaged {
            let next = self.selected.checked_add(1)?;
            if next >= self.matched.len() {
                return None;
            }
            self.selected = next;
        } else {
            if self.matched.is_empty() {
                return None;
            }
            self.selected = 0;
            self.engaged = true;
        }
        self.selected_command()
    }

    /// Selects the next newer match and returns its command.
    ///
    /// Returns `None` without changing anything at the best match or when no
    /// match is selected; the caller then restores the draft and closes.
    pub fn select_newer(&mut self) -> Option<&str> {
        if !self.engaged {
            return None;
        }
        self.selected = self.selected.checked_sub(1)?;
        self.selected_command()
    }

    /// Marks the provider reply as finished without new entries, for
    /// example after a provider error.
    pub const fn finish_loading(&mut self) {
        self.loading = false;
    }

    /// Merges a late provider reply without changing the selection.
    ///
    /// Known commands gain missing metadata (`cwd`, exit status, duration,
    /// age). New commands are appended to the list and ranked below the
    /// selected entry, which keeps its position and command (invariant I14).
    pub fn merge_remote(&mut self, entries: Vec<HistoryEntry>) {
        self.loading = false;
        let mut index: HashMap<String, usize> = self
            .items
            .iter()
            .enumerate()
            .map(|(position, item)| (item.command.clone(), position))
            .collect();
        let mut appended = false;
        for entry in entries {
            if entry.command.trim().is_empty() {
                continue;
            }
            if let Some(item) = index
                .get(entry.command.as_str())
                .and_then(|position| self.items.get_mut(*position))
            {
                enrich(item, &entry);
                continue;
            }
            index.insert(entry.command.clone(), self.items.len());
            self.items.push(entry);
            appended = true;
        }
        if !appended {
            return;
        }
        let ranked = rank(&self.items, &self.seed);
        if !self.engaged {
            self.matched = ranked;
            return;
        }
        let keep = self.selected.saturating_add(1).min(self.matched.len());
        self.matched.truncate(keep);
        let pinned: HashSet<usize> = self.matched.iter().copied().collect();
        self.matched
            .extend(ranked.into_iter().filter(|index| !pinned.contains(index)));
    }

    /// Builds the render model for at most `max_visible` rows.
    ///
    /// The selected entry is pinned at row 0, right below the live prompt,
    /// with older matches beneath it. Before a match is engaged the rows
    /// start at the best match and none is marked selected.
    #[must_use]
    pub fn to_view(&self, max_visible: usize) -> RecallView {
        let start = if self.engaged { self.selected } else { 0 };
        let mut highlighter = Highlighter::new(&self.seed);
        let rows = self
            .matched
            .iter()
            .skip(start)
            .take(max_visible)
            .filter_map(|index| self.items.get(*index))
            .enumerate()
            .map(|(row, entry)| OverlayRowView {
                primary: entry.command.clone(),
                secondary: None,
                selected: self.engaged && row == 0,
                match_indices: highlighter.indices(&entry.command),
                meta: RowMeta {
                    exit_code: entry.exit_code,
                    duration_ms: entry.duration_ms,
                    cwd: entry.cwd.clone(),
                    age_secs: entry.age_secs,
                    label: None,
                },
                marked: false,
                is_dir: false,
            })
            .collect();
        RecallView {
            seed: self.seed.clone(),
            rows,
            selected: self.selected,
            total_count: self.matched.len(),
            loading: self.loading,
        }
    }
}

/// Fills metadata fields of `item` that are still unknown from `source`.
fn enrich(item: &mut HistoryEntry, source: &HistoryEntry) {
    if item.cwd.is_none() {
        item.cwd.clone_from(&source.cwd);
    }
    if item.exit_code.is_none() {
        item.exit_code = source.exit_code;
    }
    if item.duration_ms.is_none() {
        item.duration_ms = source.duration_ms;
    }
    if item.age_secs.is_none() {
        item.age_secs = source.age_secs;
    }
}

/// Splits a seed into lowercase whitespace-separated terms.
fn terms(seed: &str) -> Vec<String> {
    seed.split_whitespace().map(str::to_lowercase).collect()
}

/// Whether every term occurs in `text`, ignoring case.
fn contains_all(terms: &[String], text: &str) -> bool {
    let haystack = text.to_lowercase();
    terms.iter().all(|term| haystack.contains(term.as_str()))
}

/// Builds the fuzzy pattern for a seed.
fn fuzzy_pattern(seed: &str) -> Pattern {
    Pattern::new(
        seed,
        CaseMatching::Ignore,
        Normalization::Smart,
        AtomKind::Fuzzy,
    )
}

/// Ranks `items` (newest first) against `seed`, returning indices in
/// display order.
fn rank(items: &[HistoryEntry], seed: &str) -> Vec<usize> {
    let terms = terms(seed);
    if terms.is_empty() {
        return (0..items.len()).collect();
    }
    let pattern = fuzzy_pattern(seed);
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();
    let mut ranked = Vec::new();
    let mut fuzzy: Vec<(u32, usize)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if contains_all(&terms, &item.command) {
            ranked.push(index);
        } else if u32::try_from(item.command.len()).is_ok()
            && let Some(score) = pattern.score(Utf32Str::new(&item.command, &mut buf), &mut matcher)
        {
            fuzzy.push((score, index));
        }
    }
    fuzzy.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    ranked.extend(fuzzy.into_iter().map(|(_, index)| index));
    ranked
}

/// Computes match indices for visible rows, creating the fuzzy matcher only
/// when a row needs it.
struct Highlighter {
    seed: String,
    terms: Vec<Vec<char>>,
    fuzzy: Option<(Pattern, Matcher)>,
}

impl Highlighter {
    fn new(seed: &str) -> Self {
        Self {
            seed: seed.to_owned(),
            terms: terms(seed)
                .into_iter()
                .map(|term| term.chars().collect())
                .collect(),
            fuzzy: None,
        }
    }

    /// Returns sorted, unique `char` indices of `text` matched by the seed.
    fn indices(&mut self, text: &str) -> Vec<usize> {
        if self.terms.is_empty() {
            return Vec::new();
        }
        substring_indices(&self.terms, text).unwrap_or_else(|| self.fuzzy_indices(text))
    }

    fn fuzzy_indices(&mut self, text: &str) -> Vec<usize> {
        if u32::try_from(text.len()).is_err() {
            return Vec::new();
        }
        let seed = &self.seed;
        let (pattern, matcher) = self
            .fuzzy
            .get_or_insert_with(|| (fuzzy_pattern(seed), Matcher::new(Config::DEFAULT)));
        let mut buf = Vec::new();
        let mut raw = Vec::new();
        if pattern
            .indices(Utf32Str::new(text, &mut buf), matcher, &mut raw)
            .is_none()
        {
            return Vec::new();
        }
        let mut indices: Vec<usize> = raw
            .into_iter()
            .filter_map(|index| usize::try_from(index).ok())
            .collect();
        indices.sort_unstable();
        indices.dedup();
        indices
    }
}

/// Returns the `char` indices of the first case-insensitive occurrence of
/// every term in `text`, or `None` when some term does not occur.
fn substring_indices(terms: &[Vec<char>], text: &str) -> Option<Vec<usize>> {
    let mut folded: Vec<char> = Vec::with_capacity(text.len());
    let mut origin: Vec<usize> = Vec::with_capacity(text.len());
    for (position, ch) in text.chars().enumerate() {
        for lower in ch.to_lowercase() {
            folded.push(lower);
            origin.push(position);
        }
    }
    let mut indices = Vec::new();
    for term in terms {
        if term.is_empty() {
            continue;
        }
        let start = folded
            .windows(term.len())
            .position(|window| window == term.as_slice())?;
        let end = start.saturating_add(term.len());
        indices.extend(origin.get(start..end)?.iter().copied());
    }
    indices.sort_unstable();
    indices.dedup();
    Some(indices)
}
