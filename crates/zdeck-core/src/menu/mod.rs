//! Completion menu selection, scrolling, identity preservation, and ghost state.
//!
//! [`MenuState`] owns the ranked candidate list shown in the completion popup.
//! A speculative popup opens without a selection so `Enter` still submits;
//! the selection only exists after the user navigates or `Tab` selects.
//! Async provider replies and local refiltering replace the list while the
//! highlighted row follows its candidate identity `(value, kind)`, so late or
//! reordered results never move the highlight onto a different candidate.
//!
//! Candidates are stably grouped by `tag` whenever the list is replaced: groups
//! appear in the order of their highest-ranked candidate and keep rank order
//! inside, so each group header prints once instead of between every row.
//!
//! [`GhostState`] holds the inline autosuggestion and keeps it on screen while
//! the user types characters that still match it, avoiding flicker between
//! keystrokes and async history replies.

use crate::complete::{self, RankedCandidate};
use crate::proto::{CandidateKind, CursorPositionKind, MenuRowView, MenuView};

/// Pure completion menu state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MenuState {
    open: bool,
    items: Vec<RankedCandidate>,
    selected: Option<usize>,
    scroll_offset: usize,
}

impl MenuState {
    /// Creates a closed empty menu.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether the menu is currently open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Returns the currently selected index, if any.
    #[must_use]
    pub const fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Returns all ranked items currently stored in the menu.
    #[must_use]
    pub fn items(&self) -> &[RankedCandidate] {
        &self.items
    }

    /// Returns the scroll offset into `items`.
    #[must_use]
    pub const fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    /// Dismisses the menu and clears selection.
    pub const fn close(&mut self) {
        self.open = false;
        self.selected = None;
        self.scroll_offset = 0;
    }

    /// Opens the menu with `items`, scrolled to the top.
    ///
    /// A speculative popup passes `select_first: false` so nothing is
    /// highlighted and `Enter` keeps submitting the line. An empty list
    /// leaves the menu closed.
    ///
    /// ```
    /// use zdeck_core::menu::MenuState;
    ///
    /// let mut menu = MenuState::new();
    /// menu.open_with(Vec::new(), true);
    /// assert!(!menu.is_open());
    /// ```
    pub fn open_with(&mut self, items: Vec<RankedCandidate>, select_first: bool) {
        self.items = group_by_tag(items);
        self.scroll_offset = 0;
        if self.items.is_empty() {
            self.close();
            return;
        }
        self.open = true;
        self.selected = select_first.then_some(0);
    }

    /// Replaces the candidate list, keeping the highlighted candidate by identity.
    ///
    /// The selection follows the previously selected `(value, kind)` to its
    /// new index. When that candidate is gone the selection is cleared rather
    /// than moved onto a different candidate, so `Enter` never accepts
    /// something the user did not highlight. The scroll window is adjusted to
    /// keep the selection visible. An empty list closes the menu; otherwise
    /// the open flag is unchanged.
    pub fn update_candidates(&mut self, items: Vec<RankedCandidate>, max_visible: usize) {
        let identity = self.selected_candidate().map(identity_of);
        let identity = identity.map(|(value, kind)| (value.to_owned(), kind));
        self.items = group_by_tag(items);
        if self.items.is_empty() {
            self.close();
            return;
        }
        self.selected = identity.and_then(|(value, kind)| {
            self.items
                .iter()
                .position(|item| identity_of(item) == (value.as_str(), kind))
        });
        self.ensure_visible(max_visible);
    }

    /// Instantly refilters the current list for `new_query` without new provider data.
    ///
    /// Uses [`complete::refilter`] and then behaves like
    /// [`update_candidates`](Self::update_candidates), so the selection
    /// survives when its candidate still matches.
    pub fn refilter(&mut self, new_query: &str, position: &CursorPositionKind, max_visible: usize) {
        let items = complete::refilter(&self.items, new_query, position);
        self.update_candidates(items, max_visible);
    }

    /// Moves the selection down one row, wrapping from the last row to the first.
    ///
    /// With no selection the first row is selected.
    pub fn select_next(&mut self, max_visible: usize) {
        let Some(last) = self.last_index() else {
            return;
        };
        self.selected = Some(match self.selected {
            Some(index) if index < last => index.saturating_add(1),
            _ => 0,
        });
        self.ensure_visible(max_visible);
    }

    /// Moves the selection up one row, wrapping from the first row to the last.
    ///
    /// With no selection the last row is selected.
    pub fn select_prev(&mut self, max_visible: usize) {
        let Some(last) = self.last_index() else {
            return;
        };
        self.selected = Some(match self.selected {
            Some(index) if index > 0 && index <= last => index.saturating_sub(1),
            _ => last,
        });
        self.ensure_visible(max_visible);
    }

    /// Moves the selection down one page, stopping at the last row.
    ///
    /// With no selection the last row of the first page is selected.
    pub fn page_down(&mut self, max_visible: usize) {
        let Some(last) = self.last_index() else {
            return;
        };
        let page = max_visible.max(1);
        let target = self.selected.map_or_else(
            || page.saturating_sub(1),
            |index| index.saturating_add(page),
        );
        self.selected = Some(target.min(last));
        self.ensure_visible(max_visible);
    }

    /// Moves the selection up one page, stopping at the first row.
    ///
    /// With no selection the first row is selected.
    pub fn page_up(&mut self, max_visible: usize) {
        let Some(last) = self.last_index() else {
            return;
        };
        let page = max_visible.max(1);
        let target = self
            .selected
            .map_or(0, |index| index.min(last).saturating_sub(page));
        self.selected = Some(target);
        self.ensure_visible(max_visible);
    }

    /// Returns the highlighted candidate, if any.
    #[must_use]
    pub fn selected_candidate(&self) -> Option<&RankedCandidate> {
        self.selected.and_then(|index| self.items.get(index))
    }

    /// Builds the render-ready window of at most `max_visible` rows.
    ///
    /// A row carries its group header when it starts a new group, and the
    /// first visible row always repeats its group so a scrolled window keeps
    /// its context.
    #[must_use]
    pub fn to_view(&self, max_visible: usize) -> MenuView {
        let mut previous_tag = None;
        let rows = self
            .items
            .iter()
            .enumerate()
            .skip(self.scroll_offset)
            .take(max_visible)
            .map(|(index, item)| {
                let tag = item.candidate.tag.as_deref();
                let group = if tag.is_some() && previous_tag != Some(tag) {
                    tag.map(str::to_owned)
                } else {
                    None
                };
                previous_tag = Some(tag);
                MenuRowView {
                    display: item.candidate.display.clone(),
                    description: item.candidate.description.clone(),
                    group,
                    kind: item.candidate.kind,
                    match_indices: item.match_indices.clone(),
                    selected: self.selected == Some(index),
                }
            })
            .collect();
        MenuView {
            rows,
            selected: self.selected,
            total_count: self.items.len(),
            scroll_offset: self.scroll_offset,
        }
    }

    /// Index of the last item, or `None` when the list is empty.
    const fn last_index(&self) -> Option<usize> {
        self.items.len().checked_sub(1)
    }

    /// Scrolls so the selection is inside the window and the window stays in bounds.
    fn ensure_visible(&mut self, max_visible: usize) {
        if let Some(selected) = self.selected {
            if selected < self.scroll_offset {
                self.scroll_offset = selected;
            } else if max_visible > 0 && selected >= self.scroll_offset.saturating_add(max_visible)
            {
                self.scroll_offset = selected.saturating_add(1).saturating_sub(max_visible);
            }
        }
        let max_offset = self.items.len().saturating_sub(max_visible.max(1));
        self.scroll_offset = self.scroll_offset.min(max_offset);
    }
}

/// Stably groups ranked candidates by `tag` within exact, prefix and other
/// match tiers.
///
/// Exact matches come first, then rows that start with the query, then
/// everything else (acronyms such as `gs` for `git-shell`, and fuzzy hits).
/// Unfiltered rows count as prefix matches. Tiering keeps a weak hit in an
/// early group from pushing a strong match off the first page: an exact
/// `/usr/bin/gs` no longer drags `git-shell` ahead of your `gsfunc` function.
/// Within each tier, groups are ordered by where their first candidate
/// appears, and candidates keep rank order inside each group.
///
/// ```
/// use zdeck_core::complete::RankedCandidate;
/// use zdeck_core::menu::group_by_tag;
/// use zdeck_core::{Candidate, CandidateKind, SourceId, Suffix};
///
/// let item = |value: &str, tag: &str| RankedCandidate {
///     candidate: Candidate {
///         value: value.into(),
///         display: value.into(),
///         description: None,
///         tag: Some(tag.into()),
///         kind: CandidateKind::Subcommand,
///         source: SourceId::Carapace,
///         weight: None,
///         suffix: Suffix::Space,
///     },
///     match_indices: Vec::new(),
/// };
/// let grouped = group_by_tag(vec![item("main", "branch"), item("v1", "tag"), item("dev", "branch")]);
/// let values: Vec<_> = grouped.iter().map(|r| r.candidate.value.as_str()).collect();
/// assert_eq!(values, ["main", "dev", "v1"]);
/// ```
#[must_use]
pub fn group_by_tag(items: Vec<RankedCandidate>) -> Vec<RankedCandidate> {
    let mut exact: Vec<(Option<String>, Vec<RankedCandidate>)> = Vec::new();
    let mut prefix: Vec<(Option<String>, Vec<RankedCandidate>)> = Vec::new();
    let mut other: Vec<(Option<String>, Vec<RankedCandidate>)> = Vec::new();
    for item in items {
        let groups = match match_tier(&item) {
            MatchTier::Exact => &mut exact,
            MatchTier::Prefix => &mut prefix,
            MatchTier::Other => &mut other,
        };
        let tag = item.candidate.tag.as_deref();
        if let Some((_, members)) = groups.iter_mut().find(|(group, _)| group.as_deref() == tag) {
            members.push(item);
        } else {
            groups.push((item.candidate.tag.clone(), vec![item]));
        }
    }
    exact
        .into_iter()
        .chain(prefix)
        .chain(other)
        .flat_map(|(_, members)| members)
        .collect()
}

/// Display tier of a ranked row, in the order [`group_by_tag`] lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchTier {
    Exact,
    Prefix,
    Other,
}

/// Classifies a row by its match indices.
///
/// A prefix match covers the characters `0..n` without gaps. It is exact when
/// those are all the characters of the shown text.
fn match_tier(item: &RankedCandidate) -> MatchTier {
    let indices = &item.match_indices;
    if indices.is_empty() {
        return MatchTier::Prefix;
    }
    if !indices
        .iter()
        .enumerate()
        .all(|(position, &index)| position == index)
    {
        return MatchTier::Other;
    }
    let shown = if item.candidate.display.is_empty() {
        &item.candidate.value
    } else {
        &item.candidate.display
    };
    if shown.chars().nth(indices.len()).is_none() {
        MatchTier::Exact
    } else {
        MatchTier::Prefix
    }
}

/// Candidate identity used to track the selection across list updates.
///
/// Kinds that merge into one row share an identity, so the highlight stays put
/// when a late reply turns a plain `Value` into a `Package`.
const fn identity_of(item: &RankedCandidate) -> (&str, CandidateKind) {
    (
        item.candidate.value.as_str(),
        complete::dedup_kind(item.candidate.kind),
    )
}

/// Inline ghost-text (autosuggestion) state.
///
/// The stored suggestion is the full command line. It is shown only while it
/// strictly extends the buffer, and it survives keystrokes that keep matching
/// it so the ghost text does not flicker while a fresh suggestion is fetched.
///
/// ```
/// use zdeck_core::menu::GhostState;
///
/// let mut ghost = GhostState::new();
/// ghost.set_suggestion("git", Some("git status".into()));
/// ghost.update_for_buffer("git s");
/// assert_eq!(ghost.suffix_for("git s"), Some("tatus"));
/// ghost.update_for_buffer("git x");
/// assert_eq!(ghost.suffix_for("git x"), None);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GhostState {
    suggestion: Option<String>,
}

impl GhostState {
    /// Creates an empty ghost state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the full stored suggestion, if any.
    #[must_use]
    pub fn suggestion(&self) -> Option<&str> {
        self.suggestion.as_deref()
    }

    /// Clears the suggestion.
    pub fn clear(&mut self) {
        self.suggestion = None;
    }

    /// Keeps the current suggestion if it still strictly extends `buffer`, clears it otherwise.
    ///
    /// An empty buffer always clears the ghost.
    pub fn update_for_buffer(&mut self, buffer: &str) {
        if !extends(self.suggestion.as_deref(), buffer) {
            self.suggestion = None;
        }
    }

    /// Stores `suggestion` for `buffer`, or clears it when it does not strictly extend `buffer`.
    ///
    /// Passing `None` clears the ghost. A suggestion computed for an older
    /// buffer that no longer matches is discarded.
    pub fn set_suggestion(&mut self, buffer: &str, suggestion: Option<String>) {
        self.suggestion = suggestion.filter(|text| extends(Some(text), buffer));
    }

    /// Returns the ghost text to render after `buffer`, if the suggestion extends it.
    #[must_use]
    pub fn suffix_for<'a>(&'a self, buffer: &str) -> Option<&'a str> {
        if buffer.is_empty() {
            return None;
        }
        self.suggestion
            .as_deref()?
            .strip_prefix(buffer)
            .filter(|suffix| !suffix.is_empty())
    }

    /// Returns the next word of the ghost suffix after `buffer`.
    ///
    /// The word includes leading whitespace and runs to the next whitespace,
    /// or through the next `/` so paths are accepted one segment at a time.
    #[must_use]
    pub fn next_word_for<'a>(&'a self, buffer: &str) -> Option<&'a str> {
        let suffix = self.suffix_for(buffer)?;
        let word_start = suffix
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map_or(suffix.len(), |(index, _)| index);
        let rest = suffix.get(word_start..)?;
        let word_len = rest
            .char_indices()
            .find_map(|(index, ch)| {
                if ch.is_whitespace() {
                    Some(index)
                } else if ch == '/' {
                    Some(index.saturating_add(ch.len_utf8()))
                } else {
                    None
                }
            })
            .unwrap_or(rest.len());
        suffix.get(..word_start.saturating_add(word_len))
    }
}

/// Whether `suggestion` strictly extends a non-empty `buffer`.
fn extends(suggestion: Option<&str>, buffer: &str) -> bool {
    !buffer.is_empty()
        && suggestion.is_some_and(|text| text.len() > buffer.len() && text.starts_with(buffer))
}
