//! Streaming PTY byte scanner, OSC 7734 nonce authenticator, mode tracker,
//! prompt text-only filter, and outer OSC 133 / OSC 7 helpers.

mod filter;
mod marker;
mod modes;
mod outer;

pub use filter::PromptTextFilter;
pub use marker::{MAX_MARKER_FRAME, parse_marker_payload};
pub use outer::{
    osc7_cwd, osc133_command_executed, osc133_command_finished, osc133_command_start,
    osc133_prompt_start,
};

use crate::proto::{PtyItem, TerminalModes};
use modes::ModeTracker;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

/// OSC number and separator that start a private marker frame.
const MARKER_PREFIX: &[u8] = b"7734;";
/// Length of `ESC ] 7734 ;`, the part of a frame before the payload.
const MARKER_HEADER_LEN: usize = 7;
/// CSI parameter bytes kept for mode tracking; longer sequences are ignored.
const MAX_CSI_PARAMS: usize = 64;

/// Parser position within the byte stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Plain text and C0 controls.
    Ground,
    /// Held `ESC`; it may start a marker frame.
    Escape,
    /// `ESC` followed by intermediates (for example a charset designation).
    EscapeIntermediate,
    /// Held `ESC ]` plus this many matched bytes of [`MARKER_PREFIX`].
    OscPrefix(usize),
    /// Held candidate marker frame body.
    Marker,
    /// Held candidate marker frame whose last byte is `ESC`.
    MarkerEscape,
    /// Any other OSC, passed through until its terminator.
    OscPassthrough,
    /// DCS, SOS, PM, or APC body, passed through until ST.
    StringPassthrough,
    /// Control sequence, passed through while tracking its parameters.
    Csi,
}

/// What the state machine wants done with the current byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Consumed,
    Reprocess,
}

/// Parameters of the control sequence being scanned.
#[derive(Debug, Clone, Default)]
struct CsiBuffer {
    private: Option<u8>,
    params: Vec<u8>,
    started: bool,
    intermediate: bool,
    ignored: bool,
}

impl CsiBuffer {
    fn reset(&mut self) {
        self.private = None;
        self.params.clear();
        self.started = false;
        self.intermediate = false;
        self.ignored = false;
    }

    fn push_param(&mut self, byte: u8) {
        let first = !self.started;
        self.started = true;
        if first && matches!(byte, b'<'..=b'?') {
            self.private = Some(byte);
        } else if self.intermediate || matches!(byte, b'<'..=b'?') {
            // Parameters after intermediates, or a misplaced private marker.
            self.ignored = true;
        } else if self.params.len() < MAX_CSI_PARAMS {
            self.params.push(byte);
        } else {
            self.ignored = true;
        }
    }
}

/// Collects ordered output items, coalescing adjacent passthrough bytes.
#[derive(Debug, Default)]
struct Sink {
    items: Vec<PtyItem>,
    pending: Vec<u8>,
}

impl Sink {
    fn byte(&mut self, byte: u8) {
        self.pending.push(byte);
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
    }

    fn event(&mut self, item: PtyItem) {
        self.flush();
        self.items.push(item);
    }

    fn flush(&mut self) {
        if !self.pending.is_empty() {
            self.items
                .push(PtyItem::Bytes(std::mem::take(&mut self.pending)));
        }
    }

    fn finish(mut self) -> Vec<PtyItem> {
        self.flush();
        self.items
    }
}

/// Stateful streaming scanner over raw PTY master output.
///
/// The scanner strips authenticated private OSC 7734 lifecycle markers and
/// reports them as [`PtyItem::Marker`], passes every other byte through
/// unchanged, and tracks the outer terminal modes the bytes change.
///
/// Only a frame whose nonce matches byte-for-byte and whose payload parses
/// cleanly is stripped. A wrong nonce, unknown OSC, malformed payload, or a
/// frame longer than [`MAX_MARKER_FRAME`] bytes passes through verbatim.
/// Output is independent of how the input is chunked: once adjacent
/// [`PtyItem::Bytes`] are merged, any split of the same stream yields the same
/// items. Bytes that might begin a marker are held back until they resolve
/// or [`PtyScanner::finish`] is called.
///
/// ```
/// use zdeck_core::term::PtyScanner;
/// use zdeck_core::{Marker, PtyItem, Seq};
///
/// let mut scanner = PtyScanner::new("c0ffee");
/// let mut items = scanner.feed(b"hi\x1b]7734;c0f");
/// items.extend(scanner.feed(b"fee;ready;3\x07\x1b[?1049h"));
/// assert_eq!(
///     items,
///     vec![
///         PtyItem::Bytes(b"hi".to_vec()),
///         PtyItem::Marker(Marker::Ready { seq: Seq(3) }),
///         PtyItem::Bytes(b"\x1b[?1049h".to_vec()),
///         PtyItem::AltScreenChanged(true),
///     ]
/// );
/// assert!(scanner.modes().alt_screen);
/// ```
#[derive(Debug, Clone)]
pub struct PtyScanner {
    nonce: String,
    tracker: ModeTracker,
    state: State,
    held: Vec<u8>,
    csi: CsiBuffer,
}

impl PtyScanner {
    /// Creates a scanner authenticating private OSC 7734 markers with `nonce`.
    ///
    /// An empty nonce never authenticates anything.
    #[must_use]
    pub fn new(nonce: impl Into<String>) -> Self {
        Self {
            nonce: nonce.into(),
            tracker: ModeTracker::default(),
            state: State::Ground,
            held: Vec::new(),
            csi: CsiBuffer::default(),
        }
    }

    /// Returns the currently tracked outer terminal modes.
    #[must_use]
    pub const fn modes(&self) -> TerminalModes {
        self.tracker.modes
    }

    /// Returns the session nonce string.
    #[must_use]
    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    /// Returns targeted reset sequences for every mode a foreground child left
    /// active, and marks those modes as reset.
    ///
    /// Unlike [`TerminalModes::reset_leaked_modes`], this knows which alt
    /// screen and mouse modes were used and how many Kitty keyboard entries
    /// were pushed on each screen, so it resets exactly what was changed.
    pub fn reset_leaked_modes(&mut self) -> Vec<u8> {
        self.tracker.reset_leaked_modes()
    }

    /// Feeds a raw PTY byte chunk and emits ordered [`PtyItem`] values.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<PtyItem> {
        let mut sink = Sink::default();
        let mut rest = bytes;
        while !rest.is_empty() {
            // In Ground only ESC changes state. Copy output (including UTF-8,
            // CR/LF and C0 controls) up to it in one pass. A split sequence
            // always resumes in the byte parser before taking this fast path.
            if self.state == State::Ground {
                let Some(pos) = memchr::memchr(ESC, rest) else {
                    sink.bytes(rest);
                    break;
                };
                let (text, escape) = rest.split_at(pos);
                sink.bytes(text);
                rest = escape;
            }
            let Some((&byte, tail)) = rest.split_first() else {
                break;
            };
            while self.step(byte, &mut sink) == Flow::Reprocess {}
            rest = tail;
        }
        sink.finish()
    }

    /// Flushes any incomplete buffered bytes at PTY EOF.
    pub fn finish(&mut self) -> Vec<PtyItem> {
        let mut sink = Sink::default();
        sink.bytes(&self.held);
        self.held.clear();
        self.csi.reset();
        self.state = State::Ground;
        sink.finish()
    }

    /// Advances the state machine by one byte.
    fn step(&mut self, byte: u8, sink: &mut Sink) -> Flow {
        match self.state {
            State::Ground => {
                if byte == ESC {
                    self.hold_escape();
                } else {
                    sink.byte(byte);
                }
            }
            State::Escape => self.escape(byte, sink),
            State::EscapeIntermediate => match byte {
                ESC => self.hold_escape(),
                // More intermediates, or C0 controls executed mid-sequence.
                0x20..=0x2f | 0x00..=0x17 | 0x19 | 0x1c..=0x1f => sink.byte(byte),
                _ => {
                    sink.byte(byte);
                    self.state = State::Ground;
                }
            },
            State::OscPrefix(matched) => {
                if MARKER_PREFIX.get(matched) == Some(&byte) {
                    self.held.push(byte);
                    let matched = matched.saturating_add(1);
                    self.state = if matched == MARKER_PREFIX.len() {
                        State::Marker
                    } else {
                        State::OscPrefix(matched)
                    };
                } else {
                    self.release_held(sink);
                    self.state = State::OscPassthrough;
                    return Flow::Reprocess;
                }
            }
            State::Marker => match byte {
                BEL => {
                    self.held.push(byte);
                    self.finish_marker(1, sink);
                }
                ESC => {
                    self.held.push(byte);
                    self.state = State::MarkerEscape;
                }
                CAN | SUB => {
                    self.release_held(sink);
                    sink.byte(byte);
                    self.state = State::Ground;
                }
                _ => {
                    self.held.push(byte);
                    if self.held.len() > MAX_MARKER_FRAME {
                        self.release_held(sink);
                        self.state = State::OscPassthrough;
                    }
                }
            },
            State::MarkerEscape => {
                if byte == b'\\' {
                    self.held.push(byte);
                    self.finish_marker(2, sink);
                } else {
                    // The OSC was aborted by an ESC that starts something else.
                    self.held.pop();
                    self.release_held(sink);
                    self.hold_escape();
                    return Flow::Reprocess;
                }
            }
            State::OscPassthrough | State::StringPassthrough => match byte {
                ESC => self.hold_escape(),
                CAN | SUB => {
                    sink.byte(byte);
                    self.state = State::Ground;
                }
                BEL if self.state == State::OscPassthrough => {
                    sink.byte(byte);
                    self.state = State::Ground;
                }
                _ => sink.byte(byte),
            },
            State::Csi => self.csi_byte(byte, sink),
        }
        Flow::Consumed
    }

    /// Handles the byte after a held `ESC`.
    fn escape(&mut self, byte: u8, sink: &mut Sink) {
        if byte == b']' {
            self.held.push(byte);
            self.state = State::OscPrefix(0);
            return;
        }
        if byte == ESC {
            // `ESC ESC`: the first one is complete on its own.
            sink.byte(ESC);
            return;
        }
        self.release_held(sink);
        sink.byte(byte);
        self.state = match byte {
            b'[' => {
                self.csi.reset();
                State::Csi
            }
            b'P' | b'X' | b'^' | b'_' => State::StringPassthrough,
            0x20..=0x2f => State::EscapeIntermediate,
            _ => State::Ground,
        };
    }

    /// Handles one byte inside a control sequence.
    fn csi_byte(&mut self, byte: u8, sink: &mut Sink) {
        match byte {
            ESC => {
                // Aborts the control sequence and starts a new escape.
                self.hold_escape();
                return;
            }
            // Cancelled, or a non-ASCII byte that cannot belong to a CSI.
            CAN | SUB | 0x80..=0xff => self.state = State::Ground,
            0x30..=0x3f => self.csi.push_param(byte),
            0x20..=0x2f => {
                self.csi.started = true;
                self.csi.intermediate = true;
            }
            0x40..=0x7e => {
                sink.byte(byte);
                self.state = State::Ground;
                if !self.csi.ignored && !self.csi.intermediate {
                    let changed = self
                        .tracker
                        .apply_csi(self.csi.private, &self.csi.params, byte);
                    if let Some(alt_screen) = changed {
                        sink.event(PtyItem::AltScreenChanged(alt_screen));
                    }
                }
                return;
            }
            // Other C0 controls and DEL execute without ending the sequence.
            _ => {}
        }
        sink.byte(byte);
    }

    /// Completes a candidate marker frame ending in a terminator of
    /// `terminator_len` bytes, stripping it only if it authenticates.
    fn finish_marker(&mut self, terminator_len: usize, sink: &mut Sink) {
        let end = self.held.len().saturating_sub(terminator_len);
        let marker = (self.held.len() <= MAX_MARKER_FRAME)
            .then(|| self.held.get(MARKER_HEADER_LEN..end))
            .flatten()
            .and_then(|payload| parse_marker_payload(payload, self.nonce.as_bytes()));
        match marker {
            Some(marker) => {
                sink.event(PtyItem::Marker(marker));
                self.held.clear();
            }
            None => self.release_held(sink),
        }
        self.state = State::Ground;
    }

    fn hold_escape(&mut self) {
        self.held.clear();
        self.held.push(ESC);
        self.state = State::Escape;
    }

    fn release_held(&mut self, sink: &mut Sink) {
        sink.bytes(&self.held);
        self.held.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{PtyItem, PtyScanner};
    use crate::proto::{Marker, Seq};

    const NONCE: &str = "feedface";

    fn scan(input: &[u8]) -> Vec<PtyItem> {
        let mut scanner = PtyScanner::new(NONCE);
        let mut items = scanner.feed(input);
        items.extend(scanner.finish());
        items
    }

    #[test]
    fn plain_bytes_pass_through_in_one_item() {
        assert_eq!(scan(b"ls\r\n"), vec![PtyItem::Bytes(b"ls\r\n".to_vec())]);
        assert_eq!(scan(b""), Vec::new());
    }

    #[test]
    fn bulk_passthrough_matches_byte_parser_across_split_controls() {
        let mut input = Vec::new();
        for n in 0..96 {
            input.extend(std::iter::repeat_n(b'x', n));
            input.extend_from_slice("🦀\r\n".as_bytes());
            input.extend(0_u8..=255);
            input.extend_from_slice(b"\x1b[32mPASS\x1b[0m\x1b]0;title\x07\x1b[?1049h");
            input.extend_from_slice(b"\x1b]7734;feedface;ready;3\x07\x1b[?1049l");
            input.extend_from_slice(b"\x1b]7734;wrong;accept\x1b\\\x1bPabc\x1b\\");
        }
        input.extend_from_slice(b"\x1b]7734;feed");
        for width in [1, 7, 31, 64, 4096, input.len()] {
            let mut bulk = PtyScanner::new(NONCE);
            let mut scalar = bulk.clone();
            for chunk in input.chunks(width) {
                let mut sink = super::Sink::default();
                for &byte in chunk {
                    while scalar.step(byte, &mut sink) == super::Flow::Reprocess {}
                }
                assert_eq!(bulk.feed(chunk), sink.finish());
                assert_eq!(bulk.modes(), scalar.modes());
            }
            assert_eq!(bulk.finish(), scalar.finish());
        }
    }

    #[test]
    fn strips_marker_with_st_terminator() {
        assert_eq!(
            scan(b"a\x1b]7734;feedface;accept\x1b\\b"),
            vec![
                PtyItem::Bytes(b"a".to_vec()),
                PtyItem::Marker(Marker::Accept),
                PtyItem::Bytes(b"b".to_vec()),
            ]
        );
    }

    #[test]
    fn aborted_marker_passes_through_and_next_escape_still_parses() {
        let input = b"\x1b]7734;feedface;cont\x1b[?1049h";
        let items = scan(input);
        assert_eq!(
            items,
            vec![
                PtyItem::Bytes(input.to_vec()),
                PtyItem::AltScreenChanged(true),
            ]
        );
    }

    #[test]
    fn escape_escape_keeps_both_bytes() {
        assert_eq!(
            scan(b"\x1b\x1b]7734;feedface;ready;1\x07"),
            vec![
                PtyItem::Bytes(b"\x1b".to_vec()),
                PtyItem::Marker(Marker::Ready { seq: Seq(1) }),
            ]
        );
    }

    #[test]
    fn string_sequences_hide_csi_like_bytes() {
        let input = b"\x1bP\x1b[?1049h";
        // The ESC inside DCS ends it, so the CSI still counts.
        assert_eq!(scan(input).last(), Some(&PtyItem::AltScreenChanged(true)));
        let apc = b"\x1b_?1049h\x1b\\";
        assert_eq!(scan(apc), vec![PtyItem::Bytes(apc.to_vec())]);
    }

    #[test]
    fn csi_with_intermediates_or_overflow_is_ignored() {
        let mut scanner = PtyScanner::new(NONCE);
        scanner.feed(b"\x1b[?1049$h");
        assert!(!scanner.modes().alt_screen);
        let mut long = b"\x1b[?".to_vec();
        long.extend(std::iter::repeat_n(b'0', 100));
        long.extend_from_slice(b"1049h");
        scanner.feed(&long);
        assert!(!scanner.modes().alt_screen);
    }
}
