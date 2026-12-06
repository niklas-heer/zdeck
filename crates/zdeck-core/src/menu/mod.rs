//! Completion menu selection, scrolling, identity preservation, and ghost state.

use crate::complete::RankedCandidate;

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
}
