//! Interactive overlay state for Atuin history (`Ctrl-R`) and Zoxide directory jump (`Alt-C`).
//!
//! Provider entries are stored exactly as received. Every query edit re-runs a local,
//! case-insensitive term filter so the list reacts before any asynchronous provider reply.
//! Selection and the scroll window are expressed in visible-row indices, so navigation
//! never touches the raw entries.

mod filter;
pub mod matcher;
mod shell;
mod view;

use crate::proto::{DirectoryEntry, HistoryEntry, OverlayKind};

pub use shell::quote_word;

/// Result of accepting the highlighted overlay row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayAccept {
    /// Replace the editor buffer with this text without submitting it.
    ReplaceBuffer(String),
    /// Submit this command line to the persistent Zsh session.
    SubmitCommand(String),
}

/// Pure state for an active interactive search overlay.
///
/// `selected` and `scroll_offset` index into the visible rows, not the raw entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayState {
    kind: OverlayKind,
    query: String,
    history: Vec<HistoryEntry>,
    directories: Vec<DirectoryEntry>,
    /// Indices into the raw entry list for `kind`, in provider order.
    visible: Vec<usize>,
    selected: usize,
    scroll_offset: usize,
    /// Status shown instead of rows when nothing matches, e.g. `"atuin not installed"`.
    empty_hint: Option<String>,
}

impl OverlayState {
    /// Creates an empty overlay of the given kind.
    #[must_use]
    pub const fn new(kind: OverlayKind) -> Self {
        Self {
            kind,
            query: String::new(),
            history: Vec::new(),
            directories: Vec::new(),
            visible: Vec::new(),
            selected: 0,
            scroll_offset: 0,
            empty_hint: None,
        }
    }

    /// Returns the overlay kind.
    #[must_use]
    pub const fn kind(&self) -> OverlayKind {
        self.kind
    }

    /// Returns the current search query.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Returns the index of the selected row within the visible rows.
    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }

    /// Returns the first visible row index shown in the scroll window.
    #[must_use]
    pub const fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    /// Returns the number of rows that match the current query.
    #[must_use]
    pub const fn visible_count(&self) -> usize {
        self.visible.len()
    }

    /// Returns raw indices of matching rows, in provider order.
    #[must_use]
    pub fn visible_indices(&self) -> &[usize] {
        &self.visible
    }

    /// Returns the hint shown when no row matches, if one is set.
    #[must_use]
    pub fn empty_hint(&self) -> Option<&str> {
        self.empty_hint.as_deref()
    }

    /// Sets or clears the hint shown when no row matches.
    ///
    /// Use it to explain an empty list, for example a missing provider or a
    /// provider error. An empty string clears the hint.
    ///
    /// ```
    /// use zdeck_core::OverlayKind;
    /// use zdeck_core::overlay::OverlayState;
    ///
    /// let mut overlay = OverlayState::new(OverlayKind::History);
    /// overlay.set_empty_hint(Some("atuin not installed".into()));
    /// assert_eq!(overlay.to_view(5).empty_hint.as_deref(), Some("atuin not installed"));
    /// ```
    pub fn set_empty_hint(&mut self, hint: Option<String>) {
        self.empty_hint = hint.filter(|text| !text.is_empty());
    }

    /// Returns all history entries received from the provider.
    #[must_use]
    pub fn history_entries(&self) -> &[HistoryEntry] {
        &self.history
    }

    /// Returns all directory entries received from the provider.
    #[must_use]
    pub fn directory_entries(&self) -> &[DirectoryEntry] {
        &self.directories
    }

    /// Appends a character to the query and refilters.
    pub fn insert_char(&mut self, ch: char) {
        self.query.push(ch);
        self.on_query_changed();
    }

    /// Appends text to the query and refilters. Empty input is a no-op.
    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.query.push_str(s);
        self.on_query_changed();
    }

    /// Removes the last query character. Returns `false` when the query was already empty.
    pub fn backspace(&mut self) -> bool {
        if self.query.pop().is_some() {
            self.on_query_changed();
            true
        } else {
            false
        }
    }

    /// Clears the query. Returns `false` when the query was already empty.
    pub fn clear_query(&mut self) -> bool {
        if self.query.is_empty() {
            return false;
        }
        self.query.clear();
        self.on_query_changed();
        true
    }

    /// Replaces the history entries and refilters, keeping the selection in range.
    pub fn set_history(&mut self, entries: Vec<HistoryEntry>) {
        self.history = entries;
        self.refresh();
    }

    /// Replaces the directory entries and refilters, keeping the selection in range.
    pub fn set_directories(&mut self, entries: Vec<DirectoryEntry>) {
        self.directories = entries;
        self.refresh();
    }

    /// Moves the selection down one row, wrapping from the last row to the first.
    ///
    /// `max_visible` is the number of rows the viewport can show.
    pub fn select_next(&mut self, max_visible: usize) {
        let len = self.visible.len();
        if len == 0 {
            return;
        }
        self.selected = self
            .selected
            .saturating_add(1)
            .checked_rem(len)
            .unwrap_or(0);
        self.sync_scroll(max_visible);
    }

    /// Moves the selection up one row, wrapping from the first row to the last.
    pub fn select_prev(&mut self, max_visible: usize) {
        let len = self.visible.len();
        if len == 0 {
            return;
        }
        self.selected = self
            .selected
            .checked_sub(1)
            .unwrap_or_else(|| len.saturating_sub(1));
        self.sync_scroll(max_visible);
    }

    /// Moves the selection down by one page, clamping at the last row.
    pub fn page_down(&mut self, max_visible: usize) {
        let len = self.visible.len();
        if len == 0 {
            return;
        }
        let step = max_visible.max(1);
        self.selected = self
            .selected
            .saturating_add(step)
            .min(len.saturating_sub(1));
        self.sync_scroll(max_visible);
    }

    /// Moves the selection up by one page, clamping at the first row.
    pub fn page_up(&mut self, max_visible: usize) {
        if self.visible.is_empty() {
            return;
        }
        let step = max_visible.max(1);
        self.selected = self.selected.saturating_sub(step);
        self.sync_scroll(max_visible);
    }

    /// Returns the action for the highlighted row, or `None` when nothing can be accepted.
    ///
    /// A directory whose path contains control characters yields `None`, because
    /// submitting it would split the command across several lines.
    #[must_use]
    pub fn accept(&self) -> Option<OverlayAccept> {
        let raw = *self.visible.get(self.selected)?;
        match self.kind {
            OverlayKind::History => self
                .history
                .get(raw)
                .map(|entry| OverlayAccept::ReplaceBuffer(entry.command.clone())),
            OverlayKind::Directory => {
                let entry = self.directories.get(raw)?;
                shell::cd_command(&entry.path).map(OverlayAccept::SubmitCommand)
            }
            OverlayKind::Files | OverlayKind::Themes => None,
        }
    }

    fn on_query_changed(&mut self) {
        self.selected = 0;
        self.scroll_offset = 0;
        self.refresh();
    }

    fn refresh(&mut self) {
        let terms = filter::terms(&self.query);
        self.visible = match self.kind {
            OverlayKind::History => self
                .history
                .iter()
                .enumerate()
                .filter(|(_, entry)| filter::matches(&terms, &entry.command))
                .map(|(index, _)| index)
                .collect(),
            OverlayKind::Directory => self
                .directories
                .iter()
                .enumerate()
                .filter(|(_, entry)| filter::matches(&terms, &entry.path))
                .map(|(index, _)| index)
                .collect(),
            OverlayKind::Files | OverlayKind::Themes => Vec::new(),
        };

        let len = self.visible.len();
        if len == 0 {
            self.selected = 0;
            self.scroll_offset = 0;
        } else {
            self.selected = self.selected.min(len.saturating_sub(1));
            self.scroll_offset = self.scroll_offset.min(len.saturating_sub(1));
        }
    }

    fn sync_scroll(&mut self, max_visible: usize) {
        self.scroll_offset = view::window_start(
            self.scroll_offset,
            self.selected,
            self.visible.len(),
            max_visible,
        );
    }
}
