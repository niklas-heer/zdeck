//! Non-blocking OS signal forwarding (`SIGWINCH`, `SIGCONT`, `SIGTERM`, `SIGHUP`).

use std::io;
use zdeck_core::SignalKind;

/// Subscribes to outer terminal and termination signals.
#[derive(Debug)]
pub struct SignalBridge;

impl SignalBridge {
    /// Registers signal handlers and starts forwarding events.
    ///
    /// # Errors
    /// Returns an `io::Error` if OS signal registration fails.
    #[allow(clippy::needless_pass_by_value)]
    pub fn start(_tx: std::sync::mpsc::Sender<SignalKind>) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "signal bridge not yet implemented",
        ))
    }
}
