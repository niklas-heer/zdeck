//! Interactive overlay state for Atuin history (`Ctrl-R`) and Zoxide directory jump (`Alt-C`).

use crate::proto::OverlayKind;

/// Pure state for an active interactive search overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayState {
    kind: OverlayKind,
    query: String,
    selected: usize,
}

impl OverlayState {
    /// Creates an empty overlay of the given kind.
    #[must_use]
    pub const fn new(kind: OverlayKind) -> Self {
        Self {
            kind,
            query: String::new(),
            selected: 0,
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

    /// Returns the currently selected row index.
    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }
}
