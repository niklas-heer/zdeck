//! Session lifecycle: boot, sync handshake, prompt entry, submission,
//! running, degraded passthrough, exit, markers, resize, signals, and timers.

use super::{
    BRACKETED_PASTE_OFF, BRACKETED_PASTE_ON, CTRL_C, CURSOR_POSITION_REQUEST, Deck, EXIT_SIGHUP,
    EXIT_SIGTERM, HISTORY_SEED_LIMIT, PARTIAL_LINE_FIX,
};
use crate::input::DecodeOutput;
use crate::proto::{
    CursorPos, CursorPositionKind, Effect, InputEvent, Marker, Micros, Mode, PresentOp, PtyItem,
    QueryKind, QueryRequest, Seq, ShellFrame, ShellRequest, SignalKind, Size, SourceId, StyledLine,
    TimerId,
};
use crate::term;
use crate::view;

impl Deck {
    // ------------------------------------------------------------------
    // Stdin
    // ------------------------------------------------------------------

    pub(super) fn on_stdin(&mut self, bytes: &[u8], effects: &mut Vec<Effect>) {
        match self.session.mode() {
            Mode::Booting | Mode::Running | Mode::Degraded => {
                if !bytes.is_empty() {
                    effects.push(Effect::WritePty(bytes.to_vec()));
                }
            }
            Mode::Syncing if !self.session.awaiting_cursor => {
                self.session.held_stdin.extend_from_slice(bytes);
            }
            Mode::Submitting => self.on_submitting_stdin(bytes, effects),
            Mode::Syncing | Mode::Prompt => self.decode_stdin(bytes, effects),
            Mode::Exited => {}
        }
    }

    /// Decodes stdin one event at a time. The instant an event hands the
    /// keyboard away from the prompt (for example, `Enter` submitting), the
    /// unread tail of the chunk bypasses the decoder and keymap and is routed
    /// as raw bytes, so `read x` answers and `^C` reach the command verbatim.
    pub(super) fn decode_stdin(&mut self, bytes: &[u8], effects: &mut Vec<Effect>) {
        let mut rest = bytes;
        while !rest.is_empty() {
            let (out, used) = self.decoder.feed_step(rest);
            rest = rest.get(used..).unwrap_or_default();
            self.on_decoded(out, effects);
            if self.session.mode() == Mode::Prompt {
                self.drain_pending(effects);
            }
            match self.session.mode() {
                Mode::Syncing | Mode::Prompt => {}
                Mode::Submitting => {
                    self.on_submitting_stdin(rest, effects);
                    return;
                }
                Mode::Booting | Mode::Running | Mode::Degraded => {
                    if !rest.is_empty() {
                        effects.push(Effect::WritePty(rest.to_vec()));
                    }
                    return;
                }
                Mode::Exited => return,
            }
        }
    }

    /// Routes stdin while a submitted line awaits `preexec`.
    ///
    /// Before Zsh echoes the line, keys are held for the command. After
    /// `Marker::Echoed`, Zsh itself owns the keyboard (parse errors,
    /// correction prompts), so keys flow straight to the PTY. `Ctrl-C` is
    /// always forwarded once the line was echoed, even while a `PS2` abort is
    /// in flight, so a stuck prompt can be interrupted.
    pub(super) fn on_submitting_stdin(&mut self, bytes: &[u8], effects: &mut Vec<Effect>) {
        if bytes.is_empty() {
            return;
        }
        let session = &mut self.session;
        if session.echoed_seen && !session.awaiting_abort_end {
            let mut out = session.take_held();
            out.extend_from_slice(bytes);
            effects.push(Effect::WritePty(out));
        } else if session.echoed_seen && bytes.contains(&CTRL_C) {
            let (interrupts, other): (Vec<u8>, Vec<u8>) =
                bytes.iter().partition(|&&byte| byte == CTRL_C);
            session.held_stdin.extend(other);
            effects.push(Effect::WritePty(interrupts));
        } else {
            session.held_stdin.extend_from_slice(bytes);
        }
    }

    /// Queues decoded input events, intercepting an outstanding cursor report.
    pub(super) fn on_decoded(&mut self, out: DecodeOutput, effects: &mut Vec<Effect>) {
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
    pub(super) fn drain_pending(&mut self, effects: &mut Vec<Effect>) {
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

    pub(super) fn on_pty(&mut self, bytes: &[u8], effects: &mut Vec<Effect>) {
        let items = self.scanner.feed(bytes);
        self.on_pty_items(items, effects);
    }

    pub(super) fn on_pty_items(&mut self, items: Vec<PtyItem>, effects: &mut Vec<Effect>) {
        for item in items {
            match item {
                PtyItem::Bytes(chunk) => self.on_pty_bytes(chunk, effects),
                PtyItem::Marker(marker) => self.on_marker(marker, effects),
                // Suppress in stream order: bytes after this item in the same
                // chunk belong to the full-screen app and must never be captured.
                PtyItem::AltScreenChanged(true) => self.output.suppress(),
                PtyItem::AltScreenChanged(false) => {}
            }
        }
    }

    pub(super) fn on_pty_bytes(&mut self, chunk: Vec<u8>, effects: &mut Vec<Effect>) {
        match self.session.mode() {
            Mode::Running => {
                self.output.push_bytes(&chunk);
                self.column.feed(&chunk);
                effects.push(Effect::WriteTerminal(chunk));
            }
            Mode::Booting | Mode::Degraded => {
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
            Mode::Submitting if self.session.echoed_seen => {
                let chunk = self.session.strip_after_echo(&chunk);
                if !chunk.is_empty() {
                    self.column.feed(chunk);
                    effects.push(Effect::WriteTerminal(chunk.to_vec()));
                }
            }
            Mode::Submitting | Mode::Exited => {}
        }
    }

    pub(super) fn on_marker(&mut self, marker: Marker, effects: &mut Vec<Effect>) {
        let mode = self.session.mode();
        match marker {
            Marker::End {
                seq,
                exit_code,
                at_micros,
            } if matches!(
                mode,
                Mode::Booting | Mode::Running | Mode::Submitting | Mode::Degraded
            ) =>
            {
                // Parsing stays lazy. The hint promises a picker, not a match.
                self.hints.output_hint =
                    exit_code != 0 && self.output.is_active() && !self.output.is_empty();
                self.output.finish_command();
                self.on_command_end(seq, exit_code, at_micros, effects);
            }
            Marker::Echoed if mode == Mode::Submitting => {
                self.session.mark_echoed(self.config.strip_after_echo);
                if !self.session.awaiting_abort_end {
                    let held = self.session.take_held();
                    if !held.is_empty() {
                        effects.push(Effect::WritePty(held));
                    }
                }
            }
            Marker::Ready { .. } if mode == Mode::Syncing => {
                self.session.ready_seen = true;
                if self.config.defer_sync_to_ready && !self.session.sync_requested_for_cycle {
                    self.request_sync(effects);
                }
                self.try_finish_sync(effects);
            }
            Marker::Start { at_micros, .. } if mode == Mode::Submitting => {
                self.session.command_start = Some(at_micros);
                if self.config.output_capture {
                    self.output.begin_command();
                }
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
    ///
    /// The boot timer stays armed until the first prompt opens, so a shell
    /// that never finishes the handshake still degrades. A degraded session
    /// re-arms it and attempts to recover when a late `end` arrives.
    pub(super) fn on_command_end(
        &mut self,
        seq: Seq,
        exit_code: i32,
        at: Micros,
        effects: &mut Vec<Effect>,
    ) {
        if self.session.mode() == Mode::Degraded && !self.session.boot_timer_armed {
            self.session.boot_timer_armed = true;
            effects.push(Effect::SetTimer {
                id: TimerId::BOOT_TIMEOUT,
                after: self.config.boot_timeout,
            });
        }
        let was_abort = std::mem::replace(&mut self.session.awaiting_abort_end, false);
        if self.dirs.finish_step(if was_abort { 0 } else { exit_code }) {
            self.prompt_notice = Some("Dropped a directory that no longer opens");
        }
        if was_abort {
            self.session.command_start = None;
        } else {
            self.last_duration_ms = self
                .session
                .command_start
                .take()
                .map(|start| at.saturating_since(start).as_millis());
            self.last_exit = exit_code;
            if self
                .history
                .update_last_meta(exit_code, self.last_duration_ms)
                && self.last_duration_ms.is_some()
                && let Some(entry) = self.history.records().last().cloned()
            {
                if self.config.output_capture {
                    self.workspace.record(&entry, &self.output);
                }
                self.remember_run(entry.clone());
                self.completed_history = Some(entry);
            }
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
        self.last_end_seq = Some(seq);
        self.maybe_emit_osc7(effects);

        self.prompt_filter.clear();
        self.session.begin_sync();
        if !self.config.defer_sync_to_ready {
            self.request_sync(effects);
        }
    }

    /// Sends the per-cycle `Sync`, `Names` (when stale), and one-time history
    /// seed requests. Zsh calls this from `precmd`'s `end` marker; shells with
    /// [`crate::proto::DeckConfig::defer_sync_to_ready`] call it on the first
    /// `ready` marker of the cycle and ignore later duplicate `ready` redraws.
    pub(super) fn request_sync(&mut self, effects: &mut Vec<Effect>) {
        self.session.sync_requested_for_cycle = true;
        effects.push(Effect::SendShell(ShellRequest::Sync));
        self.maybe_request_names(effects);
        if !self.session.history_requested {
            self.session.history_requested = true;
            effects.push(Effect::SendShell(ShellRequest::History {
                limit: HISTORY_SEED_LIMIT,
            }));
        }
    }

    /// Emits `OSC 7` once the state report matches the latest `end` marker,
    /// re-emitting if a later state frame for the same sequence corrects `cwd`.
    pub(super) fn maybe_emit_osc7(&mut self, effects: &mut Vec<Effect>) {
        let Some(seq) = self.last_end_seq else {
            return;
        };
        if self.last_meta.seq != seq || self.last_meta.cwd.is_empty() {
            return;
        }
        if self
            .osc7_sent
            .as_ref()
            .is_some_and(|(sent_seq, sent_cwd)| *sent_seq == seq && sent_cwd == &self.last_meta.cwd)
        {
            return;
        }
        self.osc7_sent = Some((seq, self.last_meta.cwd.clone()));
        effects.push(Effect::WriteTerminal(term::osc7_cwd(
            "",
            &self.last_meta.cwd,
        )));
    }

    /// Starts a Git status query for the current prompt once the state report
    /// matches the latest `end` marker and no `Names` update is in flight, at
    /// most once per `(seq, cwd)`.
    pub(super) fn maybe_refresh_git(&mut self, effects: &mut Vec<Effect>) {
        let seq = self.last_meta.seq;
        if self.session.mode() != Mode::Prompt
            || self.last_end_seq != Some(seq)
            || self.names_pending()
        {
            return;
        }
        let key = (seq, self.last_meta.cwd.clone());
        if self.git_queried.as_ref() == Some(&key) {
            return;
        }
        // Git has its own generation floor in the provider pool. Typing
        // never expires a branch lookup, but changing the prompt does.
        if self.git_queried.is_some() {
            self.git_generation = self.git_generation.next();
        }
        self.git_queried = Some(key);
        effects.push(Effect::StartQuery(QueryRequest {
            generation: self.git_generation,
            source: SourceId::Git,
            kind: QueryKind::GitStatus {
                cwd: self.last_meta.cwd.clone(),
            },
        }));
    }

    /// Requests shell names on first boot or when the names stamp changed.
    pub(super) fn maybe_request_names(&mut self, effects: &mut Vec<Effect>) {
        let stamp = self.last_meta.names_stamp;
        if self.session.names_stamp_requested != Some(stamp) {
            self.session.names_stamp_requested = Some(stamp);
            effects.push(Effect::SendShell(ShellRequest::Names));
        }
    }

    /// Zsh judged the submitted line incomplete (`PS2`): abort `PS2` and wait
    /// for Zsh's `end` + `ready` handshake before restoring the multiline buffer
    /// and replaying any held stdin, so a queued Enter can never race `Abort`.
    pub(super) fn on_continuation(&mut self, effects: &mut Vec<Effect>) {
        if self.session.awaiting_abort_end {
            return;
        }
        let mut text = std::mem::take(&mut self.session.submitted_text);
        text.push('\n');
        self.session.restore_after_abort = Some(text);
        self.session.awaiting_abort_end = true;
        if self.config.abort_via_ctrl_c {
            effects.push(Effect::WritePty(vec![CTRL_C]));
        } else {
            effects.push(Effect::SendShell(ShellRequest::Abort));
        }
    }

    // ------------------------------------------------------------------
    // Syncing handshake
    // ------------------------------------------------------------------

    pub(super) fn try_finish_sync(&mut self, effects: &mut Vec<Effect>) {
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
    pub(super) fn enter_prompt(&mut self, pos: Option<CursorPos>, effects: &mut Vec<Effect>) {
        if self.session.mode() != Mode::Syncing || !self.session.awaiting_cursor {
            return;
        }
        effects.push(Effect::CancelTimer(TimerId::CURSOR_QUERY_TIMEOUT));
        if std::mem::take(&mut self.session.boot_timer_armed) {
            effects.push(Effect::CancelTimer(TimerId::BOOT_TIMEOUT));
        }
        self.session.awaiting_cursor = false;
        self.status_segments.clear();
        self.decoder.set_expecting_cursor_report(false);
        let bottom = CursorPos {
            row: self.size.rows.saturating_sub(1),
            col: 0,
        };
        self.cursor_anchor = Some(pos.unwrap_or(bottom));
        if let Some(restored) = self
            .session
            .restore_after_abort
            .take()
            .or_else(|| self.session.restore_draft.take())
        {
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
        self.maybe_refresh_git(effects);
        self.maybe_sync_plugins(effects);
    }

    // ------------------------------------------------------------------
    // Shell frames
    // ------------------------------------------------------------------

    pub(super) fn on_shell(&mut self, frame: ShellFrame, effects: &mut Vec<Effect>) {
        match frame {
            ShellFrame::State(meta) => {
                let changed_dir = meta.cwd != self.last_meta.cwd;
                if changed_dir {
                    self.dirs.on_change(&self.last_meta.cwd, &meta.cwd);
                    self.note_directory(&meta.cwd);
                    if self.git_queried.take().is_some() || !self.last_meta.cwd.is_empty() {
                        self.git_generation = self.git_generation.next();
                    }
                    self.git = None;
                    self.status_segments.clear();
                    self.osc7_sent = None;
                    self.xray.set_task(None);
                    if self.overlay.as_ref().is_some_and(|o| {
                        matches!(
                            o.kind(),
                            crate::OverlayKind::Tasks
                                | crate::OverlayKind::Suggestions
                                | crate::OverlayKind::Output
                                | crate::OverlayKind::Files
                        )
                    }) {
                        self.close_overlay(effects, false);
                    }
                }
                self.last_meta = meta;
                if changed_dir
                    && let Some(overlay) = self.overlay.as_mut()
                    && overlay.kind() == crate::OverlayKind::History
                {
                    overlay.set_history_cwd(&self.last_meta.cwd);
                    if overlay.history_query().place == crate::overlay::HistoryPlace::Here {
                        self.requery_overlay(effects);
                    }
                }
                if (self.session.mode() == Mode::Syncing
                    && (!self.config.defer_sync_to_ready || self.session.sync_requested_for_cycle))
                    || self.session.mode() == Mode::Prompt
                {
                    self.maybe_request_names(effects);
                }
                self.maybe_emit_osc7(effects);
                self.maybe_refresh_git(effects);
                self.maybe_sync_plugins(effects);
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
            ShellFrame::Names(names) => {
                self.session.names_stamp_received = self
                    .session
                    .names_stamp_requested
                    .or(Some(self.last_meta.names_stamp));
                self.install_names(names);
                self.xray.invalidate_risk();
                self.maybe_refresh_git(effects);
                self.flush_deferred_completion(effects);
                if self.session.mode() == Mode::Prompt
                    && self.overlay.is_none()
                    && self
                        .completion_ctx
                        .as_ref()
                        .is_some_and(|ctx| ctx.position_kind == CursorPositionKind::CommandPosition)
                {
                    self.raw_candidates
                        .materialize(&self.menu)
                        .retain(|candidate| candidate.source != SourceId::Builtin);
                    let items = self.name_candidates();
                    self.merge_candidates(items, effects);
                }
                self.redraw_if_prompt(effects);
                self.resolve_unknown_commands(effects);
            }
            ShellFrame::History(entries) => {
                self.typo_cache.take();
                self.history.seed(entries);
                self.on_history_seeded(effects);
            }
            ShellFrame::Vars { generation, states } => {
                self.on_var_states(generation, states, effects);
            }
            ShellFrame::Sync { .. } => {}
        }
    }

    // ------------------------------------------------------------------
    // Resize, timers, signals, exit
    // ------------------------------------------------------------------

    pub(super) fn on_resize(&mut self, size: Size, effects: &mut Vec<Effect>) {
        self.size = size;
        if size.rows < view::MIN_ROWS_FOR_DRAWER {
            self.close_overlay(effects, true);
            self.close_recall_keep(effects);
        }
        effects.push(Effect::ResizePty(size));
        self.redraw_if_prompt(effects);
    }

    pub(super) fn schedule_settle(&self, effects: &mut Vec<Effect>) {
        if self.workspace.accent_steps > 0 {
            effects.push(Effect::SetTimer {
                id: TimerId::PICKER_SETTLE,
                after: crate::Micros::from_millis(40),
            });
        }
    }

    pub(super) fn on_timer(&mut self, id: TimerId, effects: &mut Vec<Effect>) {
        let mode = self.session.mode();
        match id {
            TimerId::PICKER_SETTLE
                if mode == Mode::Prompt
                    && self.overlay.is_some()
                    && self.workspace.accent_steps > 0 =>
            {
                self.workspace.accent_steps = self.workspace.accent_steps.saturating_sub(1);
                self.schedule_settle(effects);
                if let crate::DrawerView::Overlay(view) = &mut self.view_cache.drawer {
                    view.accent_steps = self.workspace.accent_steps;
                    effects.push(Effect::Present(crate::PresentOp::Draw));
                }
            }
            TimerId::BOOT_TIMEOUT => {
                let armed = std::mem::take(&mut self.session.boot_timer_armed);
                if armed && matches!(mode, Mode::Booting | Mode::Syncing) {
                    self.degrade(effects);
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
                if mode == Mode::Prompt
                    && self.overlay.is_none()
                    && self.recall.is_none()
                    && !self.editor.is_empty() =>
            {
                self.start_completion(false, effects);
                self.start_info_query(effects);
                self.start_xray_preview(effects);
                self.resolve_unknown_commands(effects);
            }
            _ => {}
        }
    }

    /// Falls back to transparent passthrough when the handshake never finished.
    pub(super) fn degrade(&mut self, effects: &mut Vec<Effect>) {
        if self.session.awaiting_cursor {
            effects.push(Effect::CancelTimer(TimerId::CURSOR_QUERY_TIMEOUT));
        }
        self.session.awaiting_cursor = false;
        self.session.ready_seen = false;
        self.decoder.set_expecting_cursor_report(false);
        self.pending_events.clear();
        self.prompt_filter.clear();
        let mut held = self.session.sync_typeahead.take().unwrap_or_default();
        held.extend(self.session.take_held());
        self.session.set_mode(Mode::Degraded);
        if !std::mem::replace(&mut self.session.degraded_warned, true) {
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
        }
        let inserts = std::mem::take(&mut self.pending_inserts);
        if !inserts.is_empty() {
            let mut text = Vec::new();
            for line in &inserts {
                for span in &line.spans {
                    text.extend_from_slice(span.text.as_bytes());
                }
                text.extend_from_slice(b"\r\n");
            }
            self.column.reset();
            effects.push(Effect::WriteTerminal(text));
        }
        if !held.is_empty() {
            effects.push(Effect::WritePty(held));
        }
    }

    pub(super) fn on_signal(&mut self, signal: SignalKind, effects: &mut Vec<Effect>) {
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

    pub(super) fn on_pty_closed(&mut self, exit_code: Option<i32>, effects: &mut Vec<Effect>) {
        let tail = self.scanner.finish();
        if self.session.is_passthrough() {
            self.on_pty_items(tail, effects);
        }
        self.shutdown(exit_code.unwrap_or(0), effects);
    }

    /// Closes the viewport and always restores leaked terminal modes
    /// (alt-screen, cursor, mouse, scroll region) before exiting.
    pub(super) fn shutdown(&mut self, code: i32, effects: &mut Vec<Effect>) {
        if self.viewport_height.take().is_some() {
            effects.push(Effect::Present(PresentOp::Close));
            effects.push(Effect::WriteTerminal(BRACKETED_PASTE_OFF.to_vec()));
        }
        let resets = self.scanner.reset_leaked_modes();
        if !resets.is_empty() {
            effects.push(Effect::WriteTerminal(resets));
        }
        self.session.set_mode(Mode::Exited);
        effects.push(Effect::Exit { code });
    }
}
