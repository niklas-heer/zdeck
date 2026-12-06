//! Streaming raw-byte terminal input decoder (UTF-8, CSI/SS3, paste, DSR, Kitty).

use crate::proto::InputEvent;

/// Outcome of feeding raw bytes or a timeout into [`InputDecoder`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DecodeOutput {
    /// Decoded input events in order.
    pub events: Vec<InputEvent>,
    /// Whether the host should arm the lone-Escape disambiguation timer.
    pub arm_esc_timer: bool,
    /// Whether the host should cancel any armed Escape timer.
    pub cancel_esc_timer: bool,
}

/// Stateful streaming decoder for outer stdin bytes.
#[derive(Debug, Clone, Default)]
pub struct InputDecoder {
    expecting_cursor_report: bool,
}

impl InputDecoder {
    /// Creates a new streaming input decoder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks whether a `CSI 6n` cursor-position reply is currently outstanding.
    pub const fn set_expecting_cursor_report(&mut self, expecting: bool) {
        self.expecting_cursor_report = expecting;
    }

    /// Returns whether a cursor-position report is expected.
    #[must_use]
    pub const fn expecting_cursor_report(&self) -> bool {
        self.expecting_cursor_report
    }

    /// Feeds raw stdin bytes into the decoder.
    pub fn feed(&mut self, _bytes: &[u8]) -> DecodeOutput {
        DecodeOutput::default()
    }

    /// Flushes a pending lone `ESC` byte after the disambiguation timer fires.
    pub fn on_esc_timeout(&mut self) -> DecodeOutput {
        DecodeOutput::default()
    }
}
