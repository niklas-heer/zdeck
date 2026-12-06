//! Tracks whether forwarded PTY output left the cursor at column 0.

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    #[default]
    Ground,
    Escape,
    Csi,
    Osc,
    OscEscape,
}

/// Streaming tracker answering "did the last output end on column 0?".
///
/// Escape sequences never move the tracked column, `\r` and `\n` return it
/// to 0, and any other printable byte moves it off column 0.
///
/// ```
/// use zdeck_core::session::ColumnTracker;
///
/// let mut col = ColumnTracker::new();
/// col.feed(b"no newline\x1b[0m");
/// assert!(!col.at_col0());
/// col.feed(b"\r\n");
/// assert!(col.at_col0());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnTracker {
    state: State,
    at_col0: bool,
}

impl Default for ColumnTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ColumnTracker {
    /// Creates a tracker that starts on column 0.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: State::Ground,
            at_col0: true,
        }
    }

    /// Whether the cursor is believed to be on column 0.
    #[must_use]
    pub const fn at_col0(&self) -> bool {
        self.at_col0
    }

    /// Marks the cursor as being on column 0.
    pub const fn reset(&mut self) {
        self.state = State::Ground;
        self.at_col0 = true;
    }

    /// Feeds forwarded output bytes.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.step(byte);
        }
    }

    const fn step(&mut self, byte: u8) {
        self.state = match self.state {
            State::Ground => match byte {
                ESC => State::Escape,
                b'\r' | b'\n' => {
                    self.at_col0 = true;
                    State::Ground
                }
                0x20..=0x7e | 0x80..=0xff => {
                    self.at_col0 = false;
                    State::Ground
                }
                _ => State::Ground,
            },
            State::Escape => match byte {
                b'[' => State::Csi,
                b']' | b'P' | b'X' | b'^' | b'_' => State::Osc,
                0x20..=0x2f => State::Escape,
                _ => State::Ground,
            },
            State::Csi => match byte {
                0x40..=0x7e => State::Ground,
                _ => State::Csi,
            },
            State::Osc => match byte {
                BEL => State::Ground,
                ESC => State::OscEscape,
                _ => State::Osc,
            },
            State::OscEscape => match byte {
                b'\\' => State::Ground,
                ESC => State::OscEscape,
                _ => State::Osc,
            },
        };
    }
}
