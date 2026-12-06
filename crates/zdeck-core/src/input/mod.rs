//! Streaming raw-byte terminal input decoder (UTF-8, CSI/SS3, paste, DSR, Kitty).
//!
//! [`InputDecoder`] turns the outer terminal's stdin bytes into
//! [`InputEvent`]s. It is a pure state machine: the host feeds whatever chunks
//! `read(2)` returned and owns the lone-Escape timer.
//!
//! # Guarantees
//!
//! - **Split invariance.** Without an intervening [`InputDecoder::on_esc_timeout`],
//!   the emitted events depend only on the concatenated byte stream, never on
//!   how it was chunked.
//! - **No panics.** Any byte sequence is accepted. Invalid UTF-8 is dropped;
//!   unrecognized escape sequences surface as [`InputEvent::Raw`].
//! - **Bounded memory.** Pending sequence bytes never exceed
//!   [`MAX_SEQUENCE_BYTES`] and buffered paste bytes never exceed
//!   [`MAX_PASTE_BYTES`].
//! - **Paste never submits.** Bracketed paste content is emitted only as
//!   [`InputEvent::Paste`], with `\r\n` and `\r` normalized to `\n`.
//!
//! # Escape timer contract
//!
//! At most one of [`DecodeOutput::arm_esc_timer`] and
//! [`DecodeOutput::cancel_esc_timer`] is set. `arm` means "(re)start the timer
//! with a fresh deadline"; `cancel` means "stop any running timer". When the
//! timer fires, the host calls [`InputDecoder::on_esc_timeout`], which flushes
//! a lone `ESC` as [`KeyCode::Escape`], a bare `ESC [` / `ESC O` as Alt+`[` /
//! Alt+`O`, and any longer incomplete sequence as [`InputEvent::Raw`].

mod csi;

use crate::proto::{InputEvent, Key, KeyCode, Modifiers};
use csi::Decoded;

/// Maximum number of buffered bracketed-paste bytes (1 MiB). Bytes beyond the
/// cap are dropped until the paste-end marker arrives.
pub const MAX_PASTE_BYTES: usize = 1_048_576;

/// Maximum number of bytes buffered for one escape sequence. Longer CSI
/// sequences are emitted as [`InputEvent::Raw`] and the remainder discarded.
pub const MAX_SEQUENCE_BYTES: usize = 64;

const ESC: u8 = 0x1b;
const PASTE_START_PARAMS: &[u8] = b"200";
const PASTE_END: &[u8] = b"\x1b[201~";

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

/// Position inside the decoding state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    /// No sequence in progress.
    #[default]
    Ground,
    /// Received `ESC`; the next byte decides between Alt+key and a sequence.
    Esc,
    /// Inside a multi-byte UTF-8 character, optionally Alt-prefixed by `ESC`.
    Utf8 { alt: bool, remaining: u8 },
    /// Inside `ESC [` parameter/intermediate bytes.
    Csi,
    /// An over-long CSI sequence was emitted raw; skipping to its final byte.
    CsiDiscard,
    /// Received `ESC O`; the next byte is the SS3 final.
    Ss3,
    /// Inside bracketed paste; `matched` bytes of the end marker were seen.
    Paste { matched: usize },
}

impl State {
    /// Returns whether an incomplete escape sequence awaits the Escape timer.
    const fn awaits_esc_timeout(self) -> bool {
        matches!(self, Self::Esc | Self::Csi | Self::CsiDiscard | Self::Ss3)
    }
}

/// Stateful streaming decoder for outer stdin bytes.
#[derive(Debug, Clone, Default)]
pub struct InputDecoder {
    expecting_cursor_report: bool,
    state: State,
    /// Raw bytes of the sequence or character currently being decoded.
    pending: Vec<u8>,
    /// Bracketed paste payload collected so far.
    paste: Vec<u8>,
    /// Whether paste bytes were dropped because of [`MAX_PASTE_BYTES`].
    paste_truncated: bool,
    /// Whether the last output asked the host to arm the Escape timer.
    esc_timer_armed: bool,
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
    ///
    /// Receiving a report resets this to `false`.
    #[must_use]
    pub const fn expecting_cursor_report(&self) -> bool {
        self.expecting_cursor_report
    }

    /// Returns whether the decoder is inside a bracketed paste.
    #[must_use]
    pub const fn in_paste(&self) -> bool {
        matches!(self.state, State::Paste { .. })
    }

    /// Returns the number of bytes currently buffered (pending sequence plus
    /// paste payload). Never exceeds `MAX_SEQUENCE_BYTES + MAX_PASTE_BYTES`.
    #[must_use]
    pub const fn buffered_len(&self) -> usize {
        self.pending.len().saturating_add(self.paste.len())
    }

    /// Feeds raw stdin bytes into the decoder.
    pub fn feed(&mut self, bytes: &[u8]) -> DecodeOutput {
        let mut out = DecodeOutput::default();
        if bytes.is_empty() {
            return out;
        }
        let was_armed = std::mem::take(&mut self.esc_timer_armed);
        for &byte in bytes {
            self.step(byte, &mut out.events);
        }
        if self.state.awaits_esc_timeout() {
            self.esc_timer_armed = true;
            out.arm_esc_timer = true;
        } else if was_armed {
            out.cancel_esc_timer = true;
        }
        out
    }

    /// Feeds bytes only until the first decoded event, returning the output
    /// and the number of bytes consumed.
    ///
    /// Callers that must stop decoding the instant an event changes who owns
    /// the keyboard (for example, `Enter` handing input to a running command)
    /// call this in a loop and route the unconsumed tail elsewhere. Feeding a
    /// stream through repeated `feed_step` calls yields the same events as one
    /// [`InputDecoder::feed`] call.
    ///
    /// ```
    /// use zdeck_core::input::InputDecoder;
    ///
    /// let mut decoder = InputDecoder::new();
    /// let (out, used) = decoder.feed_step(b"a\rrest");
    /// assert_eq!(out.events.len(), 1);
    /// assert_eq!(used, 1);
    /// ```
    pub fn feed_step(&mut self, bytes: &[u8]) -> (DecodeOutput, usize) {
        let mut out = DecodeOutput::default();
        if bytes.is_empty() {
            return (out, 0);
        }
        let was_armed = std::mem::take(&mut self.esc_timer_armed);
        let mut consumed = 0_usize;
        for &byte in bytes {
            consumed = consumed.saturating_add(1);
            self.step(byte, &mut out.events);
            if !out.events.is_empty() {
                break;
            }
        }
        if self.state.awaits_esc_timeout() {
            self.esc_timer_armed = true;
            out.arm_esc_timer = true;
        } else if was_armed {
            out.cancel_esc_timer = true;
        }
        (out, consumed)
    }

    /// Flushes a pending lone `ESC` byte after the disambiguation timer fires.
    pub fn on_esc_timeout(&mut self) -> DecodeOutput {
        self.esc_timer_armed = false;
        let mut out = DecodeOutput::default();
        match self.state {
            State::Esc => out
                .events
                .push(InputEvent::Key(Key::plain(KeyCode::Escape))),
            State::Csi => self.abort_introducer(b'[', &mut out.events),
            State::Ss3 => self.abort_introducer(b'O', &mut out.events),
            State::CsiDiscard => {}
            State::Ground | State::Utf8 { .. } | State::Paste { .. } => return out,
        }
        self.reset();
        out
    }

    fn reset(&mut self) {
        self.state = State::Ground;
        self.pending.clear();
    }

    fn step(&mut self, byte: u8, events: &mut Vec<InputEvent>) {
        match self.state {
            State::Ground => self.ground(byte, events),
            State::Esc => self.after_esc(byte, events),
            State::Utf8 { alt, remaining } => self.utf8_continuation(byte, alt, remaining, events),
            State::Csi => self.csi(byte, events),
            State::CsiDiscard => self.csi_discard(byte, events),
            State::Ss3 => self.ss3(byte, events),
            State::Paste { matched } => self.paste_byte(byte, matched, events),
        }
    }

    fn ground(&mut self, byte: u8, events: &mut Vec<InputEvent>) {
        self.reset();
        match byte {
            ESC => {
                self.pending.push(ESC);
                self.state = State::Esc;
            }
            0x80..=0xff => self.start_utf8(byte, false, events),
            _ => {
                if let Some(key) = ascii_key(byte) {
                    events.push(InputEvent::Key(key));
                }
            }
        }
    }

    fn after_esc(&mut self, byte: u8, events: &mut Vec<InputEvent>) {
        match byte {
            b'[' => {
                self.pending.push(byte);
                self.state = State::Csi;
            }
            b'O' => {
                self.pending.push(byte);
                self.state = State::Ss3;
            }
            // A second ESC resolves the first as a plain Escape press and
            // starts a new disambiguation window.
            ESC => events.push(InputEvent::Key(Key::plain(KeyCode::Escape))),
            0x80..=0xff => self.start_utf8(byte, true, events),
            _ => {
                self.reset();
                if let Some(key) = ascii_key(byte) {
                    events.push(InputEvent::Key(with_alt(key)));
                }
            }
        }
    }

    fn start_utf8(&mut self, lead: u8, alt: bool, events: &mut Vec<InputEvent>) {
        let remaining = match lead {
            0xc2..=0xdf => 1,
            0xe0..=0xef => 2,
            0xf0..=0xf4 => 3,
            _ => {
                // Invalid lead byte: drop it. A preceding ESC is still a key.
                if alt {
                    events.push(InputEvent::Key(Key::plain(KeyCode::Escape)));
                }
                self.reset();
                return;
            }
        };
        self.pending.push(lead);
        self.state = State::Utf8 { alt, remaining };
    }

    fn utf8_continuation(
        &mut self,
        byte: u8,
        alt: bool,
        remaining: u8,
        events: &mut Vec<InputEvent>,
    ) {
        if byte & 0xc0 != 0x80 {
            // Truncated character: drop it and reprocess this byte afresh.
            if alt {
                events.push(InputEvent::Key(Key::plain(KeyCode::Escape)));
            }
            self.ground(byte, events);
            return;
        }
        self.pending.push(byte);
        let remaining = remaining.saturating_sub(1);
        if remaining > 0 {
            self.state = State::Utf8 { alt, remaining };
            return;
        }
        let decoded = self
            .pending
            .get(usize::from(alt)..)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|text| text.chars().next());
        match decoded {
            Some(ch) => {
                let key = Key::char(ch);
                events.push(InputEvent::Key(if alt { with_alt(key) } else { key }));
            }
            // Overlong encodings and surrogates are dropped like other invalid UTF-8.
            None if alt => events.push(InputEvent::Key(Key::plain(KeyCode::Escape))),
            None => {}
        }
        self.reset();
    }

    fn csi(&mut self, byte: u8, events: &mut Vec<InputEvent>) {
        match byte {
            0x20..=0x3f => {
                if self.pending.len() >= MAX_SEQUENCE_BYTES {
                    events.push(InputEvent::Raw(std::mem::take(&mut self.pending)));
                    self.state = State::CsiDiscard;
                } else {
                    self.pending.push(byte);
                }
            }
            0x40..=0x7e => {
                self.pending.push(byte);
                self.finish_csi(events);
            }
            _ => {
                self.abort_introducer(b'[', events);
                self.ground(byte, events);
            }
        }
    }

    fn csi_discard(&mut self, byte: u8, events: &mut Vec<InputEvent>) {
        match byte {
            0x20..=0x3f => {}
            0x40..=0x7e => self.reset(),
            _ => self.ground(byte, events),
        }
    }

    fn finish_csi(&mut self, events: &mut Vec<InputEvent>) {
        let Some((&final_byte, params)) = self.pending.get(2..).and_then(<[u8]>::split_last) else {
            self.reset();
            return;
        };
        if final_byte == b'~' && params == PASTE_START_PARAMS {
            self.pending.clear();
            self.paste = Vec::new();
            self.paste_truncated = false;
            self.state = State::Paste { matched: 0 };
            return;
        }
        match csi::decode_csi(params, final_byte, self.expecting_cursor_report) {
            Decoded::Event(event) => {
                if matches!(event, InputEvent::CursorPosition(_)) {
                    self.expecting_cursor_report = false;
                }
                events.push(event);
            }
            Decoded::Nothing => {}
            Decoded::Unknown => events.push(InputEvent::Raw(std::mem::take(&mut self.pending))),
        }
        self.reset();
    }

    fn ss3(&mut self, byte: u8, events: &mut Vec<InputEvent>) {
        if let Some(code) = csi::decode_ss3(byte) {
            events.push(InputEvent::Key(Key::plain(code)));
            self.reset();
        } else {
            self.abort_introducer(b'O', events);
            self.ground(byte, events);
        }
    }

    /// Resolves an interrupted `ESC <intro> ...` sequence: a bare introducer is
    /// Alt+`intro`, anything longer is emitted as raw bytes.
    fn abort_introducer(&mut self, intro: u8, events: &mut Vec<InputEvent>) {
        if self.pending.len() <= 2 {
            events.push(InputEvent::Key(Key::alt(char::from(intro))));
        } else {
            events.push(InputEvent::Raw(std::mem::take(&mut self.pending)));
        }
        self.reset();
    }

    fn paste_byte(&mut self, byte: u8, matched: usize, events: &mut Vec<InputEvent>) {
        if PASTE_END.get(matched) == Some(&byte) {
            let matched = matched.saturating_add(1);
            if matched >= PASTE_END.len() {
                self.finish_paste(events);
            } else {
                self.state = State::Paste { matched };
            }
            return;
        }
        // The partial marker was paste content after all. ESC only occurs at
        // the start of the marker, so restarting the match is sufficient.
        if let Some(prefix) = PASTE_END.get(..matched) {
            for &content in prefix {
                self.push_paste(content);
            }
        }
        if byte == ESC {
            self.state = State::Paste { matched: 1 };
        } else {
            self.push_paste(byte);
            self.state = State::Paste { matched: 0 };
        }
    }

    fn push_paste(&mut self, byte: u8) {
        if self.paste.len() < MAX_PASTE_BYTES {
            self.paste.push(byte);
        } else {
            self.paste_truncated = true;
        }
    }

    fn finish_paste(&mut self, events: &mut Vec<InputEvent>) {
        let mut bytes = std::mem::take(&mut self.paste);
        if self.paste_truncated
            && let Err(error) = std::str::from_utf8(&bytes)
            && error.error_len().is_none()
        {
            // The cap split a character; drop the incomplete tail.
            bytes.truncate(error.valid_up_to());
        }
        self.paste_truncated = false;
        let text = String::from_utf8_lossy(&bytes)
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        if !text.is_empty() {
            events.push(InputEvent::Paste(text));
        }
        self.reset();
    }
}

/// Maps a single 7-bit byte (other than `ESC`) to a key.
fn ascii_key(byte: u8) -> Option<Key> {
    let key = match byte {
        0x0d => Key::plain(KeyCode::Enter),
        0x09 => Key::plain(KeyCode::Tab),
        0x08 | 0x7f => Key::plain(KeyCode::Backspace),
        0x00 => Key::ctrl(' '),
        0x01..=0x07 | 0x0a..=0x0c | 0x0e..=0x1a => Key::ctrl(char::from(byte | 0x60)),
        0x1c..=0x1f => Key::ctrl(char::from(byte | 0x40)),
        0x20..=0x7e => Key::char(char::from(byte)),
        _ => return None,
    };
    Some(key)
}

/// Adds the Alt modifier to `key`.
const fn with_alt(key: Key) -> Key {
    Key {
        code: key.code,
        modifiers: Modifiers {
            alt: true,
            ..key.modifiers
        },
    }
}
