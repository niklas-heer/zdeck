//! Bounded Emacs-style kill ring.

use std::collections::VecDeque;

/// Maximum number of entries retained by the kill ring.
pub const KILL_RING_CAPACITY: usize = 32;

/// Direction a kill extends the previous kill when consecutive kills merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillDirection {
    /// Killed text lies after the cursor and is appended to the top entry.
    Forward,
    /// Killed text lies before the cursor and is prepended to the top entry.
    Backward,
}

/// Bounded ring of killed text, newest entry first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KillRing {
    entries: VecDeque<String>,
}

impl KillRing {
    /// Records killed text, either as a new entry or merged into the newest entry.
    pub fn kill(&mut self, text: &str, direction: KillDirection, merge: bool) {
        if text.is_empty() {
            return;
        }
        if merge && let Some(top) = self.entries.front_mut() {
            match direction {
                KillDirection::Forward => top.push_str(text),
                KillDirection::Backward => top.insert_str(0, text),
            }
            return;
        }
        self.entries.push_front(text.to_owned());
        self.entries.truncate(KILL_RING_CAPACITY);
    }

    /// Returns the entry `index` positions behind the newest entry.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(String::as_str)
    }

    /// Returns the index following `index`, wrapping to the newest entry.
    #[must_use]
    pub fn next_index(&self, index: usize) -> usize {
        index
            .saturating_add(1)
            .checked_rem(self.entries.len())
            .unwrap_or(0)
    }

    /// Iterates entries from newest to oldest.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_consecutive_kills_in_both_directions() {
        let mut ring = KillRing::default();
        ring.kill("world", KillDirection::Forward, false);
        ring.kill("!", KillDirection::Forward, true);
        ring.kill("hello ", KillDirection::Backward, true);
        assert_eq!(ring.iter().count(), 1);
        assert_eq!(ring.get(0), Some("hello world!"));
    }

    #[test]
    fn capacity_is_bounded_and_drops_oldest() {
        let mut ring = KillRing::default();
        for index in 0..KILL_RING_CAPACITY.saturating_add(5) {
            ring.kill(&index.to_string(), KillDirection::Forward, false);
        }
        assert_eq!(ring.iter().count(), KILL_RING_CAPACITY);
        assert_eq!(ring.get(0), Some("36"));
        assert_eq!(ring.iter().last(), Some("5"));
        assert_eq!(ring.next_index(KILL_RING_CAPACITY.saturating_sub(1)), 0);
    }

    #[test]
    fn empty_kills_are_ignored() {
        let mut ring = KillRing::default();
        ring.kill("", KillDirection::Forward, false);
        assert_eq!(ring.iter().count(), 0);
        assert_eq!(ring.next_index(0), 0);
    }
}
