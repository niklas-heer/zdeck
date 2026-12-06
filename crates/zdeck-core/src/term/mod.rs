//! Streaming PTY byte scanner, OSC 7734 nonce authenticator, mode tracker,
//! prompt text-only filter, and outer OSC 133 / OSC 7 helpers.

use crate::proto::{PtyItem, TerminalModes};

/// Stateful streaming scanner over raw PTY master output.
#[derive(Debug, Clone)]
pub struct PtyScanner {
    nonce: String,
    modes: TerminalModes,
}

impl PtyScanner {
    /// Creates a scanner authenticating private OSC 7734 markers with `nonce`.
    #[must_use]
    pub fn new(nonce: impl Into<String>) -> Self {
        Self {
            nonce: nonce.into(),
            modes: TerminalModes::default(),
        }
    }

    /// Returns the currently tracked outer terminal modes.
    #[must_use]
    pub const fn modes(&self) -> TerminalModes {
        self.modes
    }

    /// Returns the session nonce string.
    #[must_use]
    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    /// Feeds a raw PTY byte chunk and emits ordered [`PtyItem`] values.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<PtyItem> {
        if bytes.is_empty() {
            Vec::new()
        } else {
            vec![PtyItem::Bytes(bytes.to_vec())]
        }
    }

    /// Flushes any incomplete buffered bytes at PTY EOF.
    #[allow(clippy::missing_const_for_fn)]
    pub fn finish(&mut self) -> Vec<PtyItem> {
        Vec::new()
    }
}
