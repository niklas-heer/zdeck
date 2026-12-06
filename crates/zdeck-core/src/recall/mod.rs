//! Up-key history recall state backing [`UpKeyMode::Search`](crate::UpKeyMode).
//!
//! Recall keeps the selected command in the live editor, so `Enter` submits
//! exactly what is visible. Provider replies only enrich row metadata and
//! never mutate the editor text.

use crate::proto::RecallView;

/// Pure state for an open Up-key recall list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecallState {
    /// Buffer text recall started from, used as the prefix filter.
    seed: String,
    /// Selected index across all matches.
    selected: usize,
}

impl RecallState {
    /// Starts recall from the buffer text `seed`.
    #[must_use]
    pub fn new(seed: impl Into<String>) -> Self {
        Self {
            seed: seed.into(),
            selected: 0,
        }
    }

    /// Returns the buffer text recall started from.
    #[must_use]
    pub fn seed(&self) -> &str {
        &self.seed
    }

    /// Returns the selected index across all matches.
    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }

    /// Builds the render model for at most `max_visible` rows.
    #[must_use]
    pub fn to_view(&self, _max_visible: usize) -> RecallView {
        RecallView {
            seed: self.seed.clone(),
            selected: self.selected,
            ..RecallView::default()
        }
    }
}
