//! Idempotent raw-mode terminal guard restoring outer termios on drop, panic, or signal.

use std::io;

/// Restores outer terminal attributes when dropped.
#[derive(Debug)]
pub struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    /// Enters raw mode on stdin and returns a guard that restores original termios on drop.
    ///
    /// # Errors
    /// Returns an `io::Error` if stdin is not a TTY or termios fails.
    pub fn enter_raw_mode() -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "raw mode guard not yet implemented",
        ))
    }

    /// Returns whether raw mode is currently active.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }
}
