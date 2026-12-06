//! Session lifecycle state machine and mode transition rules.
//!
//! [`Session`] holds the lifecycle bookkeeping the [`crate::Deck`] reducer
//! consults on every event: the current [`Mode`], the boot timer, the two
//! halves of the prompt handshake (`ready` marker and `Sync` frame), stdin
//! held while `zdeck` does not own the keyboard, and the command start time.

mod column;
mod history;

pub use column::ColumnTracker;
pub use history::LocalHistory;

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
    /// Text of the last submitted command line.
    pub submitted_text: String,
    /// Whether `ShellRequest::Abort` is in flight for a `PS2` continuation and
    /// we are waiting for its `precmd` `end` marker before reopening `Prompt`.
    pub awaiting_abort_end: bool,
    /// Multiline buffer (`submitted_text + "\n"`) to restore once the `Abort`
    /// cycle finishes and `Prompt` reopens.
    pub restore_after_abort: Option<String>,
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

    /// Takes the held stdin bytes.
    pub fn take_held(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held_stdin)
    }
}
