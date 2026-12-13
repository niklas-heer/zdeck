//! Simulation invariant checkers (I1 through I15).
//!
//! Every checker inspects the production [`zdeck_core::Deck`], the virtual
//! terminal oracle, and the per-dispatch log recorded by [`SimWorld`]. The
//! checkers never mutate deck state except where an invariant is defined by
//! an interaction (I9 types a character and expects the view to change).
//!
//! | Id  | Invariant                                                                 |
//! |-----|---------------------------------------------------------------------------|
//! | I1  | Enter with no selected menu row submits the visible buffer exactly once (also with recall open); `Files`/`Themes` Enter never submits; abbreviations expand on Space only |
//! | I2  | Enter with a selected menu row mutates the buffer and never submits      |
//! | I3  | Scrollback only grows and seeded sentinel lines survive                  |
//! | I4  | `Running` passes program bytes through verbatim (minus markers) and stdin to the PTY |
//! | I5  | No session marker or nonce reaches the terminal; prompt keys never hit the PTY |
//! | I6  | Entering `Prompt` leaves no alt screen or leaked modes; entering `Running` disables paste |
//! | I7  | Menu and ghost derive only from the current generation; closing a `Files` overlay cancels its walk; only the newest `ProjectTasks` scan of the open task picker reaches its rows |
//! | I8  | `desired_height <= rows - 1` (at least 1); no drawer stays open below its minimum height |
//! | I9  | After quiescence with Zsh ready the deck is at `Prompt` and typing changes the view |
//! | I10 | Wrong-nonce markers never change the mode                                |
//! | I11 | Typeahead returned by `Sync` reappears in the editor in order            |
//! | I12 | No faults and bounded state                                              |
//! | I13 | Same seed yields identical traces and terminal contents                  |
//! | I14 | Provider replies (`Event::Query`) never edit the buffer                  |
//! | I15 | Task picker and output picker never submit; task Enter replaces the draft as one undoable edit, any other close keeps it; `Ctrl-E` on one unmarked location prepares an editor command |

use zdeck_core::overlay::{OverlayAccept, OverlayState};
use zdeck_core::syntax::check_completeness;
use zdeck_core::view::MIN_ROWS_FOR_DRAWER;
use zdeck_core::{
    Completeness, DrawerView, Effect, Event, Micros, Mode, OutputTokenKind, OverlayKind, QueryData,
    ShellRequest, SourceId, ViewModel,
};

use crate::fake_zsh::ZshPhase;
use crate::world::{DispatchRecord, SimWorld, TraceEntry};

/// Describes a violated simulation invariant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvariantViolation {
    /// Short invariant identifier (for example, `"I1"`).
    pub id: &'static str,
    /// Human-readable explanation of the failure.
    pub detail: String,
}

impl InvariantViolation {
    /// Creates a violation for invariant `id`.
    #[must_use]
    pub fn new(id: &'static str, detail: impl Into<String>) -> Self {
        Self {
            id,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for InvariantViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.id, self.detail)
    }
}

impl std::error::Error for InvariantViolation {}

/// Result type returned by every checker.
pub type Check = Result<(), InvariantViolation>;

/// Returns `Ok(())` when `cond` holds, otherwise a violation of invariant `id`.
///
/// # Errors
///
/// Returns the violation built from `detail` when `cond` is false.
pub fn ensure(cond: bool, id: &'static str, detail: impl FnOnce() -> String) -> Check {
    if cond {
        Ok(())
    } else {
        Err(InvariantViolation::new(id, detail()))
    }
}

/// Maximum bytes the PTY scanner may legitimately hold back (a partial
/// escape sequence or marker) while in `Running`.
pub const RUNNING_HOLDBACK_MAX: usize = 512;
/// Signature of a known `zdeck-core` overlay bug found by this suite.
///
/// On short terminals (for example `20x4`) `Ctrl-R`/`Alt-C` open an overlay that
/// captures keystrokes while `view().drawer` is `DrawerView::None`, so the
/// user types into an invisible modal.
pub const KNOWN_BUG_INVISIBLE_OVERLAY: &str = "known-bug invisible-overlay";

/// Signature of a known `zdeck-core` continuation race found by this suite.
///
/// After a `cont` (`PS2`) marker the deck sends `Abort` and immediately replays held stdin;
/// a held Enter re-submits before Zsh processed the `Abort`, the `Abort`'s
/// precmd `end` marker is then taken as the end of the *new* submission
/// (`Marker::End` is accepted in `Submitting` without a sequence check), and
/// the deck returns to `Prompt` while Zsh is still at `PS2`. The user's next
/// command is appended to the stale continuation buffer and never runs.
pub const KNOWN_BUG_CONT_RACE: &str = "known-bug cont-abort-race";

/// Upper bound on scheduled deliveries before state is considered unbounded.
pub const MAX_PENDING_DELIVERIES: usize = 50_000;
/// Upper bound on simultaneously armed logical timers.
pub const MAX_ARMED_TIMERS: usize = 32;
/// Upper bound on FIFO requests the fake shell may have queued.
pub const MAX_QUEUED_REQUESTS: usize = 4_096;

/// Snapshot of buffer-derived prompt state used by I2 and I7.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct PromptSnapshot {
    /// Deck mode.
    pub mode: Mode,
    /// Editor text.
    pub buffer: String,
    /// Whether a completion menu row is highlighted.
    pub has_selection: bool,
    /// Whether the completion menu is open.
    pub menu_open: bool,
    /// Whether an overlay (`Ctrl-R`, `Alt-C`, `Ctrl-T`, `F2`) is open.
    pub overlay_open: bool,
    /// Kind of the open overlay.
    pub overlay_kind: Option<OverlayKind>,
    /// Whether accepting the open overlay would act on a row.
    pub overlay_accepts: bool,
    /// Theme highlighted in an open `Themes` overlay.
    pub selected_theme: Option<String>,
    /// Buffer text an overlay accept would install (`ReplaceBuffer`), if any.
    pub overlay_replacement: Option<String>,
    /// Location token highlighted, with nothing marked, in an open `Output` overlay.
    pub output_location: Option<String>,
    /// Whether the Up-key recall drawer is open.
    pub recall_open: bool,
    /// Menu candidate values in display order.
    pub menu_values: Vec<String>,
    /// Ghost suggestion.
    pub ghost: Option<String>,
    /// Full view model.
    pub view: ViewModel,
    /// Number of dispatch records at snapshot time.
    pub dispatch_len: usize,
}

impl PromptSnapshot {
    /// Captures the deck's current prompt state.
    #[must_use]
    pub fn capture(world: &SimWorld) -> Self {
        let deck = &world.deck;
        Self {
            mode: deck.mode(),
            buffer: deck.editor_text().to_owned(),
            has_selection: deck.menu().selected_candidate().is_some(),
            menu_open: deck.is_menu_open(),
            overlay_open: deck.overlay().is_some(),
            overlay_kind: deck.overlay().map(zdeck_core::overlay::OverlayState::kind),
            overlay_accepts: deck
                .overlay()
                .and_then(zdeck_core::overlay::OverlayState::accept)
                .is_some(),
            selected_theme: deck
                .overlay()
                .and_then(|o| o.selected_theme())
                .map(str::to_owned),
            overlay_replacement: deck
                .overlay()
                .and_then(OverlayState::accept)
                .and_then(|accept| match accept {
                    OverlayAccept::ReplaceBuffer(text) => Some(text),
                    _ => None,
                }),
            output_location: deck.overlay().and_then(selected_output_location),
            recall_open: deck.recall().is_some(),
            menu_values: menu_values(world),
            ghost: deck.ghost().map(str::to_owned),
            view: deck.view().clone(),
            dispatch_len: world.dispatches().len(),
        }
    }
}

/// Returns the highlighted `Location` token of an `Output` overlay with no marks.
fn selected_output_location(overlay: &OverlayState) -> Option<String> {
    if overlay.kind() != OverlayKind::Output || !overlay.marked().is_empty() {
        return None;
    }
    let key = overlay.selected_key()?;
    overlay
        .output_tokens()
        .iter()
        .find(|token| token.value == key && token.kind == OutputTokenKind::Location)
        .map(|token| token.value.clone())
}

/// Splits a `path:line[:col]` location into its path and line.
#[must_use]
pub fn split_location(location: &str) -> Option<(&str, &str)> {
    let mut parts = location.split(':');
    let path = parts.next().filter(|p| !p.is_empty())?;
    let line = parts
        .next()
        .filter(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit()))?;
    Some((path, line))
}

/// Returns every `Submit` text in `effects`.
fn submits_in<'a>(effects: &[&'a Effect]) -> Vec<&'a str> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::SendShell(ShellRequest::Submit { text }) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// Returns the open menu's candidate values in display order.
#[must_use]
pub fn menu_values(world: &SimWorld) -> Vec<String> {
    world
        .deck
        .menu()
        .items()
        .iter()
        .map(|ranked| ranked.candidate.value.clone())
        .collect()
}

/// Returns the event that started `record`.
#[must_use]
pub fn dispatch_event<'a>(world: &'a SimWorld, record: &DispatchRecord) -> Option<&'a Event> {
    match world.trace().get(record.trace_index) {
        Some(TraceEntry::Event { event, .. }) => Some(event),
        _ => None,
    }
}

/// Returns every effect emitted by the dispatch at `index` in [`SimWorld::dispatches`].
#[must_use]
pub fn dispatch_effects(world: &SimWorld, index: usize) -> Vec<&Effect> {
    let records = world.dispatches();
    let Some(record) = records.get(index) else {
        return Vec::new();
    };
    let end = records
        .get(index.saturating_add(1))
        .map_or_else(|| world.trace().len(), |next| next.trace_index);
    let start = record.trace_index.saturating_add(1);
    world
        .trace()
        .get(start..end)
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| match entry {
            TraceEntry::Effect { effect, .. } => Some(effect),
            _ => None,
        })
        .collect()
}

/// Removes every complete OSC 7734 marker carrying `nonce` from `bytes`.
///
/// An unterminated trailing marker is left in place, so the result is always
/// a prefix-consistent view of what the outer terminal should eventually see.
#[must_use]
pub fn strip_session_markers(bytes: &[u8], nonce: &str) -> Vec<u8> {
    let prefix = format!("\x1b]7734;{nonce};").into_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        if rest.starts_with(&prefix) {
            let body = rest.get(prefix.len()..).unwrap_or_default();
            if let Some(end) = find_osc_end(body) {
                rest = body.get(end..).unwrap_or_default();
                continue;
            }
            out.extend_from_slice(rest);
            break;
        }
        let Some((&head, tail)) = rest.split_first() else {
            break;
        };
        out.push(head);
        rest = tail;
    }
    out
}

/// Returns the index just past the OSC terminator (`BEL` or `ESC \`).
fn find_osc_end(body: &[u8]) -> Option<usize> {
    let mut iter = body.iter().enumerate().peekable();
    while let Some((index, &byte)) = iter.next() {
        if byte == 0x07 {
            return Some(index.saturating_add(1));
        }
        if byte == 0x1b && iter.peek().is_some_and(|(_, b)| **b == b'\\') {
            return Some(index.saturating_add(2));
        }
    }
    None
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Streaming checker that audits every dispatch exactly once.
#[derive(Debug, Clone, Default)]
pub struct InvariantChecker {
    nonce: String,
    dispatch_cursor: usize,
    trace_cursor: usize,
    running_in: Vec<u8>,
    running_out: Vec<u8>,
    sentinels: Vec<String>,
    sentinels_armed: bool,
    last_scrollback_rows: usize,
    checks: u64,
}

impl InvariantChecker {
    /// Creates a checker for `world`'s session nonce.
    #[must_use]
    pub fn new(world: &SimWorld) -> Self {
        Self {
            nonce: world.zsh.nonce().to_owned(),
            ..Self::default()
        }
    }

    /// Returns how many individual invariant assertions passed.
    #[must_use]
    pub const fn checks(&self) -> u64 {
        self.checks
    }

    const fn tick(&mut self) {
        self.checks = self.checks.saturating_add(1);
    }

    /// Writes seeded sentinel lines (pre-existing shell history) into the
    /// virtual terminal and arms I3 to watch them.
    ///
    /// Terminals narrower than 12 columns or shorter than 2 rows get no
    /// sentinels: the lines would wrap and `vt100` cannot wrap a 1-row grid.
    pub fn seed_sentinels(&mut self, world: &mut SimWorld, count: usize) {
        let size = world.vterm.size();
        if size.rows < 2 || size.cols < 12 {
            return;
        }
        let tag = world.seed() & 0xffff;
        for index in 0..count {
            let line = format!("#S{index}-{tag:04x}");
            world.vterm.process(format!("{line}\r\n").as_bytes());
            self.sentinels.push(line);
        }
        self.sentinels_armed = !self.sentinels.is_empty();
    }

    /// Stops watching sentinels (after a legitimate destructive operation such
    /// as `Ctrl-L` or a terminal resize that `vt100` truncates).
    pub const fn disarm_sentinels(&mut self) {
        self.sentinels_armed = false;
    }

    /// Returns whether I3 is still watching sentinel lines.
    #[must_use]
    pub const fn sentinels_armed(&self) -> bool {
        self.sentinels_armed
    }

    /// Audits every dispatch recorded since the last call (I4, I5, I6, I8, I12).
    ///
    /// # Errors
    ///
    /// Returns the first violated invariant.
    pub fn observe(&mut self, world: &SimWorld) -> Check {
        let records = world.dispatches();
        while self.dispatch_cursor < records.len() {
            let index = self.dispatch_cursor;
            self.dispatch_cursor = index.saturating_add(1);
            let Some(record) = records.get(index) else {
                break;
            };
            self.check_dispatch(world, index, record)?;
        }
        self.check_global(world)
    }

    fn check_dispatch(&mut self, world: &SimWorld, index: usize, record: &DispatchRecord) -> Check {
        let event = dispatch_event(world, record);
        let effects = dispatch_effects(world, index);

        // I8: viewport height never exceeds the terminal minus one row.
        let limit = record.size_after.rows.saturating_sub(1).max(1);
        ensure(record.desired_height <= limit, "I8", || {
            format!(
                "desired_height {} > {limit} at size {:?} (dispatch {index})",
                record.desired_height, record.size_after
            )
        })?;
        self.tick();
        self.check_ui_transition(record, event, &effects, index)?;

        // I5: keystrokes typed at the prompt never reach the PTY raw.
        if let Some(Event::Stdin(_)) = event
            && matches!(
                record.mode_before,
                Mode::Prompt | Mode::Syncing | Mode::Submitting
            )
        {
            let leaked = effects.iter().any(|e| matches!(e, Effect::WritePty(_)));
            ensure(!leaked, "I5", || {
                format!(
                    "stdin in {:?} produced WritePty (dispatch {index})",
                    record.mode_before
                )
            })?;
            self.tick();
        }

        // I4: Running passthrough is verbatim in both directions.
        self.check_running(record, event, &effects, index)?;

        // I6: clean terminal modes at mode boundaries.
        if record.mode_after == Mode::Prompt && record.mode_before != Mode::Prompt {
            let modes = record.term_modes;
            ensure(
                !record.term_alt_screen
                    && !modes.mouse_tracking
                    && !modes.scroll_region_set
                    && !modes.cursor_hidden,
                "I6",
                || {
                    format!(
                        "entered Prompt from {:?} with alt={} modes={modes:?} (dispatch {index})",
                        record.mode_before, record.term_alt_screen
                    )
                },
            )?;
            self.tick();
        }
        if record.mode_after == Mode::Running && record.mode_before != Mode::Running {
            ensure(!record.term_modes.bracketed_paste, "I6", || {
                format!("entered Running with bracketed paste still on (dispatch {index})")
            })?;
            self.tick();
        }
        Ok(())
    }

    /// I7 (`Files` walk cancellation), I8 (drawers on short terminals), and I14.
    fn check_ui_transition(
        &mut self,
        record: &DispatchRecord,
        event: Option<&Event>,
        effects: &[&Effect],
        index: usize,
    ) -> Check {
        let (before, after) = (&record.ui_before, &record.ui_after);

        // I14: provider replies only enrich rows; they never edit the buffer.
        if let Some(Event::Query(reply)) = event {
            ensure(before.editor == after.editor, "I14", || {
                format!(
                    "{:?} reply for {:?} changed editor {:?} -> {:?} (dispatch {index})",
                    reply.source, reply.generation, before.editor, after.editor
                )
            })?;
            self.tick();
        }

        // I7: a closed (or replaced) `Files` overlay cancels its streaming walk.
        if let Some(walk) = before.files_walk
            && after.files_walk != Some(walk)
        {
            let cancelled = effects
                .iter()
                .any(|e| matches!(e, Effect::CancelSource(SourceId::Files)));
            ensure(cancelled, "I7", || {
                format!(
                    "Files overlay (walk {walk:?}) closed without CancelSource(Files) \
                     (dispatch {index})"
                )
            })?;
            self.tick();
        }

        self.check_task_and_output_pickers(record, event, effects, index)?;

        // I8: no drawer (overlay or recall) stays open on a terminal too short to show it.
        if record.size_after.rows < MIN_ROWS_FOR_DRAWER {
            ensure(after.overlay.is_none() && !after.recall_open, "I8", || {
                format!(
                    "drawer open at {:?} (overlay {:?}, recall {}) (dispatch {index})",
                    record.size_after, after.overlay, after.recall_open
                )
            })?;
            self.tick();
        }
        Ok(())
    }

    /// I7 (stale task scans) and I15 (task and output pickers never submit,
    /// and only an explicit accept edits the draft).
    fn check_task_and_output_pickers(
        &mut self,
        record: &DispatchRecord,
        event: Option<&Event>,
        effects: &[&Effect],
        index: usize,
    ) -> Check {
        let (before, after) = (&record.ui_before, &record.ui_after);

        // I7: a scan for a dismissed or reopened picker never reaches its rows
        // and never reopens a picker.
        if let Some(Event::Query(reply)) = event
            && matches!(reply.outcome, Ok(QueryData::ProjectTasks { .. }))
        {
            let current = before.overlay == Some(OverlayKind::Tasks)
                && record.tasks_scan_before == Some(reply.generation);
            if !current {
                ensure(
                    after.overlay == before.overlay && after.task_rows == before.task_rows,
                    "I7",
                    || {
                        format!(
                            "stale ProjectTasks scan {:?} (newest {:?}) changed the picker: \
                             {:?} {:?} -> {:?} {:?} (dispatch {index})",
                            reply.generation,
                            record.tasks_scan_before,
                            before.overlay,
                            before.task_rows,
                            after.overlay,
                            after.task_rows
                        )
                    },
                )?;
                self.tick();
            }
        }

        let picker = before.overlay.filter(|kind| {
            matches!(
                kind,
                OverlayKind::Tasks | OverlayKind::Suggestions | OverlayKind::Output
            )
        });
        let Some(kind) = picker else {
            return Ok(());
        };

        // I15: one keystroke inside the task or output picker never submits.
        // (A stdin chunk with several line breaks may accept and then submit
        // on purpose; workloads never send one while a picker is open.)
        let single_key = match event {
            Some(Event::Stdin(bytes)) => {
                bytes.iter().filter(|b| matches!(b, b'\r' | b'\n')).count() <= 1
            }
            _ => true,
        };
        if single_key {
            let submits = submits_in(effects);
            ensure(submits.is_empty(), "I15", || {
                format!("{kind:?} picker submitted {submits:?} (dispatch {index})")
            })?;
            self.tick();
        }

        // I15: closing the task picker any way but an explicit accept keeps the draft.
        let dismissed_without_accept = match event {
            Some(Event::Stdin(bytes)) => matches!(bytes.as_slice(), b"\x1b" | b"\x03"),
            Some(_) => true,
            None => false,
        };
        if matches!(kind, OverlayKind::Tasks | OverlayKind::Suggestions)
            && after.overlay != Some(kind)
            && dismissed_without_accept
        {
            ensure(after.editor == before.editor, "I15", || {
                format!(
                    "dismissing the task picker changed the draft {:?} -> {:?} (dispatch {index})",
                    before.editor, after.editor
                )
            })?;
            self.tick();
        }
        Ok(())
    }

    fn check_running(
        &mut self,
        record: &DispatchRecord,
        event: Option<&Event>,
        effects: &[&Effect],
        index: usize,
    ) -> Check {
        let stays_running =
            record.mode_before == Mode::Running && record.mode_after == Mode::Running;
        match event {
            Some(Event::Stdin(bytes)) if record.mode_before == Mode::Running => {
                let written: Vec<&[u8]> = effects
                    .iter()
                    .filter_map(|e| match e {
                        Effect::WritePty(b) => Some(b.as_slice()),
                        _ => None,
                    })
                    .collect();
                let expected: Vec<&[u8]> = if bytes.is_empty() {
                    Vec::new()
                } else {
                    vec![bytes.as_slice()]
                };
                ensure(written == expected, "I4", || {
                    format!("stdin {bytes:?} in Running became {written:?} (dispatch {index})")
                })?;
                self.tick();
            }
            Some(Event::Pty(bytes)) if stays_running => {
                self.running_in.extend_from_slice(bytes);
                for effect in effects {
                    if let Effect::WriteTerminal(out) = effect {
                        self.running_out.extend_from_slice(out);
                    }
                }
                let expected = strip_session_markers(&self.running_in, &self.nonce);
                ensure(expected.starts_with(&self.running_out), "I4", || {
                    format!(
                        "Running output diverged from program bytes (dispatch {index}): \
                         program={:?} terminal={:?}",
                        String::from_utf8_lossy(&expected),
                        String::from_utf8_lossy(&self.running_out)
                    )
                })?;
                let lag = expected.len().saturating_sub(self.running_out.len());
                ensure(lag <= RUNNING_HOLDBACK_MAX, "I4", || {
                    format!("Running held back {lag} program bytes (dispatch {index})")
                })?;
                self.tick();
            }
            _ => {}
        }
        if !stays_running {
            self.running_in.clear();
            self.running_out.clear();
        }
        Ok(())
    }

    fn check_global(&mut self, world: &SimWorld) -> Check {
        // I5: no session marker or nonce ever reached the outer terminal.
        ensure(!world.vterm.leaked_private_osc(), "I5", || {
            String::from("session OSC 7734 marker or nonce reached the terminal")
        })?;
        self.tick();

        // I5: the discovery hint is one plain line that never carries the nonce.
        if let Some(hint) = world.deck.view().status.shortcut_hint.as_deref() {
            ensure(
                !hint.chars().any(char::is_control)
                    && !contains_nonce(hint.as_bytes(), &self.nonce),
                "I5",
                || format!("unsafe shortcut hint {hint:?}"),
            )?;
            self.tick();
        }

        // I12: no harness faults (presenter errors, livelock) and bounded state.
        let trace = world.trace();
        let new_entries = trace.get(self.trace_cursor..).unwrap_or_default();
        if let Some(TraceEntry::Fault { at, detail }) = new_entries
            .iter()
            .find(|e| matches!(e, TraceEntry::Fault { .. }))
        {
            return Err(InvariantViolation::new(
                "I12",
                format!("fault at {at:?}: {detail}"),
            ));
        }
        self.trace_cursor = trace.len();
        ensure(
            world.pending_deliveries() <= MAX_PENDING_DELIVERIES,
            "I12",
            || format!("{} pending deliveries", world.pending_deliveries()),
        )?;
        ensure(world.timers.len() <= MAX_ARMED_TIMERS, "I12", || {
            format!("{} armed timers", world.timers.len())
        })?;
        ensure(
            world.zsh.queued_requests() <= MAX_QUEUED_REQUESTS,
            "I12",
            || format!("{} queued FIFO requests", world.zsh.queued_requests()),
        )?;
        self.tick();
        Ok(())
    }

    /// I3: scrollback above the viewport only grows and sentinels survive.
    ///
    /// This replays the full terminal log, so callers run it at checkpoints
    /// rather than after every step.
    ///
    /// # Errors
    ///
    /// Returns an `I3` violation when a sentinel line vanished, was reordered,
    /// or the scrollback shrank.
    pub fn check_scrollback(&mut self, world: &SimWorld) -> Check {
        if world.vterm.in_alt_screen() {
            return Ok(());
        }
        let lines = world.vterm.scrollback_and_visible();
        let rows = usize::from(world.vterm.size().rows);
        let scrollback = lines.len().saturating_sub(rows);
        if scrollback.saturating_add(rows) >= world.config.scrollback_len {
            // Capacity eviction legitimately drops the oldest rows.
            self.sentinels_armed = false;
        }
        if !self.sentinels_armed {
            self.last_scrollback_rows = scrollback;
            return Ok(());
        }
        ensure(scrollback >= self.last_scrollback_rows, "I3", || {
            format!(
                "scrollback shrank from {} to {scrollback} rows",
                self.last_scrollback_rows
            )
        })?;
        self.last_scrollback_rows = scrollback;
        let mut wanted = self.sentinels.iter().peekable();
        for line in &lines {
            if wanted.peek().is_some_and(|s| line.trim_end() == s.as_str()) {
                wanted.next();
            }
        }
        let missing: Vec<&String> = wanted.collect();
        ensure(missing.is_empty(), "I3", || {
            format!("sentinel lines lost or overwritten: {missing:?}")
        })?;
        self.tick();
        Ok(())
    }

    /// I1/I2: audits the dispatch triggered by an Enter keypress.
    ///
    /// `before` must be captured immediately before Enter was fed.
    ///
    /// # Errors
    ///
    /// Returns an `I1` or `I2` violation.
    pub fn check_enter(&mut self, world: &SimWorld, before: &PromptSnapshot) -> Check {
        if before.mode != Mode::Prompt {
            return Ok(());
        }
        let effects = dispatch_effects(world, before.dispatch_len);
        let submits: Vec<&str> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::SendShell(ShellRequest::Submit { text }) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if before.overlay_open {
            check_overlay_enter(world, before, &effects, &submits)?;
        } else if before.has_selection {
            ensure(submits.is_empty(), "I2", || {
                format!("Enter on a selected menu row submitted {submits:?}")
            })?;
            let mutated = world.deck.editor_text() != before.buffer || !world.deck.is_menu_open();
            ensure(mutated, "I2", || {
                format!(
                    "Enter on a selected menu row left buffer {:?} and menu untouched",
                    before.buffer
                )
            })?;
        } else if !before.buffer.is_empty()
            && matches!(
                check_completeness(&before.buffer),
                Completeness::Incomplete(_)
            )
        {
            ensure(submits.is_empty(), "I1", || {
                format!(
                    "incomplete buffer {:?} was submitted as {submits:?}",
                    before.buffer
                )
            })?;
        } else {
            ensure(
                submits.len() == 1 && submits.first() == Some(&before.buffer.as_str()),
                "I1",
                || {
                    format!(
                        "Enter on buffer {:?} (recall open: {}) produced submits {submits:?}",
                        before.buffer, before.recall_open
                    )
                },
            )?;
        }
        if before.recall_open {
            ensure(world.deck.recall().is_none(), "I1", || {
                String::from("Enter left the recall drawer open")
            })?;
        }
        self.tick();
        Ok(())
    }

    /// I1: typing a configured abbreviation and Space at an empty prompt
    /// expands it, and only then (`before` was captured before typing).
    ///
    /// # Errors
    ///
    /// Returns an `I1` violation.
    pub fn check_abbr_space(
        &mut self,
        world: &SimWorld,
        before: &PromptSnapshot,
        abbr: &str,
    ) -> Check {
        let clean = before.mode == Mode::Prompt
            && world.deck.mode() == Mode::Prompt
            && before.buffer.is_empty()
            && !before.overlay_open
            && !before.recall_open;
        if !clean {
            return Ok(());
        }
        let Some(expansion) = world.deck.config().abbrs.get(abbr) else {
            return Ok(());
        };
        let expected = format!("{expansion} ");
        ensure(world.deck.editor_text() == expected, "I1", || {
            format!(
                "abbreviation {abbr:?} + Space produced {:?}, expected {expected:?}",
                world.deck.editor_text()
            )
        })?;
        self.tick();
        Ok(())
    }

    /// I7: a reply for a stale generation left menu, ghost, and view untouched.
    ///
    /// # Errors
    ///
    /// Returns an `I7` violation.
    pub fn check_reply_ignored(&mut self, world: &SimWorld, before: &PromptSnapshot) -> Check {
        let after = PromptSnapshot::capture(world);
        // Outside `Prompt` the cached view may still be the constructor's
        // placeholder until the first event refreshes it, so only compare the
        // buffer-derived state there.
        let view_same = before.mode != Mode::Prompt || after.view == before.view;
        ensure(
            after.menu_values == before.menu_values
                && after.ghost == before.ghost
                && after.buffer == before.buffer
                && view_same,
            "I7",
            || {
                format!(
                    "stale reply changed state: menu {:?} -> {:?}, ghost {:?} -> {:?}",
                    before.menu_values, after.menu_values, before.ghost, after.ghost
                )
            },
        )?;
        self.tick();
        Ok(())
    }

    /// I10: the dispatches since `before` (a spoofed marker injection) did not
    /// change the deck mode.
    ///
    /// # Errors
    ///
    /// Returns an `I10` violation.
    pub fn check_mode_unchanged(&mut self, world: &SimWorld, before: &PromptSnapshot) -> Check {
        let records = world
            .dispatches()
            .get(before.dispatch_len..)
            .unwrap_or_default();
        for record in records {
            ensure(record.mode_before == record.mode_after, "I10", || {
                format!(
                    "wrong-nonce marker moved mode {:?} -> {:?}",
                    record.mode_before, record.mode_after
                )
            })?;
        }
        ensure(world.deck.mode() == before.mode, "I10", || {
            format!(
                "wrong-nonce marker moved mode {:?} -> {:?}",
                before.mode,
                world.deck.mode()
            )
        })?;
        self.tick();
        Ok(())
    }

    /// I15: `Ctrl-E` in the output picker never submits. On one unmarked
    /// `Location` row it closes the picker and leaves an editor command naming
    /// that path and line; with marked rows it leaves the draft alone.
    ///
    /// `before` must be captured immediately before `Ctrl-E` was fed.
    ///
    /// # Errors
    ///
    /// Returns an `I15` violation.
    pub fn check_output_prepare(&mut self, world: &SimWorld, before: &PromptSnapshot) -> Check {
        if before.mode != Mode::Prompt || before.overlay_kind != Some(OverlayKind::Output) {
            return Ok(());
        }
        let effects = dispatch_effects(world, before.dispatch_len);
        let submits = submits_in(&effects);
        ensure(submits.is_empty(), "I15", || {
            format!("Ctrl-E in the output picker submitted {submits:?}")
        })?;
        let editor = world.deck.editor_text();
        let marked = world.deck.overlay().is_some_and(|o| !o.marked().is_empty());
        if before.output_location.is_some()
            && zdeck_core::output::canonical_editor_name(&world.deck.config().output_editor)
                .is_none()
        {
            ensure(
                editor == before.buffer && world.deck.overlay().is_some(),
                "I15",
                || "Unsupported editor changed the draft or dismissed output".into(),
            )?;
        } else if let Some((path, line)) =
            before.output_location.as_deref().and_then(split_location)
        {
            ensure(
                world.deck.overlay().is_none()
                    && editor != before.buffer
                    && editor.contains(path)
                    && editor.contains(line)
                    && !editor.contains('\n'),
                "I15",
                || {
                    format!(
                        "Ctrl-E on location {:?} left overlay {:?} and editor {:?} -> {editor:?}",
                        before.output_location,
                        world.deck.overlay().map(OverlayState::kind),
                        before.buffer
                    )
                },
            )?;
        } else if marked {
            ensure(editor == before.buffer, "I15", || {
                format!(
                    "Ctrl-E with marked output rows changed the draft {:?} -> {editor:?}",
                    before.buffer
                )
            })?;
        }
        self.tick();
        Ok(())
    }

    /// I15: one undo after accepting a task restores the draft exactly, and
    /// redo reinstalls the task (`accepted` is the editor right after Enter).
    ///
    /// # Errors
    ///
    /// Returns an `I15` violation.
    pub fn check_task_undo(
        &mut self,
        world: &SimWorld,
        draft: &str,
        accepted: &str,
        after_undo: &str,
        after_redo: &str,
    ) -> Check {
        ensure(after_undo == draft && after_redo == accepted, "I15", || {
            format!(
                "task accept was not one undoable edit: draft {draft:?}, accepted {accepted:?}, \
                 undo {after_undo:?}, redo {after_redo:?} (mode {:?})",
                world.deck.mode()
            )
        })?;
        self.tick();
        Ok(())
    }

    /// I9: after quiescence with Zsh idle at a prompt, the deck is at
    /// `Prompt` and typing a character changes the view.
    ///
    /// Returns `Ok(false)` when the precondition does not hold (shell busy,
    /// exited, or the deck legitimately degraded).
    ///
    /// # Errors
    ///
    /// Returns an `I9` violation.
    pub fn check_quiescent_prompt(
        &mut self,
        world: &mut SimWorld,
    ) -> Result<bool, InvariantViolation> {
        world.run_until_quiet(Micros::from_secs(30));
        self.observe(world)?;
        let shell_idle = matches!(world.zsh.phase(), ZshPhase::Prompt | ZshPhase::Continuation);
        let deck_mode = world.deck.mode();
        if !shell_idle
            || world.exit_code().is_some()
            || matches!(deck_mode, Mode::Degraded | Mode::Exited)
        {
            return Ok(false);
        }
        ensure(
            !(deck_mode == Mode::Prompt && world.zsh.phase() == ZshPhase::Continuation),
            "I9",
            || {
                format!(
                    "{KNOWN_BUG_CONT_RACE}: deck shows a fresh prompt while Zsh is still at PS2 \
                     (deck editor {:?})",
                    world.deck.editor_text()
                )
            },
        )?;
        ensure(deck_mode == Mode::Prompt, "I9", || {
            format!(
                "quiescent with Zsh {:?} but deck stuck in {deck_mode:?}",
                world.zsh.phase()
            )
        })?;
        let before = world.deck.view().clone();
        let overlay_open = world.deck.overlay().is_some();
        world.stdin(b"z");
        world.run_until_quiet(Micros::from_secs(30));
        self.observe(world)?;
        ensure(world.deck.view() != &before, "I9", || {
            let hidden = overlay_open && matches!(before.drawer, DrawerView::None);
            if hidden {
                format!(
                    "{KNOWN_BUG_INVISIBLE_OVERLAY}: overlay is open but not rendered at {:?} \
                     (desired_height {}), so typed characters are swallowed invisibly",
                    before.size, before.desired_height
                )
            } else {
                String::from("typing a character at the quiescent prompt did not change the view")
            }
        })?;
        self.tick();
        Ok(true)
    }

    /// I11: typeahead typed while a command ran reappears in the editor in
    /// order and Zsh never executed it on its own.
    ///
    /// # Errors
    ///
    /// Returns an `I11` violation.
    pub fn check_typeahead(
        &mut self,
        world: &SimWorld,
        typeahead: &str,
        commands_before: usize,
        submitted: &[String],
    ) -> Check {
        let editor = world.deck.editor_text();
        let bounced = submitted
            .iter()
            .any(|cmd| editor.starts_with(&format!("{cmd}\n")))
            && world.zsh.commands_run().len() == commands_before;
        ensure(editor == typeahead, "I11", || {
            if bounced {
                format!(
                    "{KNOWN_BUG_CONT_RACE}: submitted {submitted:?} bounced back as {editor:?} \
                     instead of running (typeahead {typeahead:?})"
                )
            } else {
                format!("typeahead {typeahead:?} reappeared as {editor:?}")
            }
        })?;
        let ran = world
            .zsh
            .commands_run()
            .get(commands_before..)
            .unwrap_or_default();
        ensure(ran == submitted, "I11", || {
            format!("Zsh ran {ran:?} but zdeck only submitted {submitted:?}")
        })?;
        self.tick();
        Ok(())
    }
}

/// I1 for Enter inside an overlay: `Files` inserts and `Themes` commits,
/// neither ever submits; `History`/`Directory` submit at most once.
fn check_overlay_enter(
    world: &SimWorld,
    before: &PromptSnapshot,
    effects: &[&Effect],
    submits: &[&str],
) -> Check {
    // An early Enter in the task picker (no row yet) keeps it open on purpose.
    let may_stay_open = matches!(
        before.overlay_kind,
        Some(OverlayKind::Tasks | OverlayKind::Suggestions)
    ) && before.overlay_replacement.is_none();
    ensure(
        world.deck.overlay().is_none()
            || may_stay_open
            || before.overlay_kind == Some(OverlayKind::Actions),
        "I1",
        || format!("Enter left the {:?} overlay open", before.overlay_kind),
    )?;
    match before.overlay_kind {
        Some(OverlayKind::Files) => check_files_enter(world, before, effects, submits)?,
        Some(OverlayKind::Actions) => {
            ensure(
                submits.is_empty() && world.deck.editor_text() == before.buffer,
                "I1",
                || "Actions Enter submitted or changed the draft".into(),
            )?;
        }
        Some(OverlayKind::Themes) => {
            let commits: Vec<&str> = effects
                .iter()
                .filter_map(|e| match e {
                    Effect::CommitTheme(name) => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            let reverted = effects.iter().any(|e| matches!(e, Effect::RevertTheme));
            let expected: Vec<&str> = before.selected_theme.as_deref().into_iter().collect();
            ensure(
                submits.is_empty()
                    && commits == expected
                    && reverted == before.selected_theme.is_none()
                    && world.deck.editor_text() == before.buffer,
                "I1",
                || {
                    format!(
                        "Themes Enter on {:?}: commits {commits:?}, revert {reverted}, \
                         submits {submits:?}, editor {:?} -> {:?}",
                        before.selected_theme,
                        before.buffer,
                        world.deck.editor_text()
                    )
                },
            )?;
            if let Some(name) = before.selected_theme.as_deref() {
                ensure(world.committed_theme() == name, "I1", || {
                    format!(
                        "committed theme is {:?}, expected {name:?}",
                        world.committed_theme()
                    )
                })?;
            }
        }
        Some(OverlayKind::Tasks | OverlayKind::Suggestions) => {
            ensure(submits.is_empty(), "I15", || {
                format!("Tasks overlay Enter submitted {submits:?}")
            })?;
            let expected = before
                .overlay_replacement
                .as_deref()
                .unwrap_or(before.buffer.as_str());
            ensure(
                before.overlay_accepts == before.overlay_replacement.is_some()
                    && world.deck.editor_text() == expected,
                "I15",
                || {
                    format!(
                        "Tasks overlay Enter (accept {:?}) left editor {:?} -> {:?}",
                        before.overlay_replacement,
                        before.buffer,
                        world.deck.editor_text()
                    )
                },
            )?;
        }
        Some(OverlayKind::Output | OverlayKind::Trust) => {
            ensure(submits.is_empty(), "I1", || {
                format!(
                    "{:?} overlay Enter submitted {submits:?}",
                    before.overlay_kind
                )
            })?;
        }
        Some(OverlayKind::History | OverlayKind::Directory) | None => {
            ensure(submits.len() <= 1, "I1", || {
                format!("overlay Enter submitted {} times", submits.len())
            })?;
        }
    }
    Ok(())
}

fn check_files_enter(
    world: &SimWorld,
    before: &PromptSnapshot,
    effects: &[&Effect],
    submits: &[&str],
) -> Check {
    ensure(submits.is_empty(), "I1", || {
        format!("Files overlay Enter submitted {submits:?}")
    })?;
    let inserted = world.deck.editor_text() != before.buffer;
    ensure(inserted == before.overlay_accepts, "I1", || {
        format!(
            "Files overlay Enter (row selected: {}) left editor {:?} -> {:?}",
            before.overlay_accepts,
            before.buffer,
            world.deck.editor_text()
        )
    })?;
    let cancelled = effects
        .iter()
        .any(|e| matches!(e, Effect::CancelSource(SourceId::Files)));
    ensure(cancelled, "I7", || {
        String::from("Files overlay Enter did not cancel the walk")
    })?;
    Ok(())
}

/// I13: two runs of the same seed produced identical traces and terminals.
///
/// # Errors
///
/// Returns an `I13` violation naming the first divergent trace entry.
pub fn check_determinism(a: &SimWorld, b: &SimWorld) -> Check {
    if let Some(index) = a.first_divergence(b) {
        return Err(InvariantViolation::new(
            "I13",
            format!(
                "seed {} diverged at trace entry {index}: {:?} vs {:?}",
                a.seed(),
                a.trace().get(index),
                b.trace().get(index)
            ),
        ));
    }
    ensure(
        a.vterm.contents() == b.vterm.contents()
            && a.vterm.cursor_pos() == b.vterm.cursor_pos()
            && a.vterm.bytes_processed() == b.vterm.bytes_processed(),
        "I13",
        || format!("seed {} produced different terminal contents", a.seed()),
    )
}

/// Returns `true` if `bytes` contains the raw session `nonce`.
#[must_use]
pub fn contains_nonce(bytes: &[u8], nonce: &str) -> bool {
    contains(bytes, nonce.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::strip_session_markers;

    #[test]
    fn strips_complete_markers_and_keeps_partial_tail() {
        let n = "abc";
        let input = b"hi\x1b]7734;abc;end;1;0;0\x07there\x1b]7734;abc;rea";
        assert_eq!(
            strip_session_markers(input, n),
            b"hithere\x1b]7734;abc;rea".to_vec()
        );
        let st = b"a\x1b]7734;abc;cont\x1b\\b";
        assert_eq!(strip_session_markers(st, n), b"ab".to_vec());
        let foreign = b"\x1b]7734;abd;end\x07";
        assert_eq!(strip_session_markers(foreign, n), foreign.to_vec());
    }
}
