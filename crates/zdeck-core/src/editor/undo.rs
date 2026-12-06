//! Bounded snapshot-based undo/redo history.
//!
//! Grouping is decided by the editor from the kind of consecutive edits, never
//! from wall-clock time, so replaying the same key sequence always yields the
//! same undo groups.

use std::collections::VecDeque;

/// Maximum number of undo groups retained.
pub const UNDO_CAPACITY: usize = 256;

/// Buffer and cursor state captured before an edit group.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    /// Buffer contents.
    pub text: String,
    /// Cursor byte offset.
    pub cursor: usize,
}

/// Linear undo history with a redo stack that is cleared by new edits.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UndoHistory {
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
}

impl UndoHistory {
    /// Starts a new undo group whose pre-edit state is `snapshot`.
    pub fn push(&mut self, snapshot: Snapshot) {
        self.undo.push_back(snapshot);
        while self.undo.len() > UNDO_CAPACITY {
            self.undo.pop_front();
        }
        self.redo.clear();
    }

    /// Invalidates redo after an edit that extends the current group.
    pub fn clear_redo(&mut self) {
        self.redo.clear();
    }

    /// Pops the newest group and returns the state to restore, saving `current` for redo.
    pub fn undo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let previous = self.undo.pop_back()?;
        self.redo.push(current);
        Some(previous)
    }

    /// Pops the newest undone group and returns the state to restore, saving `current` for undo.
    pub fn redo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let next = self.redo.pop()?;
        self.undo.push_back(current);
        Some(next)
    }

    /// Returns whether an undo group is available.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Returns whether a redo group is available.
    #[must_use]
    pub const fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Drops all undo and redo groups.
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(text: &str) -> Snapshot {
        Snapshot {
            text: text.to_owned(),
            cursor: text.len(),
        }
    }

    #[test]
    fn undo_and_redo_swap_states() {
        let mut history = UndoHistory::default();
        history.push(snap(""));
        assert_eq!(history.undo(snap("a")), Some(snap("")));
        assert!(history.can_redo());
        assert_eq!(history.redo(snap("")), Some(snap("a")));
        assert!(history.can_undo());
        assert!(!history.can_redo());
    }

    #[test]
    fn push_clears_redo_and_respects_capacity() {
        let mut history = UndoHistory::default();
        for index in 0..UNDO_CAPACITY.saturating_add(3) {
            history.push(snap(&index.to_string()));
        }
        let mut count = 0_usize;
        let mut current = snap("x");
        while let Some(previous) = history.undo(current.clone()) {
            current = previous;
            count = count.saturating_add(1);
        }
        assert_eq!(count, UNDO_CAPACITY);
        assert_eq!(current, snap("3"));
        history.push(snap("y"));
        assert!(!history.can_redo());
    }
}
