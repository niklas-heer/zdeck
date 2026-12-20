//! Prompt line editing: keymap dispatch, edits, submit, abort, kill/yank,
//! history cycling, and ghost acceptance.

use super::completion::info_key;
use super::{BRACKETED_PASTE_OFF, CLEAR_SCREEN, Deck};
use crate::keymap::{self, KeymapContext};
use crate::proto::{
    Action, Completeness, CursorPos, Effect, HistoryEntry, InputEvent, OverlayKind, PresentOp,
    QueryKind, QueryRequest, ShellRequest, SourceId, TimerId,
};
use crate::term;
use crate::{syntax, view};

/// Longest line `Alt-W` copies. Some terminals cap OSC 52 payloads lower.
const MAX_COPY_BYTES: usize = 64 * 1024;

impl Deck {
    // ------------------------------------------------------------------
    // Prompt input
    // ------------------------------------------------------------------

    pub(super) fn keymap_context(&self) -> KeymapContext {
        let text = self.editor.text();
        KeymapContext {
            overlay_open: self.overlay.is_some(),
            menu_open: self.menu.is_open(),
            menu_has_selection: self.menu.selected().is_some(),
            has_ghost_at_eol: !self.ghost_hidden()
                && self.editor.is_at_end()
                && self.ghost.suffix_for(text).is_some(),
            buffer_empty: self.editor.is_empty(),
            multiline: self.editor.is_multiline(),
        }
    }

    /// Ghost text is hidden in quiet focus mode and in low-distraction mode.
    pub(super) const fn ghost_hidden(&self) -> bool {
        self.workspace.quiet || self.config.low_distraction
    }

    pub(super) fn on_input_event(&mut self, event: &InputEvent, effects: &mut Vec<Effect>) {
        let action = keymap::resolve_with(event, self.keymap_context(), &self.config.key_aliases);
        if self.overlay.is_some() {
            self.on_overlay_action(action, effects);
        } else {
            self.on_prompt_action(action, effects);
        }
    }

    pub(super) fn on_prompt_action(&mut self, action: Action, effects: &mut Vec<Effect>) {
        // Any key dismisses a notice. Redraw when the key itself changed
        // nothing visible, so the notice does not linger.
        let had_notice = self.prompt_notice.take().is_some();
        self.dispatch_prompt_action(action, effects);
        if had_notice && self.prompt_notice.is_none() {
            self.redraw(effects);
        }
    }

    fn dispatch_prompt_action(&mut self, action: Action, effects: &mut Vec<Effect>) {
        if self.is_recall_open() && self.on_recall_action(&action, effects) {
            return;
        }
        match action {
            Action::Submit => self.on_submit(effects),
            Action::CancelLine => self.cancel_line(effects),
            // Ctrl-D on an empty prompt is end-of-file, like ZLE's `exit`.
            Action::Eof => self.submit(String::from("exit"), effects),
            Action::DeleteForward if self.editor.is_empty() => {
                self.submit(String::from("exit"), effects);
            }
            Action::SuspendOrFg => {
                if self.last_meta.jobs > 0 {
                    self.submit(String::from("fg"), effects);
                }
            }
            Action::ClearScreen => self.clear_screen(effects),
            Action::OpenHistoryOverlay => self.open_overlay(OverlayKind::History, effects),
            Action::OpenDirectoryOverlay => self.open_overlay(OverlayKind::Directory, effects),
            Action::OpenFilesOverlay => self.open_files_overlay(effects),
            Action::OpenThemeOverlay => self.open_theme_overlay(effects),
            // An empty line has nothing to complete. Every command name would
            // be noise, so Tab offers what already ran in this directory.
            Action::TabComplete | Action::TabCompletePrev
                if self.editor.is_empty() && !self.menu.is_open() =>
            {
                self.open_search(OverlayKind::History, "@here ", effects);
            }
            Action::TabComplete => self.tab_complete(effects),
            Action::TabCompletePrev => {
                if self.menu.is_open() {
                    self.menu.select_prev(self.max_rows());
                    self.redraw(effects);
                } else {
                    self.start_completion(true, effects);
                }
            }
            Action::MenuAccept => self.accept_selected(effects),
            Action::MenuNext | Action::MenuPrev | Action::MenuPageDown | Action::MenuPageUp => {
                self.navigate_menu(&action);
                self.redraw(effects);
            }
            Action::Dismiss => {
                if self.menu.is_open() {
                    self.menu.close();
                } else {
                    self.ghost.clear();
                }
                self.redraw(effects);
            }
            Action::HistoryPrev => {
                if !self.open_or_step_recall_prev(effects) {
                    self.navigate_history(&action, effects);
                }
            }
            Action::HistoryNext => {
                if !self.step_recall_next(effects) {
                    self.navigate_history(&action, effects);
                }
            }
            Action::InsertChar(' ') => {
                // Abbreviations expand on Space only, never on Enter (I1).
                self.try_expand_abbr_on_space();
                self.edit(&action, effects);
            }
            Action::InsertLastArg => {
                if self.insert_last_arg() {
                    self.on_buffer_changed(effects);
                }
            }
            Action::CopyLine
            | Action::ExpandAlias
            | Action::ToggleSudo
            | Action::StepDirectory(_) => self.on_line_tool(&action, effects),
            Action::AcceptGhost | Action::AcceptGhostWord => self.accept_ghost(&action, effects),
            Action::ToggleInfoPanel => {
                self.show_info = !self.show_info;
                self.redraw(effects);
            }
            Action::OpenOutputOverlay => self.open_output_overlay(effects),
            Action::Workspace(page) => self.open_workspace(page, effects),
            Action::Retry => self.retry(effects),
            Action::ToggleFocus => {
                self.workspace.quiet = !self.workspace.quiet;
                self.menu.close();
                self.redraw(effects);
            }
            Action::OpenExamples => self.open_examples(effects),
            Action::OpenSuggestions => self.open_overlay(OverlayKind::Suggestions, effects),
            Action::OpenFailedHistory => {
                self.open_search(OverlayKind::History, "@failed ", effects);
            }
            Action::OpenActionsOverlay => self.open_overlay(OverlayKind::Actions, effects),
            Action::OpenTasksOverlay => self.open_overlay(OverlayKind::Tasks, effects),
            Action::OpenTrustOverlay => self.open_trust_overlay(effects),
            Action::Noop => {}
            other => self.edit(&other, effects),
        }
    }

    /// Sends the line, or the previous command on an empty line, to the
    /// terminal clipboard with OSC 52. The status bar confirms the request;
    /// whether it lands depends on the terminal's clipboard support.
    fn copy_line(&mut self, effects: &mut Vec<Effect>) {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let text = if self.editor.is_empty() {
            self.history.entries().last().map(String::as_str)
        } else {
            Some(self.editor.text())
        };
        self.prompt_notice = Some(match text {
            None => "Nothing to copy",
            Some(text) if text.len() > MAX_COPY_BYTES => "Too long to copy",
            Some(text) => {
                let encoded = STANDARD.encode(text);
                effects.push(Effect::WriteTerminal(
                    format!("\x1b]52;c;{encoded}\x07").into_bytes(),
                ));
                "Copied to the terminal clipboard"
            }
        });
        self.redraw(effects);
    }

    /// Keys that rewrite, copy or redirect the whole line (Alt-A, Alt-S,
    /// Alt-W and the directory steps).
    fn on_line_tool(&mut self, action: &Action, effects: &mut Vec<Effect>) {
        match *action {
            Action::CopyLine => self.copy_line(effects),
            Action::ExpandAlias => {
                if self.expand_alias() {
                    self.on_buffer_changed(effects);
                } else {
                    self.prompt_notice = Some("No alias to expand here");
                    self.redraw(effects);
                }
            }
            Action::StepDirectory(step) => self.step_directory(step, effects),
            Action::ToggleSudo if self.toggle_sudo() => self.on_buffer_changed(effects),
            _ => {}
        }
    }

    /// Replaces the alias under or before the cursor with its expansion, as
    /// one undo step. A cursor inside the alias moves to the end of the
    /// expansion; a cursor after it keeps its character. Returns whether the
    /// line changed.
    fn expand_alias(&mut self) -> bool {
        let cursor = self.editor.cursor();
        let Some((span, name)) = syntax::command_word_before(self.editor.text(), cursor) else {
            return false;
        };
        let Some(body) = self
            .names
            .alias_values
            .get(&name)
            .filter(|_| self.names.aliases.contains(&name))
            .cloned()
        else {
            return false;
        };
        if !self.editor.replace_span(span, &body) {
            return false;
        }
        if cursor > span.end {
            self.editor.set_cursor(
                cursor
                    .saturating_sub(span.end)
                    .saturating_add(span.start)
                    .saturating_add(body.len()),
            );
        }
        true
    }

    /// Handles a key while the Up-key recall list is open.
    ///
    /// Returns `true` when the key was fully handled. Otherwise recall is
    /// either still open for `Up`/`Down` to step it, or closed keeping the
    /// selected command so the key applies to it normally (`Enter` then
    /// submits exactly the visible text, I1).
    fn on_recall_action(&mut self, action: &Action, effects: &mut Vec<Effect>) -> bool {
        match action {
            Action::HistoryPrev | Action::HistoryNext | Action::Noop => false,
            Action::Dismiss | Action::CancelLine => {
                self.close_recall_cancel(effects);
                true
            }
            Action::OpenHistoryOverlay => {
                let seed = self.upgrade_recall_to_overlay(effects);
                self.open_overlay(OverlayKind::History, effects);
                if let Some(seed) = seed
                    && let Some(overlay) = self
                        .overlay
                        .as_mut()
                        .filter(|overlay| overlay.query() != seed)
                {
                    overlay.clear_query();
                    overlay.insert_str(&seed);
                    self.requery_overlay(effects);
                    self.redraw(effects);
                }
                true
            }
            _ => {
                self.close_recall_keep(effects);
                false
            }
        }
    }

    /// Applies an editing or cursor-movement action to the editor.
    pub(super) fn edit(&mut self, action: &Action, effects: &mut Vec<Effect>) {
        let before = self.editor.text().to_owned();
        let editor = &mut self.editor;
        let changed = match action {
            Action::InsertChar(ch) => {
                editor.insert_char(*ch);
                true
            }
            Action::InsertNewline => {
                editor.insert_newline();
                true
            }
            Action::Paste(text) => {
                editor.insert_str(text);
                true
            }
            Action::DeleteBackward => editor.delete_backward(),
            Action::DeleteForward => editor.delete_forward(),
            Action::DeleteWordBackward => editor.delete_word_backward(),
            Action::DeletePathSegmentBackward => editor.delete_path_segment_backward(),
            Action::KillToEnd => editor.kill_to_end(),
            Action::KillToStart => editor.kill_to_start(),
            Action::Yank => editor.yank(),
            Action::YankPop => editor.yank_pop(),
            Action::Undo => editor.undo(),
            Action::Redo => editor.redo(),
            Action::MoveLeft => editor.move_left(),
            Action::MoveRight => editor.move_right(),
            Action::MoveWordLeft => editor.move_word_left(),
            Action::MoveWordRight => editor.move_word_right(),
            Action::MoveLineStart => editor.move_line_start(),
            Action::MoveLineEnd => editor.move_line_end(),
            Action::MoveUp => editor.move_up(),
            Action::MoveDown => editor.move_down(),
            _ => false,
        };
        if !changed {
            return;
        }
        if self.editor.text() == before {
            self.on_cursor_moved(effects);
            self.redraw(effects);
        } else {
            self.on_buffer_changed(effects);
        }
    }

    /// Closes the completion menu when the cursor left the word it completes.
    pub(super) fn on_cursor_moved(&mut self, effects: &mut Vec<Effect>) {
        if !self.menu.is_open() && self.completion_ctx.is_none() {
            return;
        }
        let ctx = syntax::cursor_context(self.editor.text(), self.editor.cursor());
        let same_word = self.completion_ctx.as_ref().is_some_and(|old| {
            old.word_index == ctx.word_index && old.replace_span == ctx.replace_span
        });
        if same_word {
            return;
        }
        self.menu.close();
        self.raw_candidates.clear();
        self.completion_ctx = None;
        self.reset_package_query();
        effects.push(Effect::CancelTimer(TimerId::COMPLETION_DEBOUNCE));
        self.bump_generation(effects);
    }

    /// Bumps the generation and refreshes every buffer-derived state.
    pub(super) fn on_buffer_changed(&mut self, effects: &mut Vec<Effect>) {
        self.bump_generation(effects);
        let text = self.editor.text().to_owned();
        self.ghost.update_for_buffer(&text);
        if self.ghost.suffix_for(&text).is_none() && !text.contains('\n') {
            self.local_ghost();
        }
        if self.carapace_info.is_some()
            || self.knowledge_info.is_some()
            || self.discovery_info.is_some()
        {
            let ctx = syntax::cursor_context(&text, self.editor.cursor());
            let current_key = info_key(&ctx);
            for info in [
                &mut self.carapace_info,
                &mut self.knowledge_info,
                &mut self.discovery_info,
            ] {
                if info.as_ref().is_some_and(|(key, _)| *key != current_key) {
                    *info = None;
                }
            }
        }
        // An empty line has nothing to complete: refiltering would list every
        // command name, so the menu closes until something is typed again.
        if self.menu.is_open() && !text.is_empty() {
            let ctx = syntax::cursor_context(&text, self.editor.cursor());
            self.refilter_menu(ctx);
        } else {
            self.menu.close();
            self.raw_candidates.clear();
            self.completion_ctx = None;
            self.reset_package_query();
        }
        if !text.is_empty() {
            effects.push(Effect::SetTimer {
                id: TimerId::COMPLETION_DEBOUNCE,
                after: self.config.completion_debounce,
            });
            if !text.contains('\n') && !self.names_pending() {
                effects.push(Effect::StartQuery(QueryRequest {
                    generation: self.generation,
                    source: SourceId::Atuin,
                    kind: QueryKind::HistoryPrefix {
                        prefix: text,
                        cwd: self.last_meta.cwd.clone(),
                        limit: 1,
                    },
                }));
            }
        }
        self.redraw(effects);
    }

    pub(super) fn on_submit(&mut self, effects: &mut Vec<Effect>) {
        let text = self.editor.text();
        if !text.is_empty()
            && matches!(
                syntax::check_completeness(text),
                Completeness::Incomplete(_)
            )
        {
            self.editor.insert_newline();
            self.on_buffer_changed(effects);
            return;
        }
        let text = text.to_owned();
        self.submit(text, effects);
    }

    /// Commits `text` to scrollback and hands it to Zsh.
    pub(super) fn submit(&mut self, text: String, effects: &mut Vec<Effect>) {
        self.workspace.job_notice = None;
        let spans = syntax::highlight_with_names(&text, &self.names);
        let lines = view::format_committed_lines(&text, &spans, false);
        effects.push(Effect::Present(PresentOp::Commit(lines)));
        self.viewport_height = None;
        effects.push(Effect::WriteTerminal(BRACKETED_PASTE_OFF.to_vec()));
        effects.push(Effect::WriteTerminal(term::osc133_command_start().to_vec()));
        effects.push(Effect::WriteTerminal(
            term::osc133_command_executed().to_vec(),
        ));
        effects.push(Effect::CancelTimer(TimerId::COMPLETION_DEBOUNCE));
        self.bump_generation(effects);
        effects.push(Effect::SendShell(ShellRequest::Submit {
            text: text.clone(),
        }));
        // Capture the directory before Zsh runs the line, so `cd /tmp` is
        // attributed to the directory it ran in.
        let cwd = Some(self.last_meta.cwd.clone()).filter(|cwd| !cwd.is_empty());
        self.typo_cache.take();
        self.history.push_with_meta(HistoryEntry {
            command: text.clone(),
            cwd,
            exit_code: None,
            duration_ms: None,
            age_secs: None,
        });
        self.session.submitted_text = text;
        self.reset_prompt_state(effects);
        self.column.reset();
        self.session.begin_submit();
    }

    /// Clears the editor and every overlay, recall list, menu, and suggestion.
    ///
    /// Closing an overlay this way cancels a running file walk and reverts
    /// an uncommitted theme preview.
    pub(super) fn reset_prompt_state(&mut self, effects: &mut Vec<Effect>) {
        self.editor.reset();
        self.menu.close();
        self.ghost.clear();
        self.close_overlay(effects, true);
        self.recall = None;
        self.history.stop();
        self.completion_ctx = None;
        self.raw_candidates.clear();
        self.reset_package_query();
        self.carapace_info = None;
        self.knowledge_info = None;
        self.discovery_info = None;
        self.overlay_empty_hint = None;
        self.xray.clear_previews();
    }

    pub(super) fn cancel_line(&mut self, effects: &mut Vec<Effect>) {
        let text = self.editor.text().to_owned();
        let spans = syntax::highlight_with_names(&text, &self.names);
        let lines = view::format_committed_lines(&text, &spans, true);
        effects.push(Effect::Present(PresentOp::Commit(lines)));
        self.viewport_height = None;
        effects.push(Effect::CancelTimer(TimerId::COMPLETION_DEBOUNCE));
        self.bump_generation(effects);
        self.reset_prompt_state(effects);
        effects.push(Effect::WriteTerminal(term::osc133_prompt_start().to_vec()));
        self.open_viewport(None, effects);
    }

    pub(super) fn clear_screen(&mut self, effects: &mut Vec<Effect>) {
        if self.viewport_height.take().is_some() {
            effects.push(Effect::Present(PresentOp::Close));
        }
        effects.push(Effect::WriteTerminal(CLEAR_SCREEN.to_vec()));
        self.cursor_anchor = Some(CursorPos { row: 0, col: 0 });
        self.open_viewport(self.cursor_anchor, effects);
    }

    /// Opens the viewport at `anchor`, or below the presenter's current
    /// cursor when `None` (after a committed line moved it).
    pub(super) fn open_viewport(&mut self, anchor: Option<CursorPos>, effects: &mut Vec<Effect>) {
        self.refresh_view();
        let height = self.view_cache.desired_height;
        effects.push(Effect::Present(PresentOp::Open { height, anchor }));
        effects.push(Effect::Present(PresentOp::Draw));
        self.viewport_height = Some(height);
    }

    pub(super) fn navigate_history(&mut self, action: &Action, effects: &mut Vec<Effect>) {
        let next = match action {
            Action::HistoryPrev => self.history.older(self.editor.text()),
            _ => self.history.newer(),
        };
        let Some(text) = next else {
            return;
        };
        self.editor.set_text(text);
        self.menu.close();
        self.ghost.clear();
        self.completion_ctx = None;
        self.raw_candidates.clear();
        self.reset_package_query();
        self.bump_generation(effects);
        self.redraw(effects);
    }

    pub(super) fn accept_ghost(&mut self, action: &Action, effects: &mut Vec<Effect>) {
        let text = self.editor.text();
        let insert = match action {
            Action::AcceptGhostWord => self.ghost.next_word_for(text),
            _ => self.ghost.suffix_for(text),
        }
        .map(str::to_owned);
        let Some(insert) = insert else {
            return;
        };
        self.editor.move_line_end();
        self.editor.insert_str(&insert);
        self.on_buffer_changed(effects);
    }
}
