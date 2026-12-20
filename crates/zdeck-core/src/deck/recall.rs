//! Up-key history recall, Space-triggered abbreviations, and `Alt-.`.
//!
//! Recall is the dedicated state behind [`UpKeyMode::Search`] (see the v0.2
//! recall decision record). The selected command always lives in the editor,
//! so `Enter` submits exactly what is visible (I1), and provider replies only
//! enrich rows (I14). The generation is bumped once when recall opens and
//! once when it closes; stepping through matches keeps it, so the single
//! enrichment reply issued at open still matches.
//!
//! Classic `Up`/`Down` cycling lives in the prompt module and stays the
//! fallback whenever these helpers return `false`.

use super::{Deck, HISTORY_SEARCH_LIMIT};
use crate::proto::{
    ByteSpan, Effect, Generation, HistoryEntry, QueryKind, QueryRequest, SourceId, TimerId,
    UpKeyMode,
};
use crate::recall::{self, RecallState};
use crate::view;

impl Deck {
    /// Returns whether the Up-key recall list is open.
    pub(super) const fn is_recall_open(&self) -> bool {
        self.recall.is_some()
    }

    /// Opens recall on `Up`, or steps to the next older match when open.
    ///
    /// Returns `false` without doing anything when recall does not apply
    /// (cycle mode, a terminal too short for a drawer, an open overlay, or a
    /// multiline buffer), so the caller falls back to inline history.
    pub(super) fn open_or_step_recall_prev(&mut self, effects: &mut Vec<Effect>) -> bool {
        if self.recall.is_some() {
            self.step_recall_prev(effects);
            return true;
        }
        if self.config.up_key_mode != UpKeyMode::Search
            || self.size.rows < view::MIN_ROWS_FOR_DRAWER
            || self.overlay.is_some()
            || self.editor.is_multiline()
        {
            return false;
        }
        effects.push(Effect::CancelTimer(TimerId::COMPLETION_DEBOUNCE));
        self.menu.close();
        self.ghost.clear();
        self.completion_ctx = None;
        self.raw_candidates.clear();
        self.reset_package_query();
        self.history.stop();
        self.bump_generation(effects);
        let mut state = RecallState::new(
            self.editor.text(),
            self.editor.cursor(),
            self.generation,
            self.history.records(),
        );
        if let Some(command) = state.select_older() {
            self.editor.set_text(command);
        }
        effects.push(Effect::StartQuery(QueryRequest {
            generation: state.open_generation(),
            source: SourceId::Atuin,
            kind: QueryKind::HistorySearch {
                query: state.seed().to_owned(),
                cwd: self.last_meta.cwd.clone(),
                cwd_only: false,
                exit: crate::proto::HistoryExit::Any,
                limit: HISTORY_SEARCH_LIMIT,
            },
        }));
        self.recall = Some(state);
        self.redraw(effects);
        true
    }

    /// Steps an open recall to the next older match, loading it into the
    /// editor without bumping the generation.
    fn step_recall_prev(&mut self, effects: &mut Vec<Effect>) {
        let Some(command) = self
            .recall
            .as_mut()
            .and_then(RecallState::select_older)
            .map(str::to_owned)
        else {
            return;
        };
        self.editor.set_text(command);
        self.redraw(effects);
    }

    /// Steps an open recall on `Down`: to the next newer match, or past the
    /// newest back to the original draft, closing recall.
    ///
    /// Returns `false` when recall is closed so the caller handles `Down`.
    pub(super) fn step_recall_next(&mut self, effects: &mut Vec<Effect>) -> bool {
        let Some(state) = self.recall.as_mut() else {
            return false;
        };
        match state.select_newer().map(str::to_owned) {
            Some(command) => {
                self.editor.set_text(command);
                self.redraw(effects);
            }
            None => self.close_recall_cancel(effects),
        }
        true
    }

    /// Closes recall keeping the selected command in the editor.
    pub(super) fn close_recall_keep(&mut self, effects: &mut Vec<Effect>) {
        if self.recall.take().is_none() {
            return;
        }
        self.bump_generation(effects);
        self.redraw(effects);
    }

    /// Closes recall restoring the draft buffer and cursor from before it opened.
    pub(super) fn close_recall_cancel(&mut self, effects: &mut Vec<Effect>) {
        let Some(state) = self.recall.take() else {
            return;
        };
        self.restore_recall_draft(&state);
        self.bump_generation(effects);
        self.redraw(effects);
    }

    /// Closes recall for an upgrade to the `Ctrl-R` overlay, restoring the
    /// draft, and returns the seed to prefill the overlay filter with.
    pub(super) fn upgrade_recall_to_overlay(
        &mut self,
        effects: &mut Vec<Effect>,
    ) -> Option<String> {
        let state = self.recall.take()?;
        self.restore_recall_draft(&state);
        self.bump_generation(effects);
        Some(state.seed().to_owned())
    }

    /// Applies the recall enrichment reply issued at open.
    ///
    /// Returns `false` when recall is closed or `generation` is not the one
    /// recall opened under. The editor text never changes here (I14).
    pub(super) fn on_recall_reply(
        &mut self,
        generation: Generation,
        entries: Vec<HistoryEntry>,
        effects: &mut Vec<Effect>,
    ) -> bool {
        let Some(state) = self
            .recall
            .as_mut()
            .filter(|state| state.open_generation() == generation)
        else {
            return false;
        };
        state.merge_remote(entries);
        self.redraw(effects);
        true
    }

    /// Merges newly seeded Zsh shell history into an open recall drawer without
    /// mutating the editor buffer (I14).
    pub(super) fn on_history_seeded(&mut self, effects: &mut Vec<Effect>) {
        let Some(state) = self.recall.as_mut() else {
            return;
        };
        let seeded: Vec<HistoryEntry> = self.history.records().iter().rev().cloned().collect();
        if seeded.is_empty() {
            return;
        }
        state.merge_remote(seeded);
        self.redraw(effects);
    }

    /// Stops the loading indicator when the recall enrichment query failed.
    ///
    /// Returns `false` when recall is closed or `generation` does not match.
    pub(super) fn on_recall_error(
        &mut self,
        generation: Generation,
        effects: &mut Vec<Effect>,
    ) -> bool {
        let Some(state) = self
            .recall
            .as_mut()
            .filter(|state| state.open_generation() == generation)
        else {
            return false;
        };
        state.finish_loading();
        self.redraw(effects);
        true
    }

    /// Restores the editor to the draft recall started from.
    fn restore_recall_draft(&mut self, state: &RecallState) {
        if self.editor.text() != state.draft() {
            self.editor.set_text(state.draft());
        }
        self.editor.set_cursor(state.draft_cursor());
    }

    /// Expands a configured abbreviation ending at the cursor before `Space`
    /// is inserted.
    ///
    /// Returns `true` after replacing the command-position word with its
    /// expansion as one undoable edit; the caller still inserts the space
    /// and refreshes buffer-derived state. Never called for `Enter` (I1).
    pub(super) fn try_expand_abbr_on_space(&mut self) -> bool {
        let Some((span, expansion)) =
            recall::abbr_expansion(self.editor.text(), self.editor.cursor(), &self.config.abbrs)
        else {
            return false;
        };
        let expansion = expansion.to_owned();
        self.editor.replace_span(span, &expansion)
    }

    /// Inserts the last argument of the most recent command at the cursor
    /// as one undoable edit (`Alt-.`).
    ///
    /// Pressing it again right after replaces that insertion with the last
    /// argument of the next older command. Returns `true` when the buffer
    /// changed; the caller then refreshes buffer-derived state.
    pub(super) fn insert_last_arg(&mut self) -> bool {
        let cursor = self.editor.cursor();
        let (step, start) = match self.history.last_arg_cycle(self.editor.text(), cursor) {
            Some((step, start)) => (step.saturating_add(1), start),
            None => (0, cursor),
        };
        let Some(arg) = self.history.nth_last_arg(step).map(str::to_owned) else {
            return false;
        };
        if !self
            .editor
            .replace_span(ByteSpan { start, end: cursor }, &arg)
        {
            return false;
        }
        let text = self.editor.text().to_owned();
        self.history
            .note_last_arg(step, start, &text, self.editor.cursor());
        true
    }

    /// Puts `sudo ` in front of the line, or removes it (`Alt-S`).
    ///
    /// The cursor stays on the same character. On an empty line, the newest
    /// history entry comes back with `sudo ` in front, for the common "that
    /// needed root" retry. Returns whether the buffer changed.
    pub(super) fn toggle_sudo(&mut self) -> bool {
        const PREFIX: &str = "sudo ";
        if self.editor.is_empty() {
            let Some(last) = self.history.entries().last() else {
                return false;
            };
            // A leading blank keeps a command out of history, so it stays.
            let rest = last.trim_start_matches(SHELL_BLANKS);
            let indent = last
                .get(..last.len().saturating_sub(rest.len()))
                .unwrap_or_default();
            let line = if after_sudo(rest).is_some() {
                last.clone()
            } else {
                format!("{indent}{PREFIX}{rest}")
            };
            self.editor.set_text(line);
            return true;
        }
        let text = self.editor.text();
        let rest = text.trim_start_matches(SHELL_BLANKS);
        let start = text.len().saturating_sub(rest.len());
        let cursor = self.editor.cursor();
        let (span, replacement, target) = after_sudo(rest).map_or_else(
            || {
                let target = if cursor >= start {
                    cursor.saturating_add(PREFIX.len())
                } else {
                    cursor
                };
                (ByteSpan { start, end: start }, PREFIX, target)
            },
            |after| {
                let end = text
                    .len()
                    .saturating_sub(after.trim_start_matches(SHELL_BLANKS).len());
                let target = if cursor >= end {
                    cursor.saturating_sub(end.saturating_sub(start))
                } else {
                    cursor.min(start)
                };
                (ByteSpan { start, end }, "", target)
            },
        );
        if !self.editor.replace_span(span, replacement) {
            return false;
        }
        self.editor.set_cursor(target);
        true
    }
}

/// Characters that separate words on one shell line.
const SHELL_BLANKS: [char; 2] = [' ', '\t'];

/// The text after a leading `sudo` command word, or `None` when `line` does
/// not start with one. `sudoedit` is a different command.
fn after_sudo(line: &str) -> Option<&str> {
    let after = line.strip_prefix("sudo")?;
    (after.is_empty() || after.starts_with(SHELL_BLANKS)).then_some(after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{DeckConfig, Size};

    fn deck(mode: UpKeyMode, history: &[&str]) -> Deck {
        let config = DeckConfig {
            up_key_mode: mode,
            ..DeckConfig::default()
        };
        let mut deck = Deck::new(config, Size { cols: 80, rows: 24 });
        for line in history {
            deck.history.push(line);
        }
        deck
    }

    fn entry(command: &str) -> HistoryEntry {
        HistoryEntry {
            command: command.into(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
            age_secs: None,
        }
    }

    fn type_text(deck: &mut Deck, text: &str) {
        deck.editor.insert_str(text);
    }

    #[test]
    fn cycle_mode_falls_back() {
        let mut deck = deck(UpKeyMode::Cycle, &["ls"]);
        let mut effects = Vec::new();
        assert!(!deck.open_or_step_recall_prev(&mut effects));
        assert!(!deck.is_recall_open());
        assert_eq!(effects, []);
    }

    #[test]
    fn short_terminal_falls_back() {
        let mut deck = deck(UpKeyMode::Search, &["ls"]);
        deck.size = Size { cols: 80, rows: 3 };
        assert!(!deck.open_or_step_recall_prev(&mut Vec::new()));
    }

    #[test]
    fn open_loads_newest_and_queries_atuin_once() {
        let mut deck = deck(UpKeyMode::Search, &["ls", "pwd"]);
        let before = deck.generation;
        let mut effects = Vec::new();
        assert!(deck.open_or_step_recall_prev(&mut effects));
        assert_eq!(deck.editor.text(), "pwd");
        assert_eq!(deck.generation, before.next());
        assert!(effects.contains(&Effect::CancelTimer(TimerId::COMPLETION_DEBOUNCE)));
        let queries: Vec<_> = effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::StartQuery(request) => Some(request),
                _ => None,
            })
            .collect();
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].generation, deck.generation);
        assert_eq!(queries[0].source, SourceId::Atuin);
        assert!(matches!(
            &queries[0].kind,
            QueryKind::HistorySearch { query, limit: HISTORY_SEARCH_LIMIT, .. } if query.is_empty()
        ));
    }

    #[test]
    fn up_up_keeps_generation_and_enter_buffer() {
        let mut deck = deck(UpKeyMode::Search, &["ls", "make", "pwd"]);
        let mut effects = Vec::new();
        deck.open_or_step_recall_prev(&mut effects);
        let opened = deck.generation;
        deck.open_or_step_recall_prev(&mut effects);
        assert_eq!(deck.editor.text(), "make");
        assert_eq!(deck.generation, opened);
        deck.open_or_step_recall_prev(&mut effects);
        deck.open_or_step_recall_prev(&mut effects);
        assert_eq!(deck.editor.text(), "ls", "clamps at the oldest match");
        assert_eq!(deck.generation, opened);
    }

    #[test]
    fn down_past_newest_restores_draft() {
        let mut deck = deck(UpKeyMode::Search, &["git push", "git status"]);
        type_text(&mut deck, "git");
        deck.editor.set_cursor(1);
        let mut effects = Vec::new();
        deck.open_or_step_recall_prev(&mut effects);
        let opened = deck.generation;
        deck.open_or_step_recall_prev(&mut effects);
        assert_eq!(deck.editor.text(), "git push");
        assert!(deck.step_recall_next(&mut effects));
        assert_eq!(deck.editor.text(), "git status");
        assert!(deck.step_recall_next(&mut effects));
        assert!(!deck.is_recall_open());
        assert_eq!(deck.editor.text(), "git");
        assert_eq!(deck.editor.cursor(), 1);
        assert_eq!(deck.generation, opened.next());
        assert!(!deck.step_recall_next(&mut effects));
    }

    #[test]
    fn close_keep_and_cancel() {
        let mut deck = deck(UpKeyMode::Search, &["ls"]);
        type_text(&mut deck, "l");
        let mut effects = Vec::new();
        deck.open_or_step_recall_prev(&mut effects);
        deck.close_recall_keep(&mut effects);
        assert_eq!(deck.editor.text(), "ls");
        assert!(!deck.is_recall_open());

        deck.open_or_step_recall_prev(&mut effects);
        deck.close_recall_cancel(&mut effects);
        assert_eq!(deck.editor.text(), "ls", "draft was `ls` this time");
    }

    #[test]
    fn upgrade_returns_seed_and_restores_draft() {
        let mut deck = deck(UpKeyMode::Search, &["cargo test"]);
        type_text(&mut deck, "car");
        let mut effects = Vec::new();
        deck.open_or_step_recall_prev(&mut effects);
        assert_eq!(deck.editor.text(), "cargo test");
        assert_eq!(
            deck.upgrade_recall_to_overlay(&mut effects).as_deref(),
            Some("car")
        );
        assert_eq!(deck.editor.text(), "car");
        assert!(deck.upgrade_recall_to_overlay(&mut effects).is_none());
    }

    #[test]
    fn reply_never_touches_editor() {
        let mut deck = deck(UpKeyMode::Search, &["ls", "pwd"]);
        let mut effects = Vec::new();
        deck.open_or_step_recall_prev(&mut effects);
        let opened = deck.generation;
        assert!(!deck.on_recall_reply(opened.next(), vec![entry("x")], &mut effects));
        assert!(deck.on_recall_reply(
            opened,
            vec![entry("echo newest-from-atuin"), entry("pwd")],
            &mut effects
        ));
        assert_eq!(deck.editor.text(), "pwd");
        let state = deck.recall.as_ref().map(RecallState::selected_command);
        assert_eq!(state, Some(Some("pwd")));
    }

    #[test]
    fn empty_local_history_waits_for_reply() {
        let mut deck = deck(UpKeyMode::Search, &[]);
        type_text(&mut deck, "kube");
        let mut effects = Vec::new();
        assert!(deck.open_or_step_recall_prev(&mut effects));
        assert_eq!(deck.editor.text(), "kube");
        let opened = deck.generation;
        deck.on_recall_reply(opened, vec![entry("kubectl get pods")], &mut effects);
        assert_eq!(deck.editor.text(), "kube", "reply never loads the editor");
        deck.open_or_step_recall_prev(&mut effects);
        assert_eq!(deck.editor.text(), "kubectl get pods");
    }

    #[test]
    fn error_stops_loading() {
        let mut deck = deck(UpKeyMode::Search, &["ls"]);
        let mut effects = Vec::new();
        deck.open_or_step_recall_prev(&mut effects);
        let opened = deck.generation;
        assert!(deck.on_recall_error(opened, &mut effects));
        assert_eq!(
            deck.recall.as_ref().map(RecallState::is_loading),
            Some(false)
        );
    }

    #[test]
    fn abbr_expands_only_at_command_position() {
        let mut deck = deck(UpKeyMode::Cycle, &[]);
        deck.config
            .abbrs
            .insert("gs".to_owned(), "git status".to_owned());
        type_text(&mut deck, "echo gs");
        assert!(!deck.try_expand_abbr_on_space());
        deck.editor.reset();
        type_text(&mut deck, "ls | gs");
        assert!(deck.try_expand_abbr_on_space());
        assert_eq!(deck.editor.text(), "ls | git status");
        assert!(deck.editor.undo());
        assert_eq!(deck.editor.text(), "ls | gs");
    }

    #[test]
    fn last_arg_inserts_and_cycles() {
        let mut deck = deck(UpKeyMode::Cycle, &["cp a.txt /tmp/b", "vim notes.md"]);
        type_text(&mut deck, "cat ");
        assert!(deck.insert_last_arg());
        assert_eq!(deck.editor.text(), "cat notes.md");
        assert!(deck.insert_last_arg());
        assert_eq!(deck.editor.text(), "cat /tmp/b");
        assert!(!deck.insert_last_arg(), "no older command");
        assert_eq!(deck.editor.text(), "cat /tmp/b");
        assert!(deck.editor.undo());
        assert_eq!(deck.editor.text(), "cat notes.md");
    }
}
