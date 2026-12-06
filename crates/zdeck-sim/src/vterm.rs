//! Virtual terminal oracle wrapping `vt100` and `vte` sequence checks.
//!
//! [`VirtualTerminal`] plays the role of the user's outer terminal emulator.
//! Every byte `zdeck` writes is fed to two independent parsers:
//!
//! - a [`vt100::Parser`] that maintains the screen grid, cursor, and scrollback;
//! - a [`vte::Parser`] driving a [`SequenceAudit`] listener that checks
//!   control sequences are well formed, tracks terminal modes independently,
//!   detects cursor-position queries (`CSI 6n`), and flags any private
//!   OSC 7734 marker or session nonce that leaked to the outer terminal.
//!
//! The two parsers are compared by [`VirtualTerminal::oracle_disagreements`].

use std::collections::{BTreeMap, VecDeque};

use zdeck_core::{CursorPos, Size, TerminalModes};

/// Private OSC number used by the Zsh lifecycle marker protocol.
pub const PRIVATE_OSC: &[u8] = b"7734";

/// Independent `vte`-driven listener auditing every control sequence.
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct SequenceAudit {
    nonce: Vec<u8>,
    rows: u16,
    leaked_private_osc: bool,
    foreign_private_osc: usize,
    malformed: Vec<String>,
    dsr_pending_flag: bool,
    dsr_queries: usize,
    modes: TerminalModes,
    mouse_reporting: bool,
    legacy_alt_screen_used: bool,
    kitty_depth: u32,
    osc_counts: BTreeMap<String, usize>,
}

impl SequenceAudit {
    fn new(nonce: &str, rows: u16) -> Self {
        Self {
            nonce: nonce.as_bytes().to_vec(),
            rows,
            ..Self::default()
        }
    }

    const fn set_private_mode(&mut self, mode: u16, on: bool) {
        match mode {
            1 => self.modes.app_cursor_keys = on,
            25 => self.modes.cursor_hidden = !on,
            47 | 1047 => {
                self.legacy_alt_screen_used = true;
                self.modes.alt_screen = on;
            }
            1049 => self.modes.alt_screen = on,
            1000 | 1002 | 1003 => {
                self.mouse_reporting = on;
                self.modes.mouse_tracking = on;
            }
            1006 => self.modes.mouse_tracking = on || self.mouse_reporting,
            1004 => self.modes.focus_events = on,
            2004 => self.modes.bracketed_paste = on,
            _ => {}
        }
    }

    fn set_scroll_region(&mut self, params: &[u16]) {
        let top = params.first().copied().unwrap_or(0);
        let bottom = params.get(1).copied().unwrap_or(0);
        let full_top = top <= 1;
        let full_bottom = bottom == 0 || bottom >= self.rows;
        self.modes.scroll_region_set = !(full_top && full_bottom);
    }

    fn reset_all(&mut self) {
        self.modes = TerminalModes::default();
        self.mouse_reporting = false;
        self.kitty_depth = 0;
    }

    fn note_malformed(&mut self, what: String) {
        self.malformed.push(what);
    }
}

fn first_values(params: &vte::Params) -> Vec<u16> {
    params
        .iter()
        .map(|p| p.first().copied().unwrap_or(0))
        .collect()
}

impl vte::Perform for SequenceAudit {
    fn hook(&mut self, _params: &vte::Params, intermediates: &[u8], ignore: bool, action: char) {
        if ignore {
            self.note_malformed(format!("DCS overflow: {intermediates:?} {action:?}"));
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        let number = params.first().copied().unwrap_or_default();
        let key = String::from_utf8_lossy(number).into_owned();
        let count = self.osc_counts.entry(key).or_insert(0);
        *count = count.saturating_add(1);

        if number == PRIVATE_OSC {
            let carries_nonce = params.get(1).is_some_and(|n| *n == self.nonce.as_slice());
            if self.nonce.is_empty() || carries_nonce {
                self.leaked_private_osc = true;
            } else {
                self.foreign_private_osc = self.foreign_private_osc.saturating_add(1);
            }
        }
        if !self.nonce.is_empty()
            && params
                .iter()
                .any(|p| contains_subslice(p, self.nonce.as_slice()))
        {
            self.leaked_private_osc = true;
        }
    }

    fn csi_dispatch(&mut self, params: &vte::Params, intermediates: &[u8], ignore: bool, c: char) {
        if ignore {
            self.note_malformed(format!("CSI overflow: {intermediates:?} {c:?}"));
            return;
        }
        let values = first_values(params);
        match (intermediates, c) {
            ([], 'n') if values.first() == Some(&6) => {
                self.dsr_pending_flag = true;
                self.dsr_queries = self.dsr_queries.saturating_add(1);
            }
            ([b'?'], 'h' | 'l') => {
                for mode in values {
                    self.set_private_mode(mode, c == 'h');
                }
            }
            ([], 'r') => self.set_scroll_region(&values),
            ([b'>'], 'u') => {
                self.kitty_depth = self.kitty_depth.saturating_add(1);
                self.modes.kitty_keyboard = true;
            }
            ([b'<'], 'u') => {
                let pops = values.first().copied().filter(|n| *n > 0).unwrap_or(1);
                self.kitty_depth = self.kitty_depth.saturating_sub(u32::from(pops));
                self.modes.kitty_keyboard = self.kitty_depth > 0;
            }
            ([b'!'], 'p') => {
                self.modes.scroll_region_set = false;
                self.modes.cursor_hidden = false;
                self.modes.app_cursor_keys = false;
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if ignore {
            self.note_malformed(format!("ESC overflow: {intermediates:?} {byte:#04x}"));
            return;
        }
        if intermediates.is_empty() && byte == b'c' {
            self.reset_all();
        }
    }
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

#[derive(Debug, Clone)]
enum LogOp {
    Bytes(Vec<u8>),
    Resize(Size),
}

/// Virtual terminal screen and scrollback oracle.
pub struct VirtualTerminal {
    parser: vt100::Parser,
    audit_parser: vte::Parser,
    audit: SequenceAudit,
    size: Size,
    initial_size: Size,
    scrollback_len: usize,
    log: Vec<LogOp>,
    nonce_tail: Vec<u8>,
    pending_dsr: VecDeque<CursorPos>,
    last_dsr_reply: Option<Vec<u8>>,
    bytes_processed: u64,
}

impl VirtualTerminal {
    /// Creates a new virtual terminal with `size` and scrollback capacity.
    ///
    /// No session nonce is watched, so *any* OSC 7734 reaching the terminal
    /// counts as a leak. Use [`VirtualTerminal::with_nonce`] to distinguish
    /// spoofed foreign markers from genuine session leaks.
    #[must_use]
    pub fn new(size: Size, scrollback_len: usize) -> Self {
        Self::with_nonce(size, scrollback_len, "")
    }

    /// Creates a virtual terminal that watches for leaks of `nonce`.
    #[must_use]
    pub fn with_nonce(size: Size, scrollback_len: usize, nonce: &str) -> Self {
        Self {
            parser: vt100::Parser::new(size.rows, size.cols, scrollback_len),
            audit_parser: vte::Parser::new(),
            audit: SequenceAudit::new(nonce, size.rows),
            size,
            initial_size: size,
            scrollback_len,
            log: Vec::new(),
            nonce_tail: Vec::new(),
            pending_dsr: VecDeque::new(),
            last_dsr_reply: None,
            bytes_processed: 0,
        }
    }

    /// Changes the watched session nonce.
    pub fn set_session_nonce(&mut self, nonce: &str) {
        self.audit.nonce = nonce.as_bytes().to_vec();
        self.nonce_tail.clear();
    }

    /// Feeds terminal output bytes into the virtual terminal.
    ///
    /// The `vte` audit runs byte-by-byte so that a `CSI 6n` query captures the
    /// exact cursor position at the moment the query completes, even when the
    /// same chunk moves the cursor afterwards.
    pub fn process(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.scan_nonce(bytes);
        self.append_log(bytes);
        self.bytes_processed = self
            .bytes_processed
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));

        let mut flushed = 0_usize;
        for (index, byte) in bytes.iter().enumerate() {
            self.audit_parser
                .advance(&mut self.audit, std::slice::from_ref(byte));
            if std::mem::take(&mut self.audit.dsr_pending_flag) {
                let end = index.saturating_add(1);
                if let Some(segment) = bytes.get(flushed..end) {
                    self.parser.process(segment);
                }
                flushed = end;
                let pos = self.cursor_pos();
                self.pending_dsr.push_back(pos);
            }
        }
        if let Some(rest) = bytes.get(flushed..) {
            self.parser.process(rest);
        }
    }

    fn scan_nonce(&mut self, bytes: &[u8]) {
        let nonce_len = self.audit.nonce.len();
        if nonce_len == 0 {
            return;
        }
        let mut window = std::mem::take(&mut self.nonce_tail);
        window.extend_from_slice(bytes);
        if contains_subslice(&window, &self.audit.nonce) {
            self.audit.leaked_private_osc = true;
        }
        let keep = nonce_len.saturating_sub(1);
        let start = window.len().saturating_sub(keep);
        self.nonce_tail = window.get(start..).map(<[u8]>::to_vec).unwrap_or_default();
    }

    fn append_log(&mut self, bytes: &[u8]) {
        if let Some(LogOp::Bytes(last)) = self.log.last_mut() {
            last.extend_from_slice(bytes);
        } else {
            self.log.push(LogOp::Bytes(bytes.to_vec()));
        }
    }

    /// Resizes the virtual terminal.
    pub fn resize(&mut self, size: Size) {
        self.parser.set_size(size.rows, size.cols);
        self.size = size;
        self.audit.rows = size.rows;
        self.log.push(LogOp::Resize(size));
    }

    /// Returns a reference to the underlying `vt100::Screen`.
    #[must_use]
    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    /// Returns the current terminal size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Returns the total number of bytes processed so far.
    #[must_use]
    pub const fn bytes_processed(&self) -> u64 {
        self.bytes_processed
    }

    /// Returns the text of every visible row (trailing blanks trimmed).
    #[must_use]
    pub fn visible_rows(&self) -> Vec<String> {
        self.screen().rows(0, self.size.cols).collect()
    }

    /// Returns all scrollback rows (oldest first) followed by the visible rows.
    ///
    /// `vt100` 0.15 only exposes scrollback through `&mut` scrolling and
    /// panics when the scroll offset exceeds the screen height, so this
    /// replays the recorded output log byte-by-byte into an unbounded replica
    /// and harvests each row the moment it scrolls off the top. The result is
    /// capped to the configured scrollback capacity. While the alternate
    /// screen is active, only the alternate grid is visible.
    #[must_use]
    pub fn scrollback_and_visible(&self) -> Vec<String> {
        let mut rows_now = self.initial_size.rows;
        let mut replica =
            vt100::Parser::new(self.initial_size.rows, self.initial_size.cols, usize::MAX);
        let mut scrolled: Vec<String> = Vec::new();
        let mut seen = 0_usize;
        for op in &self.log {
            match op {
                LogOp::Bytes(bytes) => {
                    for byte in bytes {
                        replica.process(std::slice::from_ref(byte));
                        if replica.screen().alternate_screen() {
                            continue;
                        }
                        replica.set_scrollback(usize::MAX);
                        let len = replica.screen().scrollback();
                        let grown = len.saturating_sub(seen).min(usize::from(rows_now));
                        if grown > 0 {
                            replica.set_scrollback(grown);
                            scrolled.extend(replica.screen().rows(0, self.size.cols).take(grown));
                        }
                        seen = len;
                        replica.set_scrollback(0);
                    }
                }
                LogOp::Resize(size) => {
                    replica.set_size(size.rows, size.cols);
                    rows_now = size.rows;
                }
            }
        }
        let excess = scrolled.len().saturating_sub(self.scrollback_len);
        let mut lines: Vec<String> = scrolled.into_iter().skip(excess).collect();
        lines.extend(replica.screen().rows(0, self.size.cols));
        lines
    }

    /// Returns the full visible contents as one string.
    #[must_use]
    pub fn contents(&self) -> String {
        self.screen().contents()
    }

    /// Returns the zero-based cursor position, clamped inside the screen.
    #[must_use]
    pub fn cursor_pos(&self) -> CursorPos {
        let (row, col) = self.screen().cursor_position();
        CursorPos {
            row: row.min(self.size.rows.saturating_sub(1)),
            col: col.min(self.size.cols.saturating_sub(1)),
        }
    }

    /// Returns whether the alternate screen buffer is active.
    #[must_use]
    pub fn in_alt_screen(&self) -> bool {
        self.audit.modes.alt_screen || self.screen().alternate_screen()
    }

    /// Returns the terminal modes tracked by the independent `vte` audit.
    #[must_use]
    pub const fn modes(&self) -> TerminalModes {
        self.audit.modes
    }

    /// Returns `true` if a private OSC 7734 marker carrying the session nonce,
    /// or the raw session nonce itself, ever reached the outer terminal.
    ///
    /// Without a watched nonce, any OSC 7734 counts as a leak.
    #[must_use]
    pub const fn leaked_private_osc(&self) -> bool {
        self.audit.leaked_private_osc
    }

    /// Returns how many OSC 7734 sequences with a *foreign* (wrong) nonce
    /// passed through to the terminal. These are spoof attempts that must be
    /// shown verbatim but never interpreted.
    #[must_use]
    pub const fn foreign_private_osc_count(&self) -> usize {
        self.audit.foreign_private_osc
    }

    /// Returns how many OSC sequences with numeric identifier `number` were seen.
    #[must_use]
    pub fn osc_count(&self, number: &str) -> usize {
        self.audit.osc_counts.get(number).copied().unwrap_or(0)
    }

    /// Returns descriptions of malformed (overflowing or ignored) sequences.
    #[must_use]
    pub fn malformed_sequences(&self) -> &[String] {
        &self.audit.malformed
    }

    /// Returns `true` if every control sequence so far was well formed.
    #[must_use]
    pub const fn is_well_formed(&self) -> bool {
        self.audit.malformed.is_empty()
    }

    /// Returns the total number of `CSI 6n` queries observed.
    #[must_use]
    pub const fn dsr_query_count(&self) -> usize {
        self.audit.dsr_queries
    }

    /// Consumes the oldest unanswered `CSI 6n` query, if any.
    ///
    /// Returns `true` when a query was pending and synthesizes the exact reply
    /// a real terminal would send (`ESC [ row ; col R`, one-based) into
    /// [`VirtualTerminal::last_dsr_reply`].
    pub fn saw_dsr_query(&mut self) -> bool {
        match self.pending_dsr.pop_front() {
            Some(pos) => {
                self.last_dsr_reply = Some(dsr_reply(pos));
                true
            }
            None => false,
        }
    }

    /// Returns the reply synthesized by the latest successful [`Self::saw_dsr_query`].
    #[must_use]
    pub fn last_dsr_reply(&self) -> Option<&[u8]> {
        self.last_dsr_reply.as_deref()
    }

    /// Consumes the oldest unanswered `CSI 6n` query and returns its reply bytes.
    pub fn take_dsr_reply(&mut self) -> Option<Vec<u8>> {
        if self.saw_dsr_query() {
            self.last_dsr_reply.clone()
        } else {
            None
        }
    }

    /// Returns the number of unanswered `CSI 6n` queries.
    #[must_use]
    pub fn pending_dsr_queries(&self) -> usize {
        self.pending_dsr.len()
    }

    /// Compares the `vt100` model against the independent `vte` audit and
    /// returns a description of every disagreement.
    #[must_use]
    pub fn oracle_disagreements(&self) -> Vec<String> {
        let screen = self.screen();
        let modes = self.audit.modes;
        let mut out = Vec::new();
        if !self.audit.legacy_alt_screen_used && screen.alternate_screen() != modes.alt_screen {
            out.push(format!(
                "alt screen: vt100={} vte={}",
                screen.alternate_screen(),
                modes.alt_screen
            ));
        }
        if screen.hide_cursor() != modes.cursor_hidden {
            out.push(format!(
                "cursor hidden: vt100={} vte={}",
                screen.hide_cursor(),
                modes.cursor_hidden
            ));
        }
        if screen.bracketed_paste() != modes.bracketed_paste {
            out.push(format!(
                "bracketed paste: vt100={} vte={}",
                screen.bracketed_paste(),
                modes.bracketed_paste
            ));
        }
        if screen.application_cursor() != modes.app_cursor_keys {
            out.push(format!(
                "app cursor: vt100={} vte={}",
                screen.application_cursor(),
                modes.app_cursor_keys
            ));
        }
        let vt_mouse = screen.mouse_protocol_mode() != vt100::MouseProtocolMode::None;
        if vt_mouse != self.audit.mouse_reporting {
            out.push(format!(
                "mouse reporting: vt100={vt_mouse} vte={}",
                self.audit.mouse_reporting
            ));
        }
        out
    }
}

/// Formats the one-based `ESC [ row ; col R` reply for zero-based `pos`.
#[must_use]
pub fn dsr_reply(pos: CursorPos) -> Vec<u8> {
    format!(
        "\x1b[{};{}R",
        u32::from(pos.row).saturating_add(1),
        u32::from(pos.col).saturating_add(1)
    )
    .into_bytes()
}
