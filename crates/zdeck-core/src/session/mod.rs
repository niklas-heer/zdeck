//! Session lifecycle state machine and mode transition rules.

use crate::proto::Mode;

/// Tracks lifecycle mode and transition invariants.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    mode: Mode,
}

impl Session {
    /// Creates a new session in [`Mode::Booting`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mode: Mode::Booting,
        }
    }

    /// Returns the current lifecycle mode.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.mode
    }
}
