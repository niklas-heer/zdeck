//! Top-level sans-I/O `Deck` state machine orchestrating all core subsystems.
//!
//! [`Deck::handle`] is the single reducer: every stdin chunk, PTY chunk,
//! shell frame, timer, signal, and provider reply goes in as an [`Event`],
//! and every side effect comes out as an [`Effect`]. The lifecycle is
//!
//! ```text
//! Booting ─end─▶ Syncing ─ready+sync, CPR─▶ Prompt ─Enter─▶ Submitting ─start─▶ Running
//!    │              ▲                          ▲              │  │                 │
//!    │              └───────────end────────────┼──────────────┘  └─cont─▶ Prompt   │
//!    │              └──────────────────────────┴──────────────end──────────────────┘
//!    └─boot timeout─▶ Degraded (transparent passthrough forever)
//! ```

use std::collections::VecDeque;

use crate::complete::{self, RankedCandidate};
use crate::editor::Editor;
use crate::input::{DecodeOutput, InputDecoder};
use crate::keymap::{self, KeymapContext};
use crate::menu::{GhostState, MenuState};
use crate::overlay::{OverlayAccept, OverlayState};
use crate::proto::{
    Action, Candidate, CommandInfoData, Completeness, CursorContext, CursorPos, CursorPositionKind,
    DeckConfig, DrawerView, Effect, Event, Generation, GitStatusInfo, InputEvent, Marker, Micros,
    Mode, OverlayKind, PresentOp, PtyItem, QueryData, QueryKind, QueryReply, QueryRequest,
    ShellFrame, ShellMeta, ShellNames, ShellRequest, SignalKind, Size, SourceId, StatusView,
    StyledLine, Suffix, TerminalModes, TimerId, ViewModel,
};
use crate::session::{ColumnTracker, LocalHistory, Session};
use crate::term::{self, PromptTextFilter, PtyScanner};
use crate::{info, syntax, view};

/// Query the outer terminal for the cursor position.
const CURSOR_POSITION_REQUEST: &[u8] = b"\x1b[6n";
/// Enable bracketed paste on the outer terminal.
const BRACKETED_PASTE_ON: &[u8] = b"\x1b[?2004h";
/// Disable bracketed paste on the outer terminal.
const BRACKETED_PASTE_OFF: &[u8] = b"\x1b[?2004l";
/// Clear the screen and home the cursor.
const CLEAR_SCREEN: &[u8] = b"\x1b[2J\x1b[H";
/// Marks a command output that did not end in a newline, then moves to a fresh line.
const PARTIAL_LINE_FIX: &[u8] = b"\x1b[7m%\x1b[27m\r\n";
/// Exit code reported when `SIGTERM` stops `zdeck`.
const EXIT_SIGTERM: i32 = 143;
/// Exit code reported when `SIGHUP` stops `zdeck`.
const EXIT_SIGHUP: i32 = 129;
/// Number of history rows requested for the `Ctrl-R` overlay.
const HISTORY_SEARCH_LIMIT: usize = 200;
/// Number of directories requested for the `Alt-C` overlay.
const DIRECTORY_LIMIT: usize = 100;

/// Complete deterministic sans-I/O state machine for `zdeck`.
#[derive(Debug, Clone)]
pub struct Deck {
    config: DeckConfig,
    size: Size,
    session: Session,
    view_cache: ViewModel,
    scanner: PtyScanner,
    prompt_filter: PromptTextFilter,
    column: ColumnTracker,
    decoder: InputDecoder,
    pending_events: VecDeque<InputEvent>,
    editor: Editor,
    menu: MenuState,
    ghost: GhostState,
    overlay: Option<OverlayState>,
    history: LocalHistory,
    generation: Generation,
    completion_ctx: Option<CursorContext>,
    raw_candidates: Vec<Candidate>,
    info_data: Option<CommandInfoData>,
    show_info: bool,
    last_meta: ShellMeta,
    names: ShellNames,
    git: Option<GitStatusInfo>,
    last_exit: i32,
    last_duration_ms: Option<u64>,
    pending_inserts: Vec<StyledLine>,
    viewport_height: Option<u16>,
    cursor_anchor: Option<CursorPos>,
}

impl Deck {
    /// Creates a new `Deck` instance starting in [`Mode::Booting`].
    #[must_use]
    pub fn new(config: DeckConfig, size: Size) -> Self {
        let session = Session::new();
        let view_cache = view::empty_view(session.mode(), size, &config);
        let scanner = PtyScanner::new(config.session_nonce.clone());
        let show_info = config.show_info_panel;
        Self {
            config,
            size,
            session,
            view_cache,
            scanner,
            prompt_filter: PromptTextFilter::new(),
            column: ColumnTracker::new(),
            decoder: InputDecoder::new(),
            pending_events: VecDeque::new(),
            editor: Editor::new(),
            menu: MenuState::new(),
            ghost: GhostState::new(),
            overlay: None,
            history: LocalHistory::new(),
            generation: Generation::default(),
            completion_ctx: None,
            raw_candidates: Vec::new(),
            info_data: None,
            show_info,
            last_meta: ShellMeta::default(),
            names: ShellNames::default(),
            git: None,
            last_exit: 0,
            last_duration_ms: None,
            pending_inserts: Vec::new(),
            viewport_height: None,
            cursor_anchor: None,
        }
    }

    /// Arms the boot timer. Calling it is optional: the first event arms it lazily.
    pub fn start(&mut self, effects: &mut Vec<Effect>) {
        if self.session.boot_timer_started || self.session.mode() != Mode::Booting {
            return;
        }
        self.session.boot_timer_started = true;
        self.session.boot_timer_armed = true;
        effects.push(Effect::SetTimer {
            id: TimerId::BOOT_TIMEOUT,
            after: self.config.boot_timeout,
        });
    }

    /// Returns the current session lifecycle mode.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.session.mode()
    }

    /// Returns the current outer terminal size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Returns the active deck configuration.
    #[must_use]
    pub const fn config(&self) -> &DeckConfig {
        &self.config
    }

    /// Returns the outer cursor position where the current prompt opened, if known.
    #[must_use]
    pub const fn cursor_anchor(&self) -> Option<CursorPos> {
        self.cursor_anchor
    }

    /// Returns the editor buffer text.
    #[must_use]
    pub fn editor_text(&self) -> &str {
        self.editor.text()
    }

    /// Returns the editor cursor byte offset.
    #[must_use]
    pub const fn editor_cursor(&self) -> usize {
        self.editor.cursor()
    }

    /// Returns the current typing generation.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Returns the most recent shell state report.
    #[must_use]
    pub const fn last_meta(&self) -> &ShellMeta {
        &self.last_meta
    }

    /// Returns the outer terminal modes tracked from PTY output.
    #[must_use]
    pub const fn terminal_modes(&self) -> TerminalModes {
        self.scanner.modes()
    }

    /// Returns whether the completion menu is open.
    #[must_use]
    pub const fn is_menu_open(&self) -> bool {
        self.menu.is_open()
    }

    /// Returns the completion menu state.
    #[must_use]
    pub const fn menu(&self) -> &MenuState {
        &self.menu
    }

    /// Returns the open overlay, if any.
    #[must_use]
    pub const fn overlay(&self) -> Option<&OverlayState> {
        self.overlay.as_ref()
    }

    /// Returns the current ghost suggestion, if any.
    #[must_use]
    pub fn ghost(&self) -> Option<&str> {
        self.ghost.suggestion()
    }

    /// Returns the last submitted command line.
    #[must_use]
    pub fn submitted_text(&self) -> &str {
        &self.session.submitted_text
    }

    /// Returns the local session history, oldest first.
    #[must_use]
    pub fn history(&self) -> &[String] {
        self.history.entries()
    }

    /// Returns the duration of the last finished command in milliseconds.
    #[must_use]
    pub const fn last_duration_ms(&self) -> Option<u64> {
        self.last_duration_ms
    }

    /// Returns the last names report from the shell.
    #[must_use]
    pub const fn names(&self) -> &ShellNames {
        &self.names
    }

    /// Returns the current inline viewport height while it is open.
    #[must_use]
    pub const fn viewport_height(&self) -> Option<u16> {
        self.viewport_height
    }

    /// Returns the current render-ready [`ViewModel`] snapshot.
    #[must_use]
    pub const fn view(&self) -> &ViewModel {
        &self.view_cache
    }

    /// Processes an external event and appends resulting side effects to `effects`.
    pub fn handle(&mut self, event: Event, effects: &mut Vec<Effect>) {
        if self.session.mode() == Mode::Exited {
            return;
        }
        if matches!(event, Event::Stdin(_) | Event::Pty(_) | Event::Resize(_)) {
            self.start(effects);
        }
        match event {
            Event::Stdin(bytes) => self.on_stdin(&bytes, effects),
            Event::Pty(bytes) => self.on_pty(&bytes, effects),
            Event::Shell(frame) => self.on_shell(frame, effects),
            Event::Resize(size) => self.on_resize(size, effects),
            Event::Query(reply) => self.on_query(reply, effects),
            Event::Timer(id) => self.on_timer(id, effects),
            Event::Signal(signal) => self.on_signal(signal, effects),
            Event::PtyClosed { exit_code } => self.on_pty_closed(exit_code, effects),
        }
        if self.session.mode() == Mode::Prompt {
            self.drain_pending(effects);
        }
        self.refresh_view();
    }

    // ------------------------------------------------------------------
    // Stdin
    // ------------------------------------------------------------------

    fn on_stdin(&mut self, bytes: &[u8], effects: &mut Vec<Effect>) {
        match self.session.mode() {
            Mode::Booting | Mode::Running | Mode::Degraded => {
                if !bytes.is_empty() {
                    effects.push(Effect::WritePty(bytes.to_vec()));
                }
            }
            Mode::Syncing if !self.session.awaiting_cursor => {
                self.session.held_stdin.extend_from_slice(bytes);
            }
            Mode::Submitting => self.session.held_stdin.extend_from_slice(bytes),
            Mode::Syncing | Mode::Prompt => {
                let out = self.decoder.feed(bytes);
                self.on_decoded(out, effects);
            }
            Mode::Exited => {}
        }
    }

    /// Queues decoded input events, intercepting an outstanding cursor report.
    fn on_decoded(&mut self, out: DecodeOutput, effects: &mut Vec<Effect>) {
        if out.arm_esc_timer {
            effects.push(Effect::SetTimer {
                id: TimerId::ESC_DISAMBIGUATE,
                after: self.config.esc_timeout,
            });
        } else if out.cancel_esc_timer {
            effects.push(Effect::CancelTimer(TimerId::ESC_DISAMBIGUATE));
        }
        let mut report = None;
        for event in out.events {
            match event {
                InputEvent::CursorPosition(pos) if self.session.awaiting_cursor => {
                    report = Some(pos);
                }
                other => self.pending_events.push_back(other),
            }
        }
        if let Some(pos) = report {
            self.enter_prompt(Some(pos), effects);
        }
    }

    /// Dispatches queued input events while the prompt owns the keyboard.
    fn drain_pending(&mut self, effects: &mut Vec<Effect>) {
        while self.session.mode() == Mode::Prompt {
            let Some(event) = self.pending_events.pop_front() else {
                break;
            };
            self.on_input_event(&event, effects);
        }
    }

    // ------------------------------------------------------------------
    // PTY output
    // ------------------------------------------------------------------

    fn on_pty(&mut self, bytes: &[u8], effects: &mut Vec<Effect>) {
        let items = self.scanner.feed(bytes);
        self.on_pty_items(items, effects);
    }

    fn on_pty_items(&mut self, items: Vec<PtyItem>, effects: &mut Vec<Effect>) {
        for item in items {
            match item {
                PtyItem::Bytes(chunk) => self.on_pty_bytes(chunk, effects),
                PtyItem::Marker(marker) => self.on_marker(marker, effects),
                PtyItem::AltScreenChanged(_) => {}
            }
        }
    }

    fn on_pty_bytes(&mut self, chunk: Vec<u8>, effects: &mut Vec<Effect>) {
        match self.session.mode() {
            Mode::Booting | Mode::Running | Mode::Degraded => {
                self.column.feed(&chunk);
                effects.push(Effect::WriteTerminal(chunk));
            }
            Mode::Syncing | Mode::Prompt => {
                let lines: Vec<StyledLine> = self
                    .prompt_filter
                    .feed(&chunk)
                    .into_iter()
                    .map(StyledLine::plain)
                    .collect();
                if lines.is_empty() {
                    return;
                }
                if self.session.mode() == Mode::Prompt && self.viewport_height.is_some() {
                    self.refresh_view();
                    effects.push(Effect::Present(PresentOp::InsertAbove(lines)));
                    effects.push(Effect::Present(PresentOp::Draw));
                } else {
                    self.pending_inserts.extend(lines);
                }
            }
            Mode::Submitting | Mode::Exited => {}
        }
    }

    fn on_marker(&mut self, marker: Marker, effects: &mut Vec<Effect>) {
        let mode = self.session.mode();
        match marker {
            Marker::End {
                exit_code,
                at_micros,
                ..
            } if matches!(mode, Mode::Booting | Mode::Running | Mode::Submitting) => {
                self.on_command_end(exit_code, at_micros, effects);
            }
            Marker::Ready { .. } if mode == Mode::Syncing => {
                self.session.ready_seen = true;
                self.try_finish_sync(effects);
            }
            Marker::Start { at_micros, .. } if mode == Mode::Submitting => {
                self.session.command_start = Some(at_micros);
                self.column.reset();
                self.session.set_mode(Mode::Running);
                let held = self.session.take_held();
                if !held.is_empty() {
                    effects.push(Effect::WritePty(held));
                }
            }
            Marker::Continuation if mode == Mode::Submitting => self.on_continuation(effects),
            _ => {}
        }
    }

    /// Handles `precmd`: the previous command (or boot) finished.
    fn on_command_end(&mut self, exit_code: i32, at: Micros, effects: &mut Vec<Effect>) {
        if self.session.boot_timer_armed {
            self.session.boot_timer_armed = false;
            effects.push(Effect::CancelTimer(TimerId::BOOT_TIMEOUT));
        }
        let was_abort = std::mem::replace(&mut self.session.awaiting_abort_end, false);
        if was_abort {
            self.session.command_start = None;
        } else {
            self.last_duration_ms = self
                .session
                .command_start
                .take()
                .map(|start| at.saturating_since(start).as_millis());
            self.last_exit = exit_code;
        }

        let resets = self.scanner.reset_leaked_modes();
        if !resets.is_empty() {
            effects.push(Effect::WriteTerminal(resets));
        }
        if !self.column.at_col0() {
            effects.push(Effect::WriteTerminal(PARTIAL_LINE_FIX.to_vec()));
            self.column.reset();
        }
        if !was_abort {
            effects.push(Effect::WriteTerminal(term::osc133_command_finished(
                exit_code,
            )));
        }
        if !self.last_meta.cwd.is_empty() {
            effects.push(Effect::WriteTerminal(term::osc7_cwd(
                "",
                &self.last_meta.cwd,
            )));
        }

        self.prompt_filter.clear();
        self.session.begin_sync();
        effects.push(Effect::SendShell(ShellRequest::Sync));
        self.maybe_request_names(effects);
    }

    /// Requests shell names on first boot or when the names stamp changed.
    fn maybe_request_names(&mut self, effects: &mut Vec<Effect>) {
        let stamp = self.last_meta.names_stamp;
        if self.session.names_stamp_requested != Some(stamp) {
            self.session.names_stamp_requested = Some(stamp);
            effects.push(Effect::SendShell(ShellRequest::Names));
        }
    }

    /// Zsh judged the submitted line incomplete (`PS2`): abort `PS2` and wait
    /// for Zsh's `end` + `ready` handshake before restoring the multiline buffer
    /// and replaying any held stdin, so a queued Enter can never race `Abort`.
    fn on_continuation(&mut self, effects: &mut Vec<Effect>) {
        if self.session.awaiting_abort_end {
            return;
        }
        let mut text = std::mem::take(&mut self.session.submitted_text);
        text.push('\n');
        self.session.restore_after_abort = Some(text);
        self.session.awaiting_abort_end = true;
        effects.push(Effect::SendShell(ShellRequest::Abort));
    }

    // ------------------------------------------------------------------
    // Syncing handshake
    // ------------------------------------------------------------------

    fn try_finish_sync(&mut self, effects: &mut Vec<Effect>) {
        if self.session.mode() != Mode::Syncing || !self.session.handshake_complete() {
            return;
        }
        let mut replay = self.session.sync_typeahead.take().unwrap_or_default();
        replay.extend(self.session.take_held());
        // Keep the handshake marked complete while the cursor report is outstanding.
        self.session.sync_typeahead = Some(Vec::new());
        if !replay.is_empty() {
            let out = self.decoder.feed(&replay);
            self.on_decoded(out, effects);
        }
        effects.push(Effect::WriteTerminal(CURSOR_POSITION_REQUEST.to_vec()));
        self.decoder.set_expecting_cursor_report(true);
        self.session.awaiting_cursor = true;
        effects.push(Effect::SetTimer {
            id: TimerId::CURSOR_QUERY_TIMEOUT,
            after: self.config.cursor_query_timeout,
        });
    }

    /// Opens the prompt once the cursor position is known (or timed out).
    fn enter_prompt(&mut self, pos: Option<CursorPos>, effects: &mut Vec<Effect>) {
        if self.session.mode() != Mode::Syncing || !self.session.awaiting_cursor {
            return;
        }
        effects.push(Effect::CancelTimer(TimerId::CURSOR_QUERY_TIMEOUT));
        self.session.awaiting_cursor = false;
        self.decoder.set_expecting_cursor_report(false);
        let bottom = CursorPos {
            row: self.size.rows.saturating_sub(1),
            col: 0,
        };
        self.cursor_anchor = Some(pos.unwrap_or(bottom));
        if let Some(restored) = self.session.restore_after_abort.take() {
            self.editor.reset();
            self.editor.set_text(restored);
        }
        self.session.set_mode(Mode::Prompt);
        effects.push(Effect::WriteTerminal(term::osc133_prompt_start().to_vec()));
        effects.push(Effect::WriteTerminal(BRACKETED_PASTE_ON.to_vec()));
        self.refresh_view();
        let height = self.view_cache.desired_height;
        effects.push(Effect::Present(PresentOp::Open {
            height,
            anchor: self.cursor_anchor,
        }));
        self.viewport_height = Some(height);
        let inserts = std::mem::take(&mut self.pending_inserts);
        if !inserts.is_empty() {
            effects.push(Effect::Present(PresentOp::InsertAbove(inserts)));
        }
        effects.push(Effect::Present(PresentOp::Draw));
        effects.push(Effect::StartQuery(QueryRequest {
            generation: self.generation,
            source: SourceId::Git,
            kind: QueryKind::GitStatus {
                cwd: self.last_meta.cwd.clone(),
            },
        }));
    }

    // ------------------------------------------------------------------
    // Shell frames
    // ------------------------------------------------------------------

    fn on_shell(&mut self, frame: ShellFrame, effects: &mut Vec<Effect>) {
        match frame {
            ShellFrame::State(meta) => {
                self.last_meta = meta;
                if self.session.mode() == Mode::Syncing {
                    self.maybe_request_names(effects);
                }
                self.redraw_if_prompt(effects);
            }
            ShellFrame::Sync { typeahead } if self.session.mode() == Mode::Syncing => {
                if self.session.sync_typeahead.is_none() {
                    self.session.sync_typeahead = Some(typeahead);
                    self.try_finish_sync(effects);
                }
            }
            ShellFrame::Candidates { generation, items } => {
                if generation == self.generation && self.session.mode() == Mode::Prompt {
                    self.merge_candidates(items, effects);
                }
            }
            ShellFrame::Names(names) => self.names = names,
            ShellFrame::History(_) | ShellFrame::Sync { .. } => {}
        }
    }

    // ------------------------------------------------------------------
    // Resize, timers, signals, exit
    // ------------------------------------------------------------------

    fn on_resize(&mut self, size: Size, effects: &mut Vec<Effect>) {
        self.size = size;
        if size.rows < view::MIN_ROWS_FOR_DRAWER {
            self.overlay = None;
        }
        effects.push(Effect::ResizePty(size));
        self.redraw_if_prompt(effects);
    }

    fn on_timer(&mut self, id: TimerId, effects: &mut Vec<Effect>) {
        let mode = self.session.mode();
        match id {
            TimerId::BOOT_TIMEOUT => {
                self.session.boot_timer_armed = false;
                if mode == Mode::Booting {
                    self.session.set_mode(Mode::Degraded);
                    let secs = self
                        .config
                        .boot_timeout
                        .0
                        .checked_div(1_000_000)
                        .unwrap_or(0);
                    let warning = format!(
                        "\r\nzdeck: shell integration did not start within {secs}s; \
                         continuing as a plain terminal.\r\n"
                    );
                    effects.push(Effect::WriteTerminal(warning.into_bytes()));
                    let held = self.session.take_held();
                    if !held.is_empty() {
                        effects.push(Effect::WritePty(held));
                    }
                }
            }
            TimerId::CURSOR_QUERY_TIMEOUT if mode == Mode::Syncing => {
                self.enter_prompt(None, effects);
            }
            TimerId::ESC_DISAMBIGUATE if matches!(mode, Mode::Syncing | Mode::Prompt) => {
                let out = self.decoder.on_esc_timeout();
                self.on_decoded(out, effects);
            }
            TimerId::COMPLETION_DEBOUNCE
                if mode == Mode::Prompt && self.overlay.is_none() && !self.editor.is_empty() =>
            {
                self.start_completion(false, effects);
                self.start_info_query(effects);
            }
            _ => {}
        }
    }

    fn on_signal(&mut self, signal: SignalKind, effects: &mut Vec<Effect>) {
        let code = match signal {
            SignalKind::SigTerm => EXIT_SIGTERM,
            SignalKind::SigHup => EXIT_SIGHUP,
            SignalKind::SigCont => {
                self.redraw_if_prompt(effects);
                return;
            }
            SignalKind::SigWinch | SignalKind::SigInt => return,
        };
        self.shutdown(code, effects);
    }

    fn on_pty_closed(&mut self, exit_code: Option<i32>, effects: &mut Vec<Effect>) {
        let tail = self.scanner.finish();
        if self.session.is_passthrough() {
            self.on_pty_items(tail, effects);
        }
        self.shutdown(exit_code.unwrap_or(0), effects);
    }

    fn shutdown(&mut self, code: i32, effects: &mut Vec<Effect>) {
        if self.viewport_height.take().is_some() {
            effects.push(Effect::Present(PresentOp::Close));
            effects.push(Effect::WriteTerminal(BRACKETED_PASTE_OFF.to_vec()));
        }
        self.session.set_mode(Mode::Exited);
        effects.push(Effect::Exit { code });
    }

    // ------------------------------------------------------------------
    // Provider replies
    // ------------------------------------------------------------------

    fn on_query(&mut self, reply: QueryReply, effects: &mut Vec<Effect>) {
        let Ok(data) = reply.outcome else {
            return;
        };
        if let QueryData::GitStatus(info) = data {
            self.git = info;
            self.redraw_if_prompt(effects);
            return;
        }
        if reply.generation != self.generation || self.session.mode() != Mode::Prompt {
            return;
        }
        match data {
            QueryData::Candidates(items) => self.merge_candidates(items, effects),
            QueryData::Ghost(suggestion) => {
                self.ghost.set_suggestion(self.editor.text(), suggestion);
                self.redraw(effects);
            }
            QueryData::History(entries) => {
                match self.overlay.as_mut() {
                    Some(overlay) if overlay.kind() == OverlayKind::History => {
                        overlay.set_history(entries);
                    }
                    Some(_) => return,
                    None => {
                        let suggestion = entries.into_iter().next().map(|entry| entry.command);
                        self.ghost.set_suggestion(self.editor.text(), suggestion);
                    }
                }
                self.redraw(effects);
            }
            QueryData::Directories(entries) => {
                if let Some(overlay) = self
                    .overlay
                    .as_mut()
                    .filter(|overlay| overlay.kind() == OverlayKind::Directory)
                {
                    overlay.set_directories(entries);
                    self.redraw(effects);
                }
            }
            QueryData::CommandInfo(data) => {
                self.info_data = data;
                self.redraw(effects);
            }
            QueryData::GitStatus(_) => {}
        }
    }

    /// Merges a provider batch for the current generation into the menu.
    fn merge_candidates(&mut self, items: Vec<Candidate>, effects: &mut Vec<Effect>) {
        if self.overlay.is_some() || items.is_empty() {
            return;
        }
        let Some(ctx) = self.completion_ctx.as_ref() else {
            return;
        };
        self.raw_candidates.extend(items);
        let ranked =
            complete::merge_and_rank(&self.raw_candidates, &ctx.current_word, &ctx.position_kind);
        if self.menu.is_open() {
            self.menu.update_candidates(ranked, self.max_rows());
        } else {
            self.menu.open_with(ranked, false);
        }
        self.redraw(effects);
    }

    // ------------------------------------------------------------------
    // Prompt input
    // ------------------------------------------------------------------

    fn keymap_context(&self) -> KeymapContext {
        let text = self.editor.text();
        KeymapContext {
            overlay_open: self.overlay.is_some(),
            menu_open: self.menu.is_open(),
            menu_has_selection: self.menu.selected().is_some(),
            has_ghost_at_eol: self.editor.is_at_end() && self.ghost.suffix_for(text).is_some(),
            buffer_empty: self.editor.is_empty(),
            multiline: self.editor.is_multiline(),
        }
    }

    fn on_input_event(&mut self, event: &InputEvent, effects: &mut Vec<Effect>) {
        let action = keymap::resolve(event, self.keymap_context());
        if self.overlay.is_some() {
            self.on_overlay_action(action, effects);
        } else {
            self.on_prompt_action(action, effects);
        }
    }

    fn on_overlay_action(&mut self, action: Action, effects: &mut Vec<Effect>) {
        let max = self.max_rows();
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        match action {
            Action::InsertChar(ch) => overlay.insert_char(ch),
            Action::Paste(text) => overlay.insert_str(&text),
            Action::DeleteBackward => {
                overlay.backspace();
            }
            Action::KillToStart => {
                overlay.clear_query();
            }
            Action::MenuNext => overlay.select_next(max),
            Action::MenuPrev => overlay.select_prev(max),
            Action::MenuPageDown => overlay.page_down(max),
            Action::MenuPageUp => overlay.page_up(max),
            Action::MenuAccept | Action::Submit => {
                let accepted = overlay.accept();
                self.overlay = None;
                match accepted {
                    Some(OverlayAccept::ReplaceBuffer(text)) => {
                        self.editor.set_text(text);
                        self.on_buffer_changed(effects);
                    }
                    Some(OverlayAccept::SubmitCommand(command)) => {
                        self.submit(command, effects);
                        return;
                    }
                    None => {}
                }
            }
            Action::Dismiss | Action::CancelLine => self.overlay = None,
            _ => return,
        }
        self.redraw(effects);
    }

    fn on_prompt_action(&mut self, action: Action, effects: &mut Vec<Effect>) {
        match action {
            Action::Submit => self.on_submit(effects),
            Action::CancelLine => self.cancel_line(effects),
            Action::SuspendOrFg => self.submit(String::from("fg"), effects),
            Action::ClearScreen => self.clear_screen(effects),
            Action::OpenHistoryOverlay => self.open_overlay(OverlayKind::History, effects),
            Action::OpenDirectoryOverlay => self.open_overlay(OverlayKind::Directory, effects),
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
            Action::HistoryPrev | Action::HistoryNext => self.navigate_history(&action, effects),
            Action::AcceptGhost | Action::AcceptGhostWord => self.accept_ghost(&action, effects),
            Action::ToggleInfoPanel => {
                self.show_info = !self.show_info;
                self.redraw(effects);
            }
            Action::Noop => {}
            other => self.edit(&other, effects),
        }
    }

    fn navigate_menu(&mut self, action: &Action) {
        let max = self.max_rows();
        match action {
            Action::MenuNext => self.menu.select_next(max),
            Action::MenuPrev => self.menu.select_prev(max),
            Action::MenuPageDown => self.menu.page_down(max),
            Action::MenuPageUp => self.menu.page_up(max),
            _ => {}
        }
    }

    /// Applies an editing or cursor-movement action to the editor.
    fn edit(&mut self, action: &Action, effects: &mut Vec<Effect>) {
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
            self.redraw(effects);
        } else {
            self.on_buffer_changed(effects);
        }
    }

    /// Bumps the generation and refreshes every buffer-derived state.
    fn on_buffer_changed(&mut self, effects: &mut Vec<Effect>) {
        self.bump_generation(effects);
        let text = self.editor.text().to_owned();
        self.ghost.update_for_buffer(&text);
        if self.menu.is_open() {
            let ctx = syntax::cursor_context(&text, self.editor.cursor());
            self.menu
                .refilter(&ctx.current_word, &ctx.position_kind, self.max_rows());
            self.raw_candidates = self
                .menu
                .items()
                .iter()
                .map(|ranked| ranked.candidate.clone())
                .collect();
            self.completion_ctx = Some(ctx);
        } else {
            self.raw_candidates.clear();
            self.completion_ctx = None;
        }
        if !text.is_empty() {
            effects.push(Effect::SetTimer {
                id: TimerId::COMPLETION_DEBOUNCE,
                after: self.config.completion_debounce,
            });
            if !text.contains('\n') {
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

    fn bump_generation(&mut self, effects: &mut Vec<Effect>) {
        self.generation = self.generation.next();
        effects.push(Effect::CancelQueries {
            before: self.generation,
        });
    }

    fn on_submit(&mut self, effects: &mut Vec<Effect>) {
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
    fn submit(&mut self, text: String, effects: &mut Vec<Effect>) {
        let spans = syntax::highlight(&text);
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
        self.history.push(&text);
        self.session.submitted_text = text;
        self.reset_prompt_state();
        self.column.reset();
        self.session.set_mode(Mode::Submitting);
    }

    /// Clears the editor and every overlay, menu, and suggestion.
    fn reset_prompt_state(&mut self) {
        self.editor.reset();
        self.menu.close();
        self.ghost.clear();
        self.overlay = None;
        self.history.stop();
        self.completion_ctx = None;
        self.raw_candidates.clear();
        self.info_data = None;
    }

    fn cancel_line(&mut self, effects: &mut Vec<Effect>) {
        let text = self.editor.text().to_owned();
        let spans = syntax::highlight(&text);
        let lines = view::format_committed_lines(&text, &spans, true);
        effects.push(Effect::Present(PresentOp::Commit(lines)));
        self.viewport_height = None;
        effects.push(Effect::CancelTimer(TimerId::COMPLETION_DEBOUNCE));
        self.bump_generation(effects);
        self.reset_prompt_state();
        effects.push(Effect::WriteTerminal(term::osc133_prompt_start().to_vec()));
        self.open_viewport(effects);
    }

    fn clear_screen(&mut self, effects: &mut Vec<Effect>) {
        if self.viewport_height.take().is_some() {
            effects.push(Effect::Present(PresentOp::Close));
        }
        effects.push(Effect::WriteTerminal(CLEAR_SCREEN.to_vec()));
        self.cursor_anchor = Some(CursorPos { row: 0, col: 0 });
        self.open_viewport(effects);
    }

    fn open_viewport(&mut self, effects: &mut Vec<Effect>) {
        self.refresh_view();
        let height = self.view_cache.desired_height;
        effects.push(Effect::Present(PresentOp::Open {
            height,
            anchor: self.cursor_anchor,
        }));
        effects.push(Effect::Present(PresentOp::Draw));
        self.viewport_height = Some(height);
    }

    fn open_overlay(&mut self, kind: OverlayKind, effects: &mut Vec<Effect>) {
        if self.size.rows < view::MIN_ROWS_FOR_DRAWER {
            return;
        }
        self.menu.close();
        let mut overlay = OverlayState::new(kind);
        let query = match kind {
            OverlayKind::History => {
                overlay.insert_str(self.editor.text());
                QueryKind::HistorySearch {
                    query: self.editor.text().to_owned(),
                    cwd: self.last_meta.cwd.clone(),
                    limit: HISTORY_SEARCH_LIMIT,
                }
            }
            OverlayKind::Directory => QueryKind::Directories {
                query: String::new(),
                limit: DIRECTORY_LIMIT,
            },
        };
        let source = match kind {
            OverlayKind::History => SourceId::Atuin,
            OverlayKind::Directory => SourceId::Zoxide,
        };
        self.overlay = Some(overlay);
        self.bump_generation(effects);
        effects.push(Effect::StartQuery(QueryRequest {
            generation: self.generation,
            source,
            kind: query,
        }));
        self.redraw(effects);
    }

    fn tab_complete(&mut self, effects: &mut Vec<Effect>) {
        if !self.menu.is_open() {
            self.start_completion(true, effects);
            return;
        }
        if let [only] = self.menu.items() {
            let candidate = only.candidate.clone();
            self.accept_candidate(&candidate, effects);
            return;
        }
        let ctx = syntax::cursor_context(self.editor.text(), self.editor.cursor());
        let lcp = complete::longest_common_prefix(self.menu.items());
        if lcp.len() > ctx.current_word.len() && lcp.starts_with(&ctx.current_word) {
            self.editor.replace_span(ctx.replace_span, &lcp);
            self.on_buffer_changed(effects);
            return;
        }
        self.menu.select_next(self.max_rows());
        self.redraw(effects);
    }

    /// Starts every completion provider for the current cursor context.
    fn start_completion(&mut self, explicit: bool, effects: &mut Vec<Effect>) {
        let text = self.editor.text().to_owned();
        let cursor = self.editor.cursor();
        let ctx = syntax::cursor_context(&text, cursor);
        effects.push(Effect::CancelTimer(TimerId::COMPLETION_DEBOUNCE));
        self.raw_candidates.clear();
        let cwd = self.last_meta.cwd.clone();
        let mut sources = vec![
            SourceId::Filesystem,
            SourceId::PathCommands,
            SourceId::Carapace,
        ];
        if ctx.position_kind == CursorPositionKind::DirectoryArg {
            sources.push(SourceId::Zoxide);
        }
        for source in sources {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source,
                kind: QueryKind::Complete {
                    context: ctx.clone(),
                    cwd: cwd.clone(),
                },
            }));
        }
        if explicit {
            effects.push(Effect::SendShell(ShellRequest::Complete {
                generation: self.generation,
                buffer: text,
                cursor,
            }));
        }
        self.completion_ctx = Some(ctx);
    }

    fn start_info_query(&self, effects: &mut Vec<Effect>) {
        if !self.show_info {
            return;
        }
        let Some(ctx) = self.completion_ctx.as_ref() else {
            return;
        };
        let Some(command) = ctx.command.clone() else {
            return;
        };
        let subcommands = ctx
            .words
            .iter()
            .skip(1)
            .take(ctx.word_index.saturating_sub(1))
            .filter(|word| !word.starts_with('-'))
            .cloned()
            .collect();
        let flag = match &ctx.position_kind {
            CursorPositionKind::FlagValue { flag } => Some(flag.clone()),
            _ => None,
        };
        effects.push(Effect::StartQuery(QueryRequest {
            generation: self.generation,
            source: SourceId::Carapace,
            kind: QueryKind::CommandInfo {
                command,
                subcommands,
                flag,
            },
        }));
    }

    fn accept_selected(&mut self, effects: &mut Vec<Effect>) {
        let Some(candidate) = self
            .menu
            .selected_candidate()
            .map(|ranked| ranked.candidate.clone())
        else {
            self.menu.close();
            self.redraw(effects);
            return;
        };
        self.accept_candidate(&candidate, effects);
    }

    /// Replaces the word under the cursor with `candidate` plus its suffix. Never submits.
    fn accept_candidate(&mut self, candidate: &Candidate, effects: &mut Vec<Effect>) {
        let ctx = syntax::cursor_context(self.editor.text(), self.editor.cursor());
        let mut replacement = candidate.value.clone();
        match candidate.suffix {
            Suffix::Space => replacement.push(' '),
            Suffix::Slash if !replacement.ends_with('/') => replacement.push('/'),
            Suffix::None | Suffix::Slash => {}
            Suffix::Equals => replacement.push('='),
        }
        self.menu.close();
        self.editor.replace_span(ctx.replace_span, &replacement);
        self.on_buffer_changed(effects);
    }

    fn navigate_history(&mut self, action: &Action, effects: &mut Vec<Effect>) {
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
        self.bump_generation(effects);
        self.redraw(effects);
    }

    fn accept_ghost(&mut self, action: &Action, effects: &mut Vec<Effect>) {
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

    // ------------------------------------------------------------------
    // Rendering
    // ------------------------------------------------------------------

    fn max_rows(&self) -> usize {
        usize::from(self.config.max_menu_rows.max(1))
    }

    fn redraw_if_prompt(&mut self, effects: &mut Vec<Effect>) {
        if self.session.mode() == Mode::Prompt {
            self.redraw(effects);
        }
    }

    /// Rebuilds the view, grows the viewport when needed, and draws.
    fn redraw(&mut self, effects: &mut Vec<Effect>) {
        self.refresh_view();
        let Some(current) = self.viewport_height else {
            return;
        };
        let desired = self.view_cache.desired_height;
        if desired > current {
            effects.push(Effect::Present(PresentOp::Grow { height: desired }));
            self.viewport_height = Some(desired);
        }
        effects.push(Effect::Present(PresentOp::Draw));
    }

    fn refresh_view(&mut self) {
        let status = self.status_view();
        let text = self.editor.text();
        let spans = syntax::highlight(text);
        let ghost = self.ghost.suffix_for(text).map(str::to_owned);
        let editor = view::build_editor_view(
            &self.editor,
            &spans,
            ghost,
            self.last_exit != 0,
            self.config.max_editor_lines,
        );
        let drawer = self.drawer_view();
        self.view_cache = view::build_view_model(
            self.session.mode(),
            self.size,
            status,
            editor,
            drawer,
            &self.config,
        );
    }

    fn status_view(&self) -> StatusView {
        StatusView {
            cwd: self.last_meta.cwd.clone(),
            git: self.git.clone(),
            last_exit: self.last_exit,
            last_signal: view::signal_name(self.last_exit).map(str::to_owned),
            duration_label: self
                .last_duration_ms
                .and_then(|ms| view::format_duration(ms, self.config.duration_threshold_ms)),
            jobs: self.last_meta.jobs,
            venv: self.last_meta.venv.clone(),
            is_ssh: self.config.is_ssh,
        }
    }

    fn drawer_view(&self) -> DrawerView {
        let max = self.max_rows();
        if let Some(overlay) = &self.overlay {
            return DrawerView::Overlay(overlay.to_view(max));
        }
        let info = if self.show_info && !self.editor.is_empty() {
            let ctx = syntax::cursor_context(self.editor.text(), self.editor.cursor());
            let selected = self
                .menu
                .selected_candidate()
                .map(|ranked: &RankedCandidate| &ranked.candidate);
            info::build_info_view(&ctx, selected, self.info_data.as_ref())
        } else {
            None
        };
        if self.menu.is_open() {
            DrawerView::Completion {
                menu: self.menu.to_view(max),
                info,
            }
        } else {
            info.map_or(DrawerView::None, DrawerView::InfoOnly)
        }
    }
}
