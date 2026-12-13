//! Local per-session history stack navigated with Up/Down at the prompt.
//!
//! Besides the plain command lines used by classic Up/Down cycling, every
//! entry keeps [`HistoryEntry`] metadata (working directory, exit status,
//! duration) for the Up-key recall list, plus the state behind `Alt-.`
//! last-argument cycling.

use crate::proto::{HistoryEntry, TokenKind};
use crate::syntax;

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
    /// Command lines, oldest first.
    entries: Vec<String>,
    /// Metadata records parallel to `entries`.
    records: Vec<HistoryEntry>,
    index: Option<usize>,
    draft: String,
    /// Whether the newest record still awaits its exit status and duration.
    awaiting_meta: bool,
    /// Buffer state left behind by the last `Alt-.` insertion.
    last_arg: Option<LastArgCycle>,
}

/// Editor state after an `Alt-.` insertion, used to detect a repeated press.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LastArgCycle {
    /// How many commands back the inserted argument came from (`0` = newest).
    step: usize,
    /// Byte offset where the inserted argument starts.
    start: usize,
    /// Buffer text right after the insertion.
    buffer: String,
    /// Cursor byte offset right after the insertion.
    cursor: usize,
}

/// Returns a metadata-free record for `command`.
const fn bare(command: String) -> HistoryEntry {
    HistoryEntry {
        command,
        cwd: None,
        exit_code: None,
        duration_ms: None,
        age_secs: None,
    }
}

impl LocalHistory {
    /// Creates an empty history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns all command lines, oldest first.
    #[must_use]
    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Returns all entries with their recorded metadata, oldest first.
    ///
    /// ```
    /// use zdeck_core::HistoryEntry;
    /// use zdeck_core::session::LocalHistory;
    ///
    /// let mut history = LocalHistory::new();
    /// history.push_with_meta(HistoryEntry {
    ///     command: "make".into(),
    ///     cwd: Some("/src".into()),
    ///     exit_code: None,
    ///     duration_ms: None,
    ///     age_secs: None,
    /// });
    /// assert!(history.update_last_meta(2, Some(1_500)));
    /// let record = &history.records()[0];
    /// assert_eq!(record.cwd.as_deref(), Some("/src"));
    /// assert_eq!((record.exit_code, record.duration_ms), (Some(2), Some(1_500)));
    /// ```
    #[must_use]
    pub fn records(&self) -> &[HistoryEntry] {
        &self.records
    }

    /// Whether navigation is in progress.
    #[must_use]
    pub const fn is_navigating(&self) -> bool {
        self.index.is_some()
    }

    /// Records a submitted line, skipping blanks and immediate duplicates,
    /// and ends navigation.
    pub fn push(&mut self, line: &str) {
        self.push_with_meta(bare(line.to_owned()));
    }

    /// Records a submitted command with its metadata and ends navigation.
    ///
    /// Blank commands are skipped. An immediate duplicate is not stored
    /// twice; its metadata replaces the newest record's instead, because it
    /// describes the latest run. Capture `cwd` before submitting so a `cd`
    /// is attributed to the directory it ran in.
    pub fn push_with_meta(&mut self, entry: HistoryEntry) {
        self.stop();
        if entry.command.trim().is_empty() {
            self.awaiting_meta = false;
            return;
        }
        self.awaiting_meta = true;
        if self.entries.last() == Some(&entry.command) {
            if let Some(last) = self.records.last_mut() {
                *last = entry;
            }
            return;
        }
        if self.entries.len() >= MAX_LOCAL_HISTORY && !self.entries.is_empty() {
            self.entries.remove(0);
            if !self.records.is_empty() {
                self.records.remove(0);
            }
        }
        self.entries.push(entry.command.clone());
        self.records.push(entry);
    }

    /// Attaches the exit status and duration to the command recorded by the
    /// latest [`push`](Self::push) or [`push_with_meta`](Self::push_with_meta).
    ///
    /// Returns `false` without changing anything when no recorded command
    /// awaits metadata, for example after a blank submit or a second call.
    pub fn update_last_meta(&mut self, exit_code: i32, duration_ms: Option<u64>) -> bool {
        if !std::mem::replace(&mut self.awaiting_meta, false) {
            return false;
        }
        let Some(last) = self.records.last_mut() else {
            return false;
        };
        last.exit_code = Some(exit_code);
        last.duration_ms = duration_ms;
        true
    }

    /// Seeds older entries (oldest first) from the shell's own history,
    /// keeping lines pushed during this session as the newest.
    ///
    /// ```
    /// use zdeck_core::session::LocalHistory;
    ///
    /// let mut history = LocalHistory::new();
    /// history.push("now");
    /// history.seed(vec!["old".into(), "old".into(), " ".into(), "older".into()]);
    /// assert_eq!(history.entries(), ["old", "older", "now"]);
    /// ```
    pub fn seed(&mut self, entries: Vec<String>) {
        let session = std::mem::take(&mut self.records);
        let mut seeded: Vec<HistoryEntry> =
            Vec::with_capacity(entries.len().saturating_add(session.len()));
        for record in entries.into_iter().map(bare).chain(session) {
            if record.command.trim().is_empty() {
                continue;
            }
            // The newer of two adjacent duplicates wins, so a session
            // record keeps its metadata over the same shell history line.
            match seeded.last_mut() {
                Some(last) if last.command == record.command => *last = record,
                _ => seeded.push(record),
            }
        }
        let excess = seeded.len().saturating_sub(MAX_LOCAL_HISTORY);
        seeded.drain(..excess);
        self.entries = seeded.iter().map(|record| record.command.clone()).collect();
        self.records = seeded;
        // A late seed keeps an in-flight submission at the end of the list.
        self.stop();
    }

    /// Returns the newest entry that strictly extends `prefix`.
    ///
    /// ```
    /// use zdeck_core::session::LocalHistory;
    ///
    /// let mut history = LocalHistory::new();
    /// history.push("git status");
    /// history.push("git push");
    /// assert_eq!(history.latest_with_prefix("git s"), Some("git status"));
    /// assert_eq!(history.latest_with_prefix("git push"), None);
    /// assert_eq!(history.latest_with_prefix(""), None);
    /// ```
    #[must_use]
    pub fn latest_with_prefix(&self, prefix: &str) -> Option<&str> {
        if prefix.is_empty() {
            return None;
        }
        self.entries
            .iter()
            .rev()
            .find(|entry| entry.len() > prefix.len() && entry.starts_with(prefix))
            .map(String::as_str)
    }

    /// Returns the last shell word of the `step`-th most recent command
    /// (`0` = newest), as typed (quotes kept).
    ///
    /// Control operators, pipes, and comments are skipped, so the last word
    /// of `make && ./run --fast &` is `--fast`.
    ///
    /// ```
    /// use zdeck_core::session::LocalHistory;
    ///
    /// let mut history = LocalHistory::new();
    /// history.push("cp notes.txt '/tmp/my dir'");
    /// history.push("ls -la");
    /// assert_eq!(history.nth_last_arg(0), Some("-la"));
    /// assert_eq!(history.nth_last_arg(1), Some("'/tmp/my dir'"));
    /// assert_eq!(history.nth_last_arg(2), None);
    /// ```
    #[must_use]
    pub fn nth_last_arg(&self, step: usize) -> Option<&str> {
        let command = self.entries.iter().rev().nth(step)?;
        last_word(command)
    }

    /// Returns where a repeated `Alt-.` press should replace the previous
    /// insertion: the step it inserted and the byte span it occupies.
    ///
    /// Returns `None` unless `buffer` and `cursor` are exactly what the last
    /// [`note_last_arg`](Self::note_last_arg) recorded.
    #[must_use]
    pub fn last_arg_cycle(&self, buffer: &str, cursor: usize) -> Option<(usize, usize)> {
        self.last_arg
            .as_ref()
            .filter(|cycle| cycle.buffer == buffer && cycle.cursor == cursor)
            .map(|cycle| (cycle.step, cycle.start))
    }

    /// Remembers an `Alt-.` insertion of the `step`-th last argument starting
    /// at byte `start`, leaving `buffer` with the cursor at `cursor`.
    pub fn note_last_arg(&mut self, step: usize, start: usize, buffer: &str, cursor: usize) {
        self.last_arg = Some(LastArgCycle {
            step,
            start,
            buffer: buffer.to_owned(),
            cursor,
        });
    }

    /// Ends navigation and `Alt-.` cycling without changing entries.
    pub fn stop(&mut self) {
        self.index = None;
        self.draft.clear();
        self.last_arg = None;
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

/// Returns the raw text of the last shell word in `line`, skipping control
/// operators, pipes, and comments.
///
/// Adjacent tokens with no whitespace between them (`--out="$HOME/x"`) form
/// one word.
fn last_word(line: &str) -> Option<&str> {
    let mut last: Option<(usize, usize)> = None;
    let mut current: Option<(usize, usize)> = None;
    for token in syntax::lex(line) {
        let separator = matches!(
            token.kind,
            TokenKind::Operator | TokenKind::Pipe | TokenKind::Comment
        );
        match current {
            Some((start, end)) if end == token.span.start && !separator => {
                current = Some((start, token.span.end));
            }
            _ => {
                if current.is_some() {
                    last = current;
                }
                current = (!separator).then_some((token.span.start, token.span.end));
            }
        }
    }
    let (start, end) = current.or(last)?;
    line.get(start..end).filter(|word| !word.trim().is_empty())
}
