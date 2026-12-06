//! Deterministic fake Zsh actor speaking the OSC 7734 + FIFO protocol.

/// Deterministic in-memory Zsh protocol peer for simulation tests.
#[derive(Debug, Default)]
pub struct FakeZsh {
    nonce: String,
}

impl FakeZsh {
    /// Creates a fake Zsh peer using `nonce`.
    #[must_use]
    pub fn new(nonce: impl Into<String>) -> Self {
        Self {
            nonce: nonce.into(),
        }
    }

    /// Returns the configured session nonce.
    #[must_use]
    pub fn nonce(&self) -> &str {
        &self.nonce
    }
}
