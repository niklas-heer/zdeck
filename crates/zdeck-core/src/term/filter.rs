//! Text-only filter for PTY output that arrives while `zdeck` owns the prompt.
//!
//! In the `Syncing` and `Prompt` phases Zsh output is mostly ZLE redraw
//! noise (cursor moves, erases, title updates). Background job notices and
//! other asynchronous output are the only text worth showing, and they always
//! end in a newline. The filter drops escape sequences and control bytes and
//! yields complete, non-empty lines.

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;
const DEL: u8 = 0x7f;

/// Longest line kept; bytes past this are dropped until the next newline.
const MAX_LINE_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    #[default]
    Ground,
    Escape,
    EscapeIntermediate,
    Csi,
    /// OSC, DCS, SOS, PM, or APC body, terminated by ST (or BEL).
    String,
    StringEscape,
}

/// Streaming filter extracting printable background lines from PTY output.
///
/// A carriage return followed by more text starts the line over, matching how
/// ZLE redraws the prompt in place; `\r\n` ends the line normally. Erase
/// sequences (`CSI K`, `CSI J`) that cover the pending line text drop it, so a
/// prompt that ZLE clears before printing a notice never leaks into the output.
///
/// ```
/// use zdeck_core::term::PromptTextFilter;
///
/// let mut filter = PromptTextFilter::new();
/// let lines = filter.feed(b"\r\x1b[K[1]  + done       sleep 1\r\n\x1b[?2004h% ");
/// assert_eq!(lines, vec![String::from("[1]  + done       sleep 1")]);
/// ```
#[derive(Debug, Clone, Default)]
pub struct PromptTextFilter {
    state: State,
    line: Vec<u8>,
    pending_cr: bool,
    /// First parameter of the CSI being scanned (saturating).
    csi_param: u16,
}

impl PromptTextFilter {
    /// Creates an empty filter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds a PTY chunk and returns every line it completed.
    ///
    /// Lines are UTF-8 decoded lossily, trailing whitespace is trimmed, and
    /// blank lines are skipped. Partial lines and escape sequences carry over
    /// to the next call, so chunk boundaries never change the result.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for &byte in bytes {
            self.step(byte, &mut lines);
        }
        lines
    }

    /// Discards any partial line and escape state.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    fn step(&mut self, byte: u8, lines: &mut Vec<String>) {
        self.state = match (self.state, byte) {
            (State::Ground, _) => self.ground(byte, lines),
            (_, CAN | SUB)
            | (State::StringEscape, b'\\')
            | (State::String, BEL)
            | (State::EscapeIntermediate, 0x30..=0x7e) => State::Ground,
            (State::Csi, 0x40..=0x7e) => {
                self.erase(byte);
                State::Ground
            }
            (State::Csi, b'0'..=b'9') => {
                let digit = u16::from(byte.saturating_sub(b'0'));
                self.csi_param = self.csi_param.saturating_mul(10).saturating_add(digit);
                State::Csi
            }
            (State::String, ESC) => State::StringEscape,
            (_, ESC) => State::Escape,
            // An ESC inside a string that is not ST aborts the string and
            // starts a new escape sequence.
            (State::Escape | State::StringEscape, b'[') => {
                self.csi_param = 0;
                State::Csi
            }
            (State::Escape | State::StringEscape, b']' | b'P' | b'X' | b'^' | b'_') => {
                State::String
            }
            (State::Escape | State::StringEscape, 0x20..=0x2f) => State::EscapeIntermediate,
            (State::Escape | State::StringEscape, _) => State::Ground,
            (state, _) => state,
        };
    }

    /// Applies an erase-in-line (`K`) or erase-in-display (`J`) to the line.
    ///
    /// The cursor sits at the end of the buffered text unless a carriage
    /// return is pending, in which case it is at column zero.
    fn erase(&mut self, final_byte: u8) {
        let covers_line = match (final_byte, self.csi_param) {
            (b'K' | b'J', 0) => self.pending_cr,
            (b'K', 1 | 2) | (b'J', 1..=3) => true,
            _ => false,
        };
        if covers_line {
            self.line.clear();
            self.pending_cr = false;
        }
    }

    fn ground(&mut self, byte: u8, lines: &mut Vec<String>) -> State {
        match byte {
            ESC => return State::Escape,
            b'\n' => {
                let text = String::from_utf8_lossy(&self.line);
                let text = text.trim_end();
                if !text.trim_start().is_empty() {
                    lines.push(text.to_owned());
                }
                self.line.clear();
                self.pending_cr = false;
            }
            b'\r' => self.pending_cr = true,
            b'\t' | 0x20..=0x7e | 0x80..=0xff => {
                if self.pending_cr {
                    self.line.clear();
                    self.pending_cr = false;
                }
                if self.line.len() < MAX_LINE_BYTES {
                    self.line.push(byte);
                }
            }
            DEL | 0x00..=0x1f => {}
        }
        State::Ground
    }
}

#[cfg(test)]
mod tests {
    use super::PromptTextFilter;

    fn lines(input: &[u8]) -> Vec<String> {
        PromptTextFilter::new().feed(input)
    }

    #[test]
    fn strips_zle_redraw_noise_around_job_notice() {
        let input = b"\x1b]0;~/src\x07\r\x1b[0m\x1b[27m\x1b[24m\x1b[J% \x1b[K\x1b[?2004h\
\r\r\x1b[J\r\n[2]  - 4242 done       make -j8\r\n\
\x1b]0;~/src\x1b\\% \x1b[K\x1b[?2004h";
        assert_eq!(lines(input), vec!["[2]  - 4242 done       make -j8"]);
    }

    #[test]
    fn carriage_return_restarts_the_line() {
        assert_eq!(lines(b"% stale\rfresh text\n"), vec!["fresh text"]);
        assert_eq!(lines(b"kept\r\n"), vec!["kept"]);
    }

    #[test]
    fn skips_blank_and_partial_lines() {
        assert_eq!(lines(b"\r\n   \t\n\x1b[2K\n"), Vec::<String>::new());
        assert_eq!(lines(b"no newline yet"), Vec::<String>::new());
    }

    #[test]
    fn drops_string_sequences_and_charset_designations() {
        assert_eq!(
            lines(b"\x1bP1$r0m\x1b\\\x1b(Bplain \x1b_apc\x07text\x07\n"),
            vec!["plain text"]
        );
    }

    #[test]
    fn keeps_utf8_and_trims_trailing_space() {
        assert_eq!(lines("  grüße 🎉  \n".as_bytes()), vec!["  grüße 🎉"]);
    }

    #[test]
    fn chunking_does_not_change_output() {
        let input = "\x1b[1m\u{1F389} job\x1b[0m done\r\n\x1b]0;t\x07% \r\x1b[Knext\n".as_bytes();
        let whole = lines(input);
        let mut filter = PromptTextFilter::new();
        let split: Vec<String> = input.iter().flat_map(|&b| filter.feed(&[b])).collect();
        assert_eq!(whole, vec!["\u{1F389} job done", "next"]);
        assert_eq!(split, whole);
    }

    #[test]
    fn line_length_is_bounded() {
        let mut input = vec![b'x'; 20_000];
        input.push(b'\n');
        assert_eq!(lines(&input)[0].len(), super::MAX_LINE_BYTES);
    }
}
