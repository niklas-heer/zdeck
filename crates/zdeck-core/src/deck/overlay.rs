//! Drawer overlays (`Ctrl-R` history, `Alt-C` directories): open, close,
//! filter input, acceptance, and provider re-queries.

use super::{DIRECTORY_LIMIT, Deck, FILE_WALK_LIMIT, HISTORY_SEARCH_LIMIT};
use crate::overlay::{OverlayAccept, OverlayState};
use crate::proto::{Action, Effect, OverlayKind, QueryKind, QueryRequest, SourceId};
use crate::view;

impl Deck {
    pub(super) fn on_overlay_action(&mut self, action: Action, effects: &mut Vec<Effect>) {
        let max = self.max_rows();
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        match action {
            Action::InsertChar(ch) => {
                overlay.insert_char(ch);
                self.requery_overlay(effects);
            }
            Action::Paste(text) => {
                overlay.insert_str(&text);
                self.requery_overlay(effects);
            }
            Action::DeleteBackward => {
                if overlay.backspace() {
                    self.requery_overlay(effects);
                }
            }
            Action::KillToStart => {
                if overlay.clear_query() {
                    self.requery_overlay(effects);
                }
            }
            Action::MenuNext => overlay.select_next(max),
            Action::MenuPrev => overlay.select_prev(max),
            Action::MenuPageDown => overlay.page_down(max),
            Action::MenuPageUp => overlay.page_up(max),
            Action::MenuAccept | Action::Submit => {
                let kind = overlay.kind();
                let accepted = overlay.accept();
                self.overlay = None;
                self.overlay_empty_hint = None;
                match accepted {
                    Some(OverlayAccept::ReplaceBuffer(text)) => {
                        self.editor.set_text(text);
                        self.on_buffer_changed(effects);
                    }
                    Some(OverlayAccept::SubmitCommand(command)) => {
                        if kind == OverlayKind::Directory && !self.editor.is_empty() {
                            self.session.restore_draft = Some(self.editor.text().to_owned());
                        }
                        self.submit(command, effects);
                        return;
                    }
                    None => {}
                }
            }
            Action::Dismiss | Action::CancelLine => {
                self.overlay = None;
                self.overlay_empty_hint = None;
            }
            _ => return,
        }
        self.redraw(effects);
    }

    /// Re-issues the overlay's provider query for its edited filter text,
    /// keeping the local filter for instant feedback meanwhile.
    pub(super) fn requery_overlay(&mut self, effects: &mut Vec<Effect>) {
        let Some((kind, query)) = self
            .overlay
            .as_ref()
            .map(|overlay| (overlay.kind(), overlay.query().to_owned()))
        else {
            return;
        };
        self.bump_generation(effects);
        if let Some((source, kind)) = self.overlay_query(kind, query) {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source,
                kind,
            }));
        }
    }

    /// Provider and query for an overlay with filter text `query`, or `None`
    /// for overlays filled from local state (the `F2` theme picker).
    pub(super) fn overlay_query(
        &self,
        kind: OverlayKind,
        query: String,
    ) -> Option<(SourceId, QueryKind)> {
        let request = match kind {
            OverlayKind::History => (
                SourceId::Atuin,
                QueryKind::HistorySearch {
                    query,
                    cwd: self.last_meta.cwd.clone(),
                    limit: HISTORY_SEARCH_LIMIT,
                },
            ),
            OverlayKind::Directory => (
                SourceId::Zoxide,
                QueryKind::Directories {
                    query,
                    limit: DIRECTORY_LIMIT,
                },
            ),
            OverlayKind::Files => (
                SourceId::Files,
                QueryKind::FileWalk {
                    root: self.last_meta.cwd.clone(),
                    limit: FILE_WALK_LIMIT,
                },
            ),
            OverlayKind::Themes => return None,
        };
        Some(request)
    }

    pub(super) fn open_overlay(&mut self, kind: OverlayKind, effects: &mut Vec<Effect>) {
        if self.size.rows < view::MIN_ROWS_FOR_DRAWER {
            return;
        }
        self.menu.close();
        let mut overlay = OverlayState::new(kind);
        if kind == OverlayKind::History {
            overlay.set_history(self.local_history_entries());
        }
        let initial = match kind {
            OverlayKind::History => self.editor.text().to_owned(),
            OverlayKind::Directory | OverlayKind::Files | OverlayKind::Themes => String::new(),
        };
        overlay.insert_str(&initial);
        let request = self.overlay_query(kind, initial);
        self.overlay = Some(overlay);
        self.overlay_empty_hint = None;
        self.bump_generation(effects);
        if let Some((source, query)) = request {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source,
                kind: query,
            }));
        }
        self.redraw(effects);
    }

    /// Converts local Zsh/session history into deduplicated newest-first overlay entries.
    pub(super) fn local_history_entries(&self) -> Vec<crate::proto::HistoryEntry> {
        let mut seen = std::collections::HashSet::new();
        let mut entries = Vec::new();
        for cmd in self.history.entries().iter().rev() {
            if !cmd.is_empty() && seen.insert(cmd.as_str()) {
                entries.push(crate::proto::HistoryEntry {
                    command: cmd.clone(),
                    cwd: None,
                    exit_code: None,
                    duration_ms: None,
                    age_secs: None,
                });
            }
        }
        entries
    }
}
