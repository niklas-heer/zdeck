//! Drawer overlays (`Ctrl-R` history, `Alt-C` directories, `Ctrl-T` files,
//! `F2` themes, `Alt-O` last output): open, close, filter input, acceptance,
//! provider re-queries, streamed file batches, and live theme preview.

use super::{DIRECTORY_LIMIT, Deck, FILE_WALK_LIMIT, HISTORY_SEARCH_LIMIT};
use crate::output::{CAPTURE_DISABLED_HINT, IN_QUOTES_HINT};
use crate::overlay::directories::{note_visit, recent_directories};
use crate::overlay::{FileSeed, HistoryPlace, OverlayAccept, OverlayState, file_seed};
use crate::proto::{
    Action, ByteSpan, Effect, FileEntry, Generation, HistoryEntry, Mode, OverlayKind, QueryKind,
    QueryRequest, QuoteState, SourceId,
};
use crate::{syntax, view};

/// Hint shown by the `F2` picker when the configuration lists no themes.
const NO_THEMES_HINT: &str = "no themes available";
/// Hint shown by the `Ctrl-T` picker when the file walk fails.
const FILE_WALK_FAILED_HINT: &str = "file walk failed";

impl Deck {
    pub(super) fn on_overlay_action(&mut self, action: Action, effects: &mut Vec<Effect>) {
        if self.special_overlay_action(&action, effects) {
            return;
        }
        let max = self.max_rows();
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        let moved_from = matches!(
            action,
            Action::MenuNext | Action::MenuPrev | Action::MenuPageDown | Action::MenuPageUp
        )
        .then(|| overlay.selected());
        let previewed = overlay.selected_theme().map(str::to_owned);
        // The trust review has no filter: typed keys must never reach it.
        if overlay.kind() == OverlayKind::Trust
            && matches!(
                action,
                Action::InsertChar(_)
                    | Action::Paste(_)
                    | Action::DeleteBackward
                    | Action::KillToStart
                    | Action::OverlayToggleMark
            )
        {
            return;
        }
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
            Action::OverlayToggleMark if overlay.kind() == OverlayKind::Themes => {
                let position = self.config.status_bar.position;
                self.bar_before_preview.get_or_insert(position);
                self.config.status_bar.position = position.next();
            }
            Action::OverlayToggleMark => {
                if !overlay.toggle_mark(max) {
                    return;
                }
            }
            Action::PrepareOutputCommand => {
                let location = overlay
                    .selected_output()
                    .filter(|token| token.kind != crate::OutputTokenKind::HexId)
                    .map(|token| token.value.clone());
                if let Some(command) = self.output_command() {
                    if location.is_some() {
                        self.workspace.prepare_editor(&command, location);
                    }
                    self.close_overlay(effects, false);
                    self.editor.set_text(command);
                    self.on_buffer_changed(effects);
                }
                return;
            }
            Action::MenuAccept | Action::Submit => {
                self.accept_overlay(effects);
                return;
            }
            Action::Dismiss | Action::CancelLine => self.close_overlay(effects, true),
            _ => return,
        }
        self.settle_selection(moved_from, effects);
        self.preview_selected_theme(previewed.as_deref(), effects);
        self.redraw(effects);
    }

    fn special_overlay_action(&mut self, action: &Action, effects: &mut Vec<Effect>) -> bool {
        let Some(overlay) = self.overlay.as_mut() else {
            return true;
        };
        self.workspace.copy_hint = None;
        if self.workspace.form.is_some() {
            self.form_input(action, effects);
            return true;
        }
        if matches!(
            action,
            Action::CopyOutput | Action::VisitOutput | Action::BrowseOutput
        ) {
            self.extra_output_action(action, effects);
            return true;
        }
        if *action == Action::SaveOutput
            && overlay.page == Some(crate::WorkspacePage::Workflows)
            && let Some(save) = overlay
                .selected_task()
                .and_then(super::workspace::patterns::save)
        {
            self.close_overlay(effects, false);
            self.editor.set_text(save);
            self.on_buffer_changed(effects);
            self.redraw(effects);
            return true;
        }
        if overlay.page == Some(crate::WorkspacePage::Runs)
            && matches!(
                action,
                Action::MenuAccept | Action::Submit | Action::PinOutput | Action::SaveOutput
            )
        {
            self.select_run(action, effects);
            return true;
        }
        if *action == Action::Retry
            && (overlay.kind() == OverlayKind::Output
                || overlay.page == Some(crate::WorkspacePage::Problems))
        {
            self.retry(effects);
            return true;
        }
        false
    }

    fn settle_selection(&mut self, moved_from: Option<usize>, effects: &mut Vec<Effect>) {
        if self.workspace.transitions
            && !self.workspace.quiet
            && !self.config.low_distraction
            && let Some(previous) = moved_from
            && self
                .overlay
                .as_ref()
                .is_some_and(|o| o.selected() != previous)
        {
            self.workspace.accent_steps = 2;
            self.schedule_settle(effects);
        }
    }

    /// Emits [`Effect::PreviewTheme`] when the `Themes` selection moved away from `before`.
    fn preview_selected_theme(&self, before: Option<&str>, effects: &mut Vec<Effect>) {
        let after = self.overlay.as_ref().and_then(OverlayState::selected_theme);
        if let Some(name) = after.filter(|name| Some(*name) != before) {
            effects.push(Effect::PreviewTheme(name.to_owned()));
        }
    }

    /// Accepts the highlighted overlay row, closes the overlay, and applies the result.
    fn accept_overlay(&mut self, effects: &mut Vec<Effect>) {
        if !self.workspace.forms.is_empty() && self.start_form(effects) {
            return;
        }
        let Some(overlay) = self.overlay.as_ref() else {
            return;
        };
        let kind = overlay.kind();
        let accepted = overlay.accept();
        // An early Enter cannot select an unseen task or dismiss a pending search.
        if matches!(
            kind,
            OverlayKind::Tasks | OverlayKind::Suggestions | OverlayKind::Actions
        ) && accepted.is_none()
        {
            return;
        }
        if overlay.page == Some(crate::WorkspacePage::Problems)
            && let Some(OverlayAccept::ReplaceBuffer(command)) = &accepted
        {
            self.workspace.prepare_problem(
                command,
                overlay
                    .selected_task()
                    .and_then(|task| task.description.as_deref()),
                &self.config.output_editor,
            );
        }
        if kind == OverlayKind::Tasks {
            self.xray.set_task(overlay.selected_task().cloned());
        }
        // Accepting nothing from the theme picker must not leave a preview applied.
        self.close_overlay(effects, accepted.is_none());
        match accepted {
            Some(OverlayAccept::Navigate(action)) => {
                self.on_prompt_action(action, effects);
                return;
            }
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
            Some(OverlayAccept::InsertAtCursor(text)) => {
                self.insert_overlay_text(None, &text, effects);
            }
            Some(OverlayAccept::ReplaceSpan { span, text }) => {
                self.insert_overlay_text(Some(span), &text, effects);
            }
            Some(OverlayAccept::CommitTheme(name)) => {
                self.config.active_theme.clone_from(&name);
                effects.push(Effect::CommitTheme(name));
            }
            Some(OverlayAccept::ResolveTrust { id, decision }) => {
                self.resolve_trust(id, decision, effects);
            }
            None => {}
        }
        self.redraw(effects);
    }

    /// Inserts accepted overlay text as one undoable edit, never submitting.
    ///
    /// With `span`, the seed word is replaced; otherwise the text goes in at the
    /// cursor, preceded by a space when it would otherwise join the previous word.
    /// A trailing space is added unless whitespace already follows.
    fn insert_overlay_text(
        &mut self,
        span: Option<ByteSpan>,
        text: &str,
        effects: &mut Vec<Effect>,
    ) {
        let cursor = self.editor.cursor();
        let span = span.unwrap_or(ByteSpan {
            start: cursor,
            end: cursor,
        });
        let buffer = self.editor.text();
        let (Some(before), Some(after)) = (buffer.get(..span.start), buffer.get(span.end..)) else {
            return;
        };
        let lead = span.is_empty()
            && before
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_whitespace());
        let trail = !after.chars().next().is_some_and(char::is_whitespace);
        let mut insert = String::with_capacity(text.len().saturating_add(2));
        if lead {
            insert.push(' ');
        }
        insert.push_str(text);
        if trail {
            insert.push(' ');
        }
        if self.editor.replace_span(span, &insert) {
            self.on_buffer_changed(effects);
        }
    }

    /// Closes the open overlay, if any, and invalidates its in-flight queries.
    ///
    /// Closing a `Files` overlay cancels the streaming walk with
    /// [`Effect::CancelSource`]. Closing a `Themes` overlay with `revert_theme`
    /// restores the theme active before previewing. The generation bump drops
    /// late provider replies so they never surface as ghost suggestions.
    pub(super) fn close_overlay(&mut self, effects: &mut Vec<Effect>, revert_theme: bool) {
        let Some(overlay) = self.overlay.take() else {
            return;
        };
        if self.workspace.accent_steps > 0 {
            effects.push(Effect::CancelTimer(crate::TimerId::PICKER_SETTLE));
        }
        self.workspace.reset_picker();
        self.overlay_empty_hint = None;
        if let Some(position) = self.bar_before_preview.take()
            && revert_theme
        {
            self.config.status_bar.position = position;
        }
        match overlay.kind() {
            OverlayKind::Files => effects.push(Effect::CancelSource(SourceId::Files)),
            OverlayKind::Themes if revert_theme => effects.push(Effect::RevertTheme),
            OverlayKind::History
            | OverlayKind::Directory
            | OverlayKind::Actions
            | OverlayKind::Themes
            | OverlayKind::Output
            | OverlayKind::Suggestions
            | OverlayKind::Tasks
            | OverlayKind::Trust => {}
        }
        self.bump_generation(effects);
    }

    /// Re-issues the overlay's provider query for its edited filter text,
    /// keeping the local filter for instant feedback meanwhile.
    ///
    /// The `Files` and `Themes` overlays filter locally only: re-querying would
    /// restart the file walk on every keystroke.
    pub(super) fn requery_overlay(&mut self, effects: &mut Vec<Effect>) {
        let Some(kind) = self.overlay.as_ref().map(OverlayState::kind) else {
            return;
        };
        if let Some(o) = self
            .overlay
            .as_mut()
            .filter(|o| o.page == Some(crate::WorkspacePage::Ask))
        {
            o.wait_for_rows();
            self.bump_generation(effects);
            return;
        }
        if matches!(
            kind,
            OverlayKind::Files
                | OverlayKind::Actions
                | OverlayKind::Themes
                | OverlayKind::Output
                | OverlayKind::Suggestions
                | OverlayKind::Tasks
                | OverlayKind::Trust
        ) {
            return;
        }
        // Typing a filter word only re-filters locally until it completes;
        // the in-flight reply for unchanged text and filters stays valid.
        if kind == OverlayKind::History
            && !self
                .overlay
                .as_mut()
                .is_some_and(OverlayState::note_history_request)
        {
            return;
        }
        self.bump_generation(effects);
        if let Some((source, kind)) = self.overlay_query() {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source,
                kind,
            }));
        }
    }

    /// Provider and query for an overlay with filter text `query`, or `None`
    /// for overlays filled from local state (the `F2` theme picker).
    ///
    /// `Ctrl-R` sends only the search text; `@` filter words travel as
    /// structured fields so the provider never searches for them literally.
    fn overlay_query(&self) -> Option<(SourceId, QueryKind)> {
        let overlay = self.overlay.as_ref()?;
        let request = match overlay.kind() {
            OverlayKind::History => {
                let parsed = overlay.history_query();
                (
                    SourceId::Atuin,
                    QueryKind::HistorySearch {
                        query: parsed.text.clone(),
                        cwd: self.last_meta.cwd.clone(),
                        cwd_only: parsed.place == HistoryPlace::Here
                            && !self.last_meta.cwd.is_empty(),
                        exit: parsed.exit,
                        limit: HISTORY_SEARCH_LIMIT,
                    },
                )
            }
            OverlayKind::Directory => (
                SourceId::Zoxide,
                QueryKind::Directories {
                    query: overlay.query().to_owned(),
                    limit: DIRECTORY_LIMIT,
                },
            ),
            OverlayKind::Tasks => {
                if !self.config.task_picker_enabled {
                    return None;
                }
                (
                    SourceId::Plugin,
                    QueryKind::ProjectTasks {
                        cwd: self.last_meta.cwd.clone(),
                    },
                )
            }
            OverlayKind::Files => (
                SourceId::Files,
                QueryKind::FileWalk {
                    root: self.last_meta.cwd.clone(),
                    limit: FILE_WALK_LIMIT,
                },
            ),
            OverlayKind::Actions
            | OverlayKind::Suggestions
            | OverlayKind::Themes
            | OverlayKind::Output
            | OverlayKind::Trust => return None,
        };
        Some(request)
    }

    pub(super) fn open_overlay(&mut self, kind: OverlayKind, effects: &mut Vec<Effect>) {
        self.open_search(kind, "", effects);
    }

    /// Opens a search overlay. For history, `filter` (such as `"@failed "`)
    /// starts the search as if typed, so it narrows the list and stays
    /// editable; the prompt draft is then left out of the search.
    pub(super) fn open_search(
        &mut self,
        kind: OverlayKind,
        filter: &str,
        effects: &mut Vec<Effect>,
    ) {
        match kind {
            OverlayKind::Files => return self.open_files_overlay(effects),
            OverlayKind::Themes => return self.open_theme_overlay(effects),
            OverlayKind::Output => return self.open_output_overlay(effects),
            OverlayKind::Actions
            | OverlayKind::History
            | OverlayKind::Directory
            | OverlayKind::Suggestions
            | OverlayKind::Tasks => {}
            OverlayKind::Trust => return,
        }
        if !self.prepare_overlay(effects) {
            return;
        }
        let mut overlay = if kind == OverlayKind::Actions {
            self.hints.actions_discovered = true;
            OverlayState::actions(self.recommended_actions(), &self.config.key_aliases)
        } else if kind == OverlayKind::Suggestions {
            let mut list = OverlayState::new(kind);
            list.set_tasks(self.suggestions(), false);
            list
        } else if kind == OverlayKind::Tasks {
            self.hints.tasks_discovered = true;
            OverlayState::tasks(self.config.task_picker_enabled)
        } else {
            OverlayState::new(kind)
        };
        if kind == OverlayKind::Directory {
            let cwd = self.last_meta.cwd.as_str();
            overlay.set_recent_directories(
                recent_directories(&self.recent_dirs, cwd, DIRECTORY_LIMIT),
                cwd,
            );
        }
        if kind == OverlayKind::History {
            overlay.set_history_cwd(&self.last_meta.cwd);
            if filter.is_empty() {
                overlay.seed_history(self.editor.text(), self.local_history_entries());
            } else {
                overlay.seed_history("", self.local_history_entries());
                overlay.insert_str(filter);
            }
            overlay.note_history_request();
        }
        self.overlay = Some(overlay);
        let request = self.overlay_query();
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

    /// Opens the `Ctrl-T` file picker and starts the streaming walk.
    ///
    /// When the word ending at the cursor looks like a path (`src/de`), the walk
    /// starts in its directory, its file-name part becomes the filter, and the
    /// accepted paths replace the word.
    pub(super) fn open_files_overlay(&mut self, effects: &mut Vec<Effect>) {
        if !self.prepare_overlay(effects) {
            return;
        }
        let seeded = file_seed(self.editor.text(), self.editor.cursor())
            .and_then(|seed| self.walk_root(&seed).map(|root| (seed, root)));
        let root = seeded
            .as_ref()
            .map_or_else(|| self.last_meta.cwd.clone(), |(_, root)| root.clone());
        self.bump_generation(effects);
        let generation = self.generation;
        self.workspace.root.clone_from(&root);
        self.overlay = Some(OverlayState::files(
            generation,
            seeded.as_ref().map(|(seed, _)| seed),
        ));
        effects.push(Effect::StartQuery(QueryRequest {
            generation,
            source: SourceId::Files,
            kind: QueryKind::FileWalk {
                root,
                limit: FILE_WALK_LIMIT,
            },
        }));
        self.redraw(effects);
    }

    /// Opens the `F2` theme picker with the active theme preselected.
    pub(super) fn open_theme_overlay(&mut self, effects: &mut Vec<Effect>) {
        if !self.prepare_overlay(effects) {
            return;
        }
        let mut overlay =
            OverlayState::themes(&self.config.available_themes, &self.config.active_theme);
        if self.config.available_themes.is_empty() {
            overlay.set_empty_hint(Some(NO_THEMES_HINT.to_owned()));
        }
        self.overlay = Some(overlay);
        self.bump_generation(effects);
        self.redraw(effects);
    }

    fn extra_output_action(&mut self, action: &Action, effects: &mut Vec<Effect>) {
        use crate::OutputTokenKind;
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let Some(token) = self
            .overlay
            .as_ref()
            .and_then(OverlayState::selected_output)
        else {
            return;
        };
        let raw = token.value.as_str();
        if raw.len() > 4096 || crate::output::sensitive_script(raw) {
            return;
        }
        let Some(word) = crate::output::quote_literal_word(raw) else {
            return;
        };
        let command = match (action, token.kind) {
            (Action::CopyOutput, _) => {
                // A gesture is required. Only copy tokens present in redacted
                // lines, so a value beside a credential key cannot escape.
                if self.workspace.detail.iter().any(|line| line.contains(raw)) {
                    let encoded = STANDARD.encode(raw);
                    effects.push(Effect::WriteTerminal(
                        format!("\x1b]52;c;{encoded}\x07").into_bytes(),
                    ));
                    self.workspace.copy_hint = Some("Clipboard request sent · Esc close");
                } else {
                    self.workspace.copy_hint =
                        Some("Copy unavailable for private or hidden output");
                }
                self.redraw(effects);
                return;
            }
            (Action::BrowseOutput, OutputTokenKind::Url)
                if raw.starts_with("https://") || raw.starts_with("http://") =>
            {
                let opener = if cfg!(target_os = "macos") {
                    "open"
                } else {
                    "xdg-open"
                };
                format!("{opener} {word}")
            }
            (Action::VisitOutput, OutputTokenKind::Path) => {
                if raw.starts_with('/') {
                    format!("cd -- {word}")
                } else {
                    format!("cd -- ./{word}")
                }
            }
            _ => return,
        };
        self.close_overlay(effects, false);
        self.editor.set_text(command);
        self.on_buffer_changed(effects);
        self.redraw(effects);
    }

    /// Preview and acceptance use the same validated command.
    pub(super) fn output_command(&self) -> Option<String> {
        let token = self.overlay.as_ref()?.selected_output()?;
        crate::output::action_command(token, &self.config.output_editor)
    }

    /// Opens the `Alt-O` / `Ctrl-O` picker over tokens from the last command's output.
    ///
    /// Tokens are extracted here, lazily, never while the command runs. The list
    /// is empty with a hint when capture is disabled, no command ran yet, the
    /// output came from a full-screen app, or the cursor sits inside an open
    /// quote, where inserting bare words would break the quoting.
    pub(super) fn open_output_overlay(&mut self, effects: &mut Vec<Effect>) {
        if !self.prepare_overlay(effects) {
            return;
        }
        let in_quotes = syntax::cursor_context(self.editor.text(), self.editor.cursor()).in_quotes
            != QuoteState::None;
        let overlay = if !self.config.output_capture {
            OverlayState::output(Vec::new(), false, Some(CAPTURE_DISABLED_HINT.to_owned()))
        } else if in_quotes {
            OverlayState::output(Vec::new(), false, Some(IN_QUOTES_HINT.to_owned()))
        } else {
            let failed = self.workspace.archive.failed(&self.last_meta.cwd);
            let restored = self
                .workspace
                .resumed
                .as_ref()
                .filter(|visit| failed.is_some_and(|run| run.id == visit.id));
            let original = failed.filter(|run| {
                restored.is_some() || (self.last_exit != 0 && run.command == self.submitted_text())
            });
            let output = original.map_or(&self.output, |r| &r.capture);
            self.workspace.output_id = original.map(|r| r.id);
            if !self.workspace.private {
                self.workspace.detail = output.safe_lines();
            }
            let extraction = output.extract_tokens();
            let hint = extraction.empty_hint().map(str::to_owned);
            let truncated = extraction.capture_truncated || extraction.token_limit_reached;
            let mut picker = OverlayState::output(extraction.tokens, truncated, hint);
            if let Some(key) = restored.and_then(|visit| visit.token.as_deref()) {
                picker.select_value(key);
            } else if self.last_exit != 0 {
                picker.focus_location();
            }
            self.hints.output_hint = false;
            picker
        };
        self.overlay = Some(overlay);
        self.bump_generation(effects);
        self.redraw(effects);
    }

    /// Applies one streamed `Ctrl-T` batch issued under `generation`.
    ///
    /// Batches match the overlay's open generation rather than the live typing
    /// generation, so local filtering never drops the walk. Batches for a closed
    /// or reopened picker are ignored.
    pub(super) fn on_files_reply(
        &mut self,
        generation: Generation,
        entries: Vec<FileEntry>,
        done: bool,
        truncated: bool,
        effects: &mut Vec<Effect>,
    ) {
        if self.session.mode() != Mode::Prompt {
            return;
        }
        let Some(overlay) = self.files_overlay_for(generation) else {
            return;
        };
        overlay.append_files(entries, done, truncated);
        self.redraw(effects);
    }

    /// Stops the `Ctrl-T` loading indicator after a failed walk and explains the empty list.
    pub(super) fn on_files_error(&mut self, generation: Generation, effects: &mut Vec<Effect>) {
        let Some(overlay) = self.files_overlay_for(generation) else {
            return;
        };
        overlay.finish_loading();
        overlay.set_empty_hint(Some(FILE_WALK_FAILED_HINT.to_owned()));
        self.redraw_if_prompt(effects);
    }

    /// Returns the open `Files` overlay when its walk was issued under `generation`.
    fn files_overlay_for(&mut self, generation: Generation) -> Option<&mut OverlayState> {
        self.overlay.as_mut().filter(|overlay| {
            overlay.kind() == OverlayKind::Files && overlay.open_generation() == generation
        })
    }

    /// Closes the completion menu and any open overlay before opening a new one.
    ///
    /// Returns `false` when the terminal is too short to show a drawer.
    pub(super) fn prepare_overlay(&mut self, effects: &mut Vec<Effect>) -> bool {
        if self.size.rows < view::MIN_ROWS_FOR_DRAWER {
            return false;
        }
        self.close_overlay(effects, true);
        self.menu.close();
        self.overlay_empty_hint = None;
        true
    }

    /// Resolves a seed's typed root against the shell's working directory and home.
    ///
    /// Returns `None` for `~/` roots when the home directory is unknown.
    fn walk_root(&self, seed: &FileSeed) -> Option<String> {
        let cwd = self.last_meta.cwd.as_str();
        let root = seed.root.as_str();
        if root.is_empty() {
            return Some(cwd.to_owned());
        }
        if root.starts_with('/') {
            return Some(root.to_owned());
        }
        if let Some(rest) = root.strip_prefix('~') {
            let home = self.config.home.as_deref()?;
            return Some(format!("{}{rest}", home.trim_end_matches('/')));
        }
        Some(format!("{}/{root}", cwd.trim_end_matches('/')))
    }

    /// Records a visit to the shell's working directory for the built-in
    /// `Alt-C` list.
    ///
    /// Call it for every reported directory, and seed earlier sessions'
    /// directories oldest first. Repeats of the newest visit, relative paths,
    /// and paths with control characters are ignored; the log stays bounded.
    pub(super) fn note_directory(&mut self, cwd: &str) {
        note_visit(&mut self.recent_dirs, cwd);
    }

    /// Converts local Zsh/session history into newest-first overlay entries.
    ///
    /// Commands run in this session keep their recorded directory and exit
    /// status, so `@here` and `@failed` work without Atuin. Lines seeded from
    /// the shell's history file carry no metadata and never match a filter.
    pub(super) fn local_history_entries(&self) -> Vec<HistoryEntry> {
        self.runs
            .iter()
            .rev()
            .chain(
                self.history
                    .records()
                    .iter()
                    .rev()
                    .filter(|entry| entry.duration_ms.is_none()),
            )
            .filter(|record| !record.command.is_empty())
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deck::HISTORY_SEARCH_LIMIT;
    use crate::proto::{
        DeckConfig, Event, HistoryExit, QueryData, QueryReply, Seq, ShellFrame, ShellMeta, Size,
    };

    const NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8";

    fn marker(body: &str) -> Vec<u8> {
        format!("\x1b]7734;{NONCE};{body}\x07").into_bytes()
    }

    fn booted(config: DeckConfig) -> Deck {
        let config = DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: false,
            home: Some("/home/me".into()),
            ..config
        };
        let mut deck = Deck::new(config, Size::new(80, 24));
        let mut fx = Vec::new();
        deck.handle(
            Event::Shell(ShellFrame::State(ShellMeta {
                seq: Seq(1),
                cwd: "/home/me/work".into(),
                ..ShellMeta::default()
            })),
            &mut fx,
        );
        deck.handle(Event::Pty(marker("end;1;0;1000.000000")), &mut fx);
        deck.handle(Event::Pty(marker("ready;1")), &mut fx);
        deck.handle(
            Event::Shell(ShellFrame::Sync {
                typeahead: Vec::new(),
            }),
            &mut fx,
        );
        deck.handle(Event::Stdin(b"\x1b[5;1R".to_vec()), &mut fx);
        assert_eq!(deck.mode(), Mode::Prompt);
        deck
    }

    fn act(deck: &mut Deck, action: Action) -> Vec<Effect> {
        let mut fx = Vec::new();
        deck.on_overlay_action(action, &mut fx);
        fx
    }

    fn typed(deck: &mut Deck, text: &str) -> Vec<Effect> {
        text.chars()
            .flat_map(|ch| act(deck, Action::InsertChar(ch)))
            .collect()
    }

    fn file(path: &str) -> FileEntry {
        FileEntry {
            path: path.into(),
            is_dir: false,
        }
    }

    fn file_walks(fx: &[Effect]) -> Vec<(Generation, String)> {
        fx.iter()
            .filter_map(|effect| match effect {
                Effect::StartQuery(QueryRequest {
                    generation,
                    kind: QueryKind::FileWalk { root, .. },
                    ..
                }) => Some((*generation, root.clone())),
                _ => None,
            })
            .collect()
    }

    fn open_files(deck: &mut Deck) -> (Generation, String) {
        let mut fx = Vec::new();
        deck.open_files_overlay(&mut fx);
        let walks = file_walks(&fx);
        assert_eq!(walks.len(), 1);
        walks[0].clone()
    }

    fn reply(deck: &mut Deck, generation: Generation, paths: &[&str], done: bool) {
        let mut fx = Vec::new();
        let entries = paths.iter().map(|p| file(p)).collect();
        deck.on_files_reply(generation, entries, done, false, &mut fx);
    }

    fn themes_config() -> DeckConfig {
        DeckConfig {
            available_themes: vec![
                ("nord".into(), "cool".into()),
                ("dracula".into(), "dark".into()),
                ("solarized".into(), "light".into()),
            ],
            active_theme: "dracula".into(),
            ..DeckConfig::default()
        }
    }

    #[test]
    fn files_overlay_walks_cwd_and_filters_locally_while_streaming() {
        let mut deck = booted(DeckConfig::default());
        let (generation, root) = open_files(&mut deck);
        assert_eq!(root, "/home/me/work");
        assert_eq!(deck.overlay().unwrap().open_generation(), generation);

        let fx = typed(&mut deck, "ma");
        assert!(
            file_walks(&fx).is_empty(),
            "typing must not restart the walk"
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::CancelQueries { .. })));

        reply(&mut deck, generation, &["src/main.rs", "README.md"], false);
        reply(
            &mut deck,
            Generation(generation.0.wrapping_sub(1)),
            &["stale.ma"],
            true,
        );
        reply(&mut deck, generation, &["Makefile"], true);
        let overlay = deck.overlay().unwrap();
        assert_eq!(overlay.file_entries().len(), 3);
        assert!(!overlay.is_loading());
    }

    #[test]
    fn files_overlay_close_cancels_the_walk_and_ignores_late_batches() {
        let mut deck = booted(DeckConfig::default());
        let (generation, _) = open_files(&mut deck);
        let fx = act(&mut deck, Action::Dismiss);
        assert!(fx.contains(&Effect::CancelSource(SourceId::Files)));
        assert!(deck.overlay().is_none());
        reply(&mut deck, generation, &["late.rs"], true);
        assert!(deck.overlay().is_none());
    }

    #[test]
    fn files_overlay_accept_inserts_quoted_path_without_submitting() {
        let mut deck = booted(DeckConfig::default());
        deck.editor.set_text("rm");
        let (generation, _) = open_files(&mut deck);
        reply(&mut deck, generation, &["-rf", "my file"], true);
        let fx = act(&mut deck, Action::Submit);
        assert!(fx.contains(&Effect::CancelSource(SourceId::Files)));
        assert!(!fx.iter().any(|e| matches!(e, Effect::SendShell(_))));
        assert_eq!(deck.editor.text(), "rm ./-rf ");
        assert_eq!(deck.mode(), Mode::Prompt);
        assert!(deck.editor.undo());
        assert_eq!(deck.editor.text(), "rm");
    }

    #[test]
    fn files_overlay_inserts_marked_paths_joined_by_spaces() {
        let mut deck = booted(DeckConfig::default());
        deck.editor.set_text("cat ");
        let (generation, _) = open_files(&mut deck);
        reply(&mut deck, generation, &["b.txt", "a b.txt", "c.txt"], true);
        typed(&mut deck, "txt");
        // Ranked shorter-first: b.txt, c.txt, a b.txt.
        act(&mut deck, Action::OverlayToggleMark);
        act(&mut deck, Action::MenuNext);
        act(&mut deck, Action::OverlayToggleMark);
        act(&mut deck, Action::Submit);
        assert_eq!(deck.editor.text(), "cat 'a b.txt' b.txt ");
    }

    #[test]
    fn files_overlay_seeded_from_path_prefix_replaces_the_word() {
        let mut deck = booted(DeckConfig::default());
        deck.editor.set_text("vim src/de");
        let (generation, root) = open_files(&mut deck);
        assert_eq!(root, "/home/me/work/src/");
        assert_eq!(deck.overlay().unwrap().query(), "de");
        reply(&mut deck, generation, &["deck.rs", "lib.rs"], true);
        act(&mut deck, Action::Submit);
        assert_eq!(deck.editor.text(), "vim src/deck.rs ");

        deck.editor.set_text("ls ~/Doc");
        let (_, root) = open_files(&mut deck);
        assert_eq!(root, "/home/me/");
    }

    #[test]
    fn files_walk_error_stops_loading_with_a_hint() {
        let mut deck = booted(DeckConfig::default());
        let (generation, _) = open_files(&mut deck);
        let mut fx = Vec::new();
        deck.on_files_error(generation, &mut fx);
        let overlay = deck.overlay().unwrap();
        assert!(!overlay.is_loading());
        assert_eq!(overlay.empty_hint(), Some(FILE_WALK_FAILED_HINT));
    }

    #[test]
    fn theme_overlay_previews_commits_and_reverts() {
        let mut deck = booted(themes_config());
        let mut fx = Vec::new();
        deck.open_theme_overlay(&mut fx);
        assert!(!fx.iter().any(|e| matches!(e, Effect::StartQuery(_))));
        assert_eq!(deck.overlay().unwrap().selected_theme(), Some("dracula"));

        let fx = act(&mut deck, Action::MenuNext);
        assert!(fx.contains(&Effect::PreviewTheme("solarized".into())));
        let fx = act(&mut deck, Action::Submit);
        assert!(fx.contains(&Effect::CommitTheme("solarized".into())));
        assert!(!fx.contains(&Effect::RevertTheme));
        assert_eq!(deck.config.active_theme, "solarized");

        let mut fx = Vec::new();
        deck.open_theme_overlay(&mut fx);
        assert_eq!(deck.overlay().unwrap().selected_theme(), Some("solarized"));
        act(&mut deck, Action::MenuPrev);
        let fx = act(&mut deck, Action::Dismiss);
        assert_eq!(fx.first(), Some(&Effect::RevertTheme));
        assert!(!fx.iter().any(|e| matches!(e, Effect::CommitTheme(_))));
    }

    #[test]
    fn theme_overlay_previews_on_filter_and_reverts_on_empty_accept() {
        let mut deck = booted(themes_config());
        let mut fx = Vec::new();
        deck.open_theme_overlay(&mut fx);
        let fx = typed(&mut deck, "nor");
        assert_eq!(
            fx.iter()
                .filter(|e| matches!(e, Effect::PreviewTheme(_)))
                .collect::<Vec<_>>(),
            vec![&Effect::PreviewTheme("nord".into())]
        );
        typed(&mut deck, "zzz");
        let fx = act(&mut deck, Action::Submit);
        assert!(fx.contains(&Effect::RevertTheme));
        assert!(deck.overlay().is_none());
    }

    #[test]
    fn empty_theme_list_shows_a_hint() {
        let mut deck = booted(DeckConfig::default());
        let mut fx = Vec::new();
        deck.open_theme_overlay(&mut fx);
        assert_eq!(deck.overlay().unwrap().empty_hint(), Some(NO_THEMES_HINT));
    }

    fn history_searches(fx: &[Effect]) -> Vec<(Generation, QueryKind)> {
        fx.iter()
            .filter_map(|effect| match effect {
                Effect::StartQuery(QueryRequest {
                    generation,
                    kind: kind @ QueryKind::HistorySearch { .. },
                    ..
                }) => Some((*generation, kind.clone())),
                _ => None,
            })
            .collect()
    }

    fn record(command: &str, cwd: &str, exit_code: i32) -> HistoryEntry {
        HistoryEntry {
            command: command.into(),
            cwd: Some(cwd.into()),
            exit_code: Some(exit_code),
            duration_ms: None,
            age_secs: None,
        }
    }

    fn history_reply(deck: &mut Deck, generation: Generation, entries: Vec<HistoryEntry>) {
        let mut fx = Vec::new();
        deck.handle(
            Event::Query(QueryReply {
                generation,
                source: SourceId::Atuin,
                outcome: Ok(QueryData::History(entries)),
            }),
            &mut fx,
        );
    }

    fn visible(deck: &Deck) -> Vec<String> {
        let overlay = deck.overlay().unwrap();
        overlay
            .visible_indices()
            .iter()
            .map(|&raw| overlay.history_entries()[raw].command.clone())
            .collect()
    }

    #[test]
    fn history_filters_reach_the_provider_as_fields_not_text() {
        let mut deck = booted(DeckConfig::default());
        let mut fx = Vec::new();
        deck.open_overlay(OverlayKind::History, &mut fx);
        let fx = typed(&mut deck, "make @failed");
        let (_, last) = history_searches(&fx).pop().unwrap();
        assert_eq!(
            last,
            QueryKind::HistorySearch {
                query: "make".into(),
                cwd: "/home/me/work".into(),
                cwd_only: false,
                exit: HistoryExit::Failure,
                limit: HISTORY_SEARCH_LIMIT,
            }
        );
        assert!(
            history_searches(&fx)
                .iter()
                .all(|(_, kind)| !matches!(kind, QueryKind::HistorySearch { query, .. } if query.contains('@'))),
            "filter words must never reach the provider as text"
        );

        // A space and a half-typed filter word keep the in-flight reply valid.
        let before = deck.generation;
        let fx = typed(&mut deck, " @her");
        assert_eq!(history_searches(&fx), []);
        assert_eq!(deck.generation, before);

        let fx = typed(&mut deck, "e");
        let searches = history_searches(&fx);
        assert!(matches!(
            searches.as_slice(),
            [(_, QueryKind::HistorySearch { query, cwd_only: true, exit: HistoryExit::Failure, .. })]
                if query == "make"
        ));
    }

    #[test]
    fn session_history_metadata_powers_filters_without_atuin() {
        let mut deck = booted(DeckConfig::default());
        deck.history.seed(vec!["make seeded".into()]);
        deck.history
            .push_with_meta(record("make ok", "/home/me/work", 0));
        deck.history.push_with_meta(record("make bad", "/tmp", 2));
        deck.history
            .push_with_meta(record("make here", "/home/me/work", 0));
        assert!(deck.history.update_last_meta(1, None));
        let mut fx = Vec::new();
        deck.open_overlay(OverlayKind::History, &mut fx);
        typed(&mut deck, "@failed");
        assert_eq!(visible(&deck), ["make here", "make bad"]);
        assert_eq!(deck.overlay().unwrap().history_unknown(), 1);
        typed(&mut deck, " @here");
        assert_eq!(visible(&deck), ["make here"]);

        let fx = act(&mut deck, Action::Submit);
        assert!(!fx.iter().any(|e| matches!(e, Effect::SendShell(_))));
        assert_eq!(deck.editor.text(), "make here");
        assert_eq!(deck.mode(), Mode::Prompt);
    }

    #[test]
    fn history_keeps_local_matches_and_treats_the_prompt_draft_literally() {
        let mut deck = booted(DeckConfig::default());
        deck.editor.set_text("echo @here");
        deck.history.push_with_meta(record("echo @here", "/tmp", 2));
        deck.history.push_with_meta(record("ls", "/tmp", 0));
        deck.history
            .push_with_meta(record("echo @here", "/home/me/work", 0));
        let mut fx = Vec::new();
        deck.open_overlay(OverlayKind::History, &mut fx);
        assert!(matches!(history_searches(&fx).as_slice(),
            [(_, QueryKind::HistorySearch { query, cwd_only: false, .. })] if query == "echo @here"));
        assert_eq!(visible(&deck), ["echo @here"]);
        typed(&mut deck, " @failed");
        let current = deck.generation;
        history_reply(
            &mut deck,
            current,
            vec![record("echo @here remote", "/tmp", 1)],
        );
        assert_eq!(visible(&deck), ["echo @here", "echo @here remote"]);
        history_reply(&mut deck, current, Vec::new());
        assert_eq!(visible(&deck), ["echo @here"]);
    }

    #[test]
    fn history_enriches_seeded_commands_and_refreshes_here_on_cwd_change() {
        let mut deck = booted(DeckConfig::default());
        deck.history.seed(vec!["make".into(), "unrelated".into()]);
        let mut fx = Vec::new();
        deck.open_overlay(OverlayKind::History, &mut fx);
        typed(&mut deck, "make @here @failed");
        assert_eq!(deck.overlay().unwrap().history_unknown(), 1);
        let old = deck.generation;
        history_reply(&mut deck, old, vec![record("make", "/home/me/work", 1)]);
        assert_eq!(visible(&deck), ["make"]);
        assert_eq!(deck.overlay().unwrap().history_unknown(), 0);
        fx.clear();
        deck.handle(
            Event::Shell(ShellFrame::State(ShellMeta {
                seq: Seq(2),
                cwd: "/tmp".into(),
                ..ShellMeta::default()
            })),
            &mut fx,
        );
        assert_eq!(visible(&deck), Vec::<String>::new());
        assert!(matches!(history_searches(&fx).as_slice(),
            [(generation, QueryKind::HistorySearch { cwd, cwd_only: true, .. })]
                if *generation > old && cwd == "/tmp"));
    }

    #[test]
    fn stale_history_replies_never_replace_filtered_results() {
        let mut deck = booted(DeckConfig::default());
        let mut fx = Vec::new();
        deck.open_overlay(OverlayKind::History, &mut fx);
        let stale = deck.generation;
        typed(&mut deck, "@ok");
        assert!(deck.generation > stale);
        history_reply(&mut deck, stale, vec![record("stale", "/x", 0)]);
        assert_eq!(visible(&deck), Vec::<String>::new());

        let current = deck.generation;
        history_reply(
            &mut deck,
            current,
            vec![record("fresh", "/x", 0), record("broken", "/x", 1)],
        );
        assert_eq!(visible(&deck), ["fresh"]);
        assert_eq!(deck.overlay().unwrap().query(), "@ok");
    }

    fn directory_paths(deck: &Deck) -> Vec<String> {
        let overlay = deck.overlay().unwrap();
        overlay
            .visible_indices()
            .iter()
            .map(|&raw| overlay.directory_entries()[raw].path.clone())
            .collect()
    }

    fn directory_reply(deck: &mut Deck, generation: Generation, paths: &[(&str, u64)]) {
        let entries = paths
            .iter()
            .map(|(path, score_millis)| crate::proto::DirectoryEntry {
                path: (*path).into(),
                score_millis: *score_millis,
            })
            .collect();
        let mut fx = Vec::new();
        deck.handle(
            Event::Query(QueryReply {
                generation,
                source: SourceId::Zoxide,
                outcome: Ok(QueryData::Directories(entries)),
            }),
            &mut fx,
        );
    }

    #[test]
    fn directory_jump_lists_recent_directories_before_zoxide_answers() {
        let mut deck = booted(DeckConfig::default());
        for cwd in [
            "/srv/app",
            "/home/me/work",
            "/opt/tools",
            "/srv/app/",
            "/home/me/work",
        ] {
            deck.note_directory(cwd);
        }
        deck.editor.set_text("make test");
        let mut fx = Vec::new();
        deck.open_overlay(OverlayKind::Directory, &mut fx);
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::StartQuery(QueryRequest {
                source: SourceId::Zoxide,
                ..
            })
        )));
        // The current directory is never offered; frequency puts /srv/app first.
        assert_eq!(directory_paths(&deck), ["/srv/app", "/opt/tools"]);
        assert_eq!(
            deck.overlay().unwrap().to_view(5).rows[0]
                .secondary
                .as_deref(),
            Some("recent")
        );

        // Moving the selection makes it follow /opt/tools by identity.
        act(&mut deck, Action::MenuNext);
        let current = deck.generation;
        directory_reply(
            &mut deck,
            current,
            &[
                ("/srv/app", 9000),
                ("/home/me/work", 8000),
                ("/var/log", 100),
            ],
        );
        assert_eq!(
            directory_paths(&deck),
            ["/srv/app", "/opt/tools", "/var/log"]
        );
        let overlay = deck.overlay().unwrap();
        assert_eq!(overlay.selected_key(), Some("/opt/tools"));
        assert_eq!(
            overlay.accept(),
            Some(OverlayAccept::SubmitCommand("cd -- /opt/tools".into()))
        );

        act(&mut deck, Action::Submit);
        assert_eq!(deck.mode(), Mode::Submitting);
        assert_eq!(deck.session.restore_draft.as_deref(), Some("make test"));
    }

    #[test]
    fn directory_jump_matches_folder_names_first() {
        let mut deck = booted(DeckConfig::default());
        for cwd in ["/home/me/src/zdeck", "/zz/data/eck"] {
            deck.note_directory(cwd);
        }
        let mut fx = Vec::new();
        deck.open_overlay(OverlayKind::Directory, &mut fx);
        typed(&mut deck, "zdeck");
        assert_eq!(
            directory_paths(&deck).first().map(String::as_str),
            Some("/home/me/src/zdeck")
        );
    }

    #[test]
    fn directory_jump_explains_first_run_and_missing_zoxide() {
        let mut deck = booted(DeckConfig::default());
        let mut fx = Vec::new();
        deck.open_overlay(OverlayKind::Directory, &mut fx);
        let hint = |deck: &Deck| deck.overlay().unwrap().to_view(5).empty_hint;
        assert_eq!(
            hint(&deck).as_deref(),
            Some("No directories visited yet · cd somewhere to add one")
        );
        deck.handle(
            Event::Query(QueryReply {
                generation: deck.generation,
                source: SourceId::Zoxide,
                outcome: Err(crate::proto::QueryError::Unavailable),
            }),
            &mut fx,
        );
        assert_eq!(
            hint(&deck).as_deref(),
            Some("No directories visited yet · cd somewhere to add one")
        );
        typed(&mut deck, "zz");
        assert_eq!(hint(&deck).as_deref(), Some("No matching directories"));
    }

    #[test]
    fn closing_history_overlay_bumps_generation() {
        let mut deck = booted(DeckConfig::default());
        let mut fx = Vec::new();
        deck.open_overlay(OverlayKind::History, &mut fx);
        let before = deck.generation;
        let fx = act(&mut deck, Action::Dismiss);
        assert!(deck.generation > before);
        assert!(fx.contains(&Effect::CancelQueries {
            before: deck.generation
        }));
    }
}
