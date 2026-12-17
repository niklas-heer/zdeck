//! Session lifecycle state machine and mode transition rules.
//!
//! [`Session`] holds the lifecycle bookkeeping the [`crate::Deck`] reducer
//! consults on every event: the current [`Mode`], the boot timer, the two
//! halves of the prompt handshake (`ready` marker and `Sync` frame), stdin
//! held while `zdeck` does not own the keyboard, and the command start time.

mod column;
mod history;

pub use column::ColumnTracker;
pub use history::{LocalHistory, MAX_LOCAL_HISTORY};

use crate::proto::{Micros, Mode};

/// Tracks lifecycle mode and transition invariants.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Session {
    mode: Mode,
    /// Whether the boot timer has ever been armed.
    pub boot_timer_started: bool,
    /// Whether the boot timer is currently armed.
    pub boot_timer_armed: bool,
    /// Whether the `ready` marker of the current prompt cycle arrived.
    pub ready_seen: bool,
    /// Recovered typeahead from the `Sync` frame of the current prompt cycle.
    pub sync_typeahead: Option<Vec<u8>>,
    /// Whether a `CSI 6n` cursor report is outstanding.
    pub awaiting_cursor: bool,
    /// Raw stdin bytes held while the keyboard belongs to nobody.
    pub held_stdin: Vec<u8>,
    /// Shell-reported start time of the running command.
    pub command_start: Option<Micros>,
    /// `names_stamp` of the last `Names` request, if any.
    pub names_stamp_requested: Option<u64>,
    /// `names_stamp` of the last `Names` frame received, if any.
    pub names_stamp_received: Option<u64>,
    /// Text of the last submitted command line.
    pub submitted_text: String,
    /// Whether `ShellRequest::Abort` is in flight for a `PS2` continuation and
    /// we are waiting for its `precmd` `end` marker before reopening `Prompt`.
    pub awaiting_abort_end: bool,
    /// Multiline buffer (`submitted_text + "\n"`) to restore once the `Abort`
    /// cycle finishes and `Prompt` reopens.
    pub restore_after_abort: Option<String>,
    /// Draft line to restore when the next prompt opens (for example, after
    /// an `Alt-C` `cd` replaced the visible buffer).
    pub restore_draft: Option<String>,
    /// Whether Zsh finished echoing the submitted line (`Marker::Echoed`) in
    /// the current `Submitting` cycle.
    pub echoed_seen: bool,
    /// Whether one leading `\r\r\n` / `\r\n` should be stripped from the
    /// next PTY bytes after `Marker::Echoed`.
    pub strip_echo_newline: bool,
    /// Whether `Sync`/`Names`/`History` were already requested in the
    /// current prompt cycle. Only consulted when
    /// [`crate::proto::DeckConfig::defer_sync_to_ready`] is set.
    pub sync_requested_for_cycle: bool,
    /// Whether the Zsh history seed was requested.
    pub history_requested: bool,
    /// Whether the boot-timeout warning was already printed.
    pub degraded_warned: bool,
}

impl Session {
    /// Creates a new session in [`Mode::Booting`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current lifecycle mode.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    /// Moves to `mode`. `Exited` is terminal and never left.
    pub const fn set_mode(&mut self, mode: Mode) {
        if !matches!(self.mode, Mode::Exited) {
            self.mode = mode;
        }
    }

    /// Resets the per-cycle handshake state when a new prompt cycle begins.
    pub fn begin_sync(&mut self) {
        self.ready_seen = false;
        self.sync_typeahead = None;
        self.awaiting_cursor = false;
        self.sync_requested_for_cycle = false;
        self.set_mode(Mode::Syncing);
    }

    /// Whether both halves of the prompt handshake arrived and no cursor
    /// report is outstanding yet.
    #[must_use]
    pub const fn handshake_complete(&self) -> bool {
        self.ready_seen && self.sync_typeahead.is_some() && !self.awaiting_cursor
    }

    /// Whether raw I/O passes straight between the outer terminal and the PTY.
    #[must_use]
    pub const fn is_passthrough(&self) -> bool {
        matches!(self.mode, Mode::Booting | Mode::Running | Mode::Degraded)
    }

    /// Resets per-submission echo tracking when a new line is handed to Zsh.
    pub const fn begin_submit(&mut self) {
        self.echoed_seen = false;
        self.strip_echo_newline = false;
        self.set_mode(Mode::Submitting);
    }

    /// Records `Marker::Echoed`: later PTY bytes are shell output, not ZLE echo.
    ///
    /// `strip_newline` arms [`Session::strip_after_echo`] for the next chunk;
    /// pass `false` for shells that do not print a newline after the echo.
    pub const fn mark_echoed(&mut self, strip_newline: bool) {
        if matches!(self.mode, Mode::Submitting) && !self.echoed_seen {
            self.echoed_seen = true;
            self.strip_echo_newline = strip_newline;
        }
    }

    /// Strips the newline ZLE prints right after the echoed line, once.
    #[must_use]
    pub fn strip_after_echo<'a>(&mut self, chunk: &'a [u8]) -> &'a [u8] {
        if !std::mem::take(&mut self.strip_echo_newline) {
            return chunk;
        }
        chunk
            .strip_prefix(b"\r\r\n")
            .or_else(|| chunk.strip_prefix(b"\r\n"))
            .unwrap_or(chunk)
    }

    /// Takes the held stdin bytes.
    pub fn take_held(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held_stdin)
    }
}
