//! Local per-session history stack navigated with Up/Down at the prompt.

/// Maximum number of entries kept in the local history stack.
pub const MAX_LOCAL_HISTORY: usize = 1_000;

/// In-memory history of submitted command lines with a navigation cursor.
///
/// Entering navigation saves the current draft, and walking past the newest
/// entry restores it.
///
/// ```
/// use zdeck_core::session::LocalHistory;
///
/// let mut history = LocalHistory::new();
/// history.push("ls");
/// history.push("pwd");
/// assert_eq!(history.older("dra"), Some("pwd".to_owned()));
/// assert_eq!(history.older("pwd"), Some("ls".to_owned()));
/// assert_eq!(history.newer(), Some("pwd".to_owned()));
/// assert_eq!(history.newer(), Some("dra".to_owned()));
/// assert_eq!(history.newer(), None);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalHistory {
    entries: Vec<String>,
    index: Option<usize>,
    draft: String,
}

impl LocalHistory {
    /// Creates an empty history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns all entries, oldest first.
    #[must_use]
    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Whether navigation is in progress.
    #[must_use]
    pub const fn is_navigating(&self) -> bool {
        self.index.is_some()
    }

    /// Records a submitted line, skipping blanks and immediate duplicates,
    /// and ends navigation.
    pub fn push(&mut self, line: &str) {
        self.index = None;
        self.draft.clear();
        if line.trim().is_empty() || self.entries.last().is_some_and(|last| last == line) {
            return;
        }
        if self.entries.len() >= MAX_LOCAL_HISTORY && !self.entries.is_empty() {
            self.entries.remove(0);
        }
        self.entries.push(line.to_owned());
    }

    /// Ends navigation without changing entries.
    pub fn stop(&mut self) {
        self.index = None;
        self.draft.clear();
    }

    /// Moves to the previous (older) entry, saving `current` as the draft
    /// when navigation starts. Returns the text to show, if it changed.
    pub fn older(&mut self, current: &str) -> Option<String> {
        let target = match self.index {
            None => {
                let last = self.entries.len().checked_sub(1)?;
                current.clone_into(&mut self.draft);
                last
            }
            Some(index) => index.checked_sub(1)?,
        };
        self.index = Some(target);
        self.entries.get(target).cloned()
    }

    /// Moves to the next (newer) entry, restoring the draft past the newest.
    pub fn newer(&mut self) -> Option<String> {
        let index = self.index?;
        let target = index.saturating_add(1);
        if let Some(entry) = self.entries.get(target) {
            self.index = Some(target);
            return Some(entry.clone());
        }
        self.index = None;
        Some(std::mem::take(&mut self.draft))
    }
}
