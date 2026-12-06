//! Pure decoding of complete CSI and SS3 sequences into input events.
//!
//! The streaming state machine in the parent module collects the bytes of one
//! sequence and hands the parameter bytes plus the final byte to this module.
//! Nothing here keeps state, so every function is a deterministic mapping.

use crate::proto::{CursorPos, InputEvent, Key, KeyCode, Modifiers};

/// Result of decoding one complete control sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    /// A recognized input event.
    Event(InputEvent),
    /// A recognized sequence that intentionally produces no event, such as a
    /// Kitty key release or a stray paste-end marker.
    Nothing,
    /// An unrecognized sequence; the caller emits its raw bytes.
    Unknown,
}

/// Parsed `;`-separated parameter fields, each holding `:`-separated subfields.
///
/// Empty subfields are kept as `None` so positional meaning is preserved.
struct Params(Vec<Vec<Option<u32>>>);

impl Params {
    /// Parses CSI parameter bytes, rejecting private markers, intermediates,
    /// and numbers that overflow `u32`.
    fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() {
            return Some(Self(Vec::new()));
        }
        let mut fields = Vec::new();
        for field in bytes.split(|&byte| byte == b';') {
            let mut subfields = Vec::new();
            for subfield in field.split(|&byte| byte == b':') {
                // An empty subfield means "use the default".
                let value = if subfield.is_empty() {
                    None
                } else {
                    Some(parse_number(subfield)?)
                };
                subfields.push(value);
            }
            fields.push(subfields);
        }
        Some(Self(fields))
    }

    /// Returns the numeric value at `field`/`subfield`, if present.
    fn get(&self, field: usize, subfield: usize) -> Option<u32> {
        self.0.get(field)?.get(subfield).copied().flatten()
    }

    /// Returns the number of `;`-separated fields.
    const fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns whether no parameters were supplied.
    const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Parses one non-empty decimal subfield. Any non-digit byte or overflow
/// rejects the whole sequence (`None`).
fn parse_number(bytes: &[u8]) -> Option<u32> {
    let mut value: u32 = 0;
    for &byte in bytes {
        let digit = char::from(byte).to_digit(10)?;
        value = value.checked_mul(10)?.checked_add(digit)?;
    }
    Some(value)
}

/// Modifier state decoded from an xterm/Kitty modifier parameter.
struct KeyModifiers {
    modifiers: Modifiers,
    release: bool,
}

/// Decodes the modifier parameter (`field 1`) shared by xterm and Kitty.
///
/// The encoded value is `1 + bitmask` with shift=1, alt=2, ctrl=4. Caps Lock
/// (64) and Num Lock (128) are ignored. Super, hyper, and meta (8, 16, 32)
/// cannot be represented by [`Modifiers`], so such keys are reported as
/// unknown rather than silently stripped. Kitty event type 3 marks a release.
fn key_modifiers(params: &Params) -> Option<KeyModifiers> {
    let bits = params.get(1, 0).unwrap_or(1).saturating_sub(1);
    if bits > 0xff || bits & 0b0011_1000 != 0 {
        return None;
    }
    Some(KeyModifiers {
        modifiers: Modifiers {
            ctrl: bits & 0b100 != 0,
            alt: bits & 0b010 != 0,
            shift: bits & 0b001 != 0,
        },
        release: params.get(1, 1) == Some(3),
    })
}

/// Builds a key event for `code` using the modifier parameter in `params`.
fn key_event(code: KeyCode, params: &Params) -> Decoded {
    match key_modifiers(params) {
        None => Decoded::Unknown,
        Some(KeyModifiers { release: true, .. }) => Decoded::Nothing,
        Some(KeyModifiers {
            modifiers,
            release: false,
        }) => Decoded::Event(InputEvent::Key(normalize(Key { code, modifiers }))),
    }
}

/// Folds Shift into the key code where the legacy encoding would have done so:
/// Shift+Tab becomes [`KeyCode::BackTab`] and Shift+letter becomes the
/// uppercase letter.
const fn normalize(key: Key) -> Key {
    if !key.modifiers.shift {
        return key;
    }
    let unshifted = Modifiers {
        shift: false,
        ..key.modifiers
    };
    match key.code {
        KeyCode::Tab | KeyCode::BackTab => Key {
            code: KeyCode::BackTab,
            modifiers: unshifted,
        },
        KeyCode::Char(ch) if ch.is_ascii_lowercase() => Key {
            code: KeyCode::Char(ch.to_ascii_uppercase()),
            modifiers: unshifted,
        },
        _ => key,
    }
}

/// Decodes a complete CSI sequence given its parameter bytes and final byte.
///
/// `expecting_cursor_report` gates `CSI <row>;<col> R`: when no report is
/// outstanding the sequence is [`Decoded::Unknown`] so a stale reply never
/// turns into a modified F3 keypress.
pub fn decode_csi(params: &[u8], final_byte: u8, expecting_cursor_report: bool) -> Decoded {
    if params
        .first()
        .is_some_and(|byte| (0x3c..=0x3f).contains(byte))
    {
        return Decoded::Unknown;
    }
    let Some(params) = Params::parse(params) else {
        return Decoded::Unknown;
    };
    match final_byte {
        b'A' => key_event(KeyCode::Up, &params),
        b'B' => key_event(KeyCode::Down, &params),
        b'C' => key_event(KeyCode::Right, &params),
        b'D' => key_event(KeyCode::Left, &params),
        b'H' => key_event(KeyCode::Home, &params),
        b'F' => key_event(KeyCode::End, &params),
        b'P' => key_event(KeyCode::F(1), &params),
        b'Q' => key_event(KeyCode::F(2), &params),
        b'S' => key_event(KeyCode::F(4), &params),
        b'R' => decode_r(&params, expecting_cursor_report),
        b'Z' => key_event(KeyCode::BackTab, &params),
        b'I' if params.is_empty() => Decoded::Event(InputEvent::FocusGained),
        b'O' if params.is_empty() => Decoded::Event(InputEvent::FocusLost),
        b'~' => decode_tilde(&params),
        b'u' => decode_kitty(&params),
        _ => Decoded::Unknown,
    }
}

/// Decodes `CSI ... R`: a cursor position report when one is expected, plain
/// F3 when it carries at most one parameter, and unknown otherwise.
fn decode_r(params: &Params, expecting_cursor_report: bool) -> Decoded {
    if params.len() < 2 {
        return key_event(KeyCode::F(3), params);
    }
    if !expecting_cursor_report || params.len() != 2 {
        return Decoded::Unknown;
    }
    let (Some(row), Some(col)) = (params.get(0, 0), params.get(1, 0)) else {
        return Decoded::Unknown;
    };
    Decoded::Event(InputEvent::CursorPosition(CursorPos {
        row: to_zero_based(row),
        col: to_zero_based(col),
    }))
}

/// Converts a one-based terminal coordinate to a zero-based `u16`, clamping.
fn to_zero_based(value: u32) -> u16 {
    u16::try_from(value.saturating_sub(1)).unwrap_or(u16::MAX)
}

/// Decodes `CSI <number> [; <modifiers>] ~` (vt220-style editing/function keys).
fn decode_tilde(params: &Params) -> Decoded {
    let code = match params.get(0, 0) {
        Some(1 | 7) => KeyCode::Home,
        Some(4 | 8) => KeyCode::End,
        Some(3) => KeyCode::Delete,
        Some(5) => KeyCode::PageUp,
        Some(6) => KeyCode::PageDown,
        Some(11) => KeyCode::F(1),
        Some(12) => KeyCode::F(2),
        Some(13) => KeyCode::F(3),
        Some(14) => KeyCode::F(4),
        Some(15) => KeyCode::F(5),
        Some(17) => KeyCode::F(6),
        Some(18) => KeyCode::F(7),
        Some(19) => KeyCode::F(8),
        Some(20) => KeyCode::F(9),
        Some(21) => KeyCode::F(10),
        Some(23) => KeyCode::F(11),
        Some(24) => KeyCode::F(12),
        // A paste-end marker outside a paste carries no input.
        Some(201) => return Decoded::Nothing,
        _ => return Decoded::Unknown,
    };
    key_event(code, params)
}

/// Kitty keyboard protocol code points that map to a [`KeyCode`].
enum KittyKey {
    Code(KeyCode),
    /// A lone modifier key press; produces no event.
    Ignore,
    Unknown,
}

/// First code point of Kitty's keypad digit block (`KP_0`).
const KITTY_KP_0: u32 = 57_399;

/// Maps a Kitty key code point to a key code.
fn kitty_key(code: u32) -> KittyKey {
    let key = match code {
        8 | 127 => KeyCode::Backspace,
        9 => KeyCode::Tab,
        13 | 57_414 => KeyCode::Enter,
        27 => KeyCode::Escape,
        KITTY_KP_0..=57_408 => {
            let digit = code
                .checked_sub(KITTY_KP_0)
                .and_then(|value| char::from_digit(value, 10));
            match digit {
                Some(ch) => KeyCode::Char(ch),
                None => return KittyKey::Unknown,
            }
        }
        57_409 => KeyCode::Char('.'),
        57_410 => KeyCode::Char('/'),
        57_411 => KeyCode::Char('*'),
        57_412 => KeyCode::Char('-'),
        57_413 => KeyCode::Char('+'),
        57_415 => KeyCode::Char('='),
        57_416 => KeyCode::Char(','),
        57_417 => KeyCode::Left,
        57_418 => KeyCode::Right,
        57_419 => KeyCode::Up,
        57_420 => KeyCode::Down,
        57_421 => KeyCode::PageUp,
        57_422 => KeyCode::PageDown,
        57_423 => KeyCode::Home,
        57_424 => KeyCode::End,
        57_426 => KeyCode::Delete,
        // Shift/Ctrl/Alt/Super/Hyper/Meta (left and right) and ISO level shifts.
        57_441..=57_454 => return KittyKey::Ignore,
        _ => match char::from_u32(code) {
            Some(ch) if is_text_char(ch) => KeyCode::Char(ch),
            _ => return KittyKey::Unknown,
        },
    };
    KittyKey::Code(key)
}

/// Returns whether `ch` is a printable, non-private-use character.
fn is_text_char(ch: char) -> bool {
    !ch.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&ch)
}

/// Decodes `CSI <code>[:<shifted>[:<base>]] [; <modifiers>[:<event>] [; <text>]] u`.
fn decode_kitty(params: &Params) -> Decoded {
    let Some(code) = params.get(0, 0) else {
        return Decoded::Unknown;
    };
    let code = match kitty_key(code) {
        KittyKey::Code(code) => code,
        KittyKey::Ignore => return Decoded::Nothing,
        KittyKey::Unknown => return Decoded::Unknown,
    };
    let Some(KeyModifiers { modifiers, release }) = key_modifiers(params) else {
        return Decoded::Unknown;
    };
    if release {
        return Decoded::Nothing;
    }
    // Prefer the terminal-reported shifted key (e.g. Shift+1 -> '!') when the
    // "report alternate keys" flag supplied one.
    let shifted = params
        .get(0, 1)
        .and_then(char::from_u32)
        .filter(|ch| is_text_char(*ch));
    if let (KeyCode::Char(_), true, Some(ch)) = (code, modifiers.shift, shifted) {
        return Decoded::Event(InputEvent::Key(Key {
            code: KeyCode::Char(ch),
            modifiers: Modifiers {
                shift: false,
                ..modifiers
            },
        }));
    }
    Decoded::Event(InputEvent::Key(normalize(Key { code, modifiers })))
}

/// Decodes the final byte of an `ESC O <final>` (SS3) sequence.
pub const fn decode_ss3(final_byte: u8) -> Option<KeyCode> {
    let code = match final_byte {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        b'M' => KeyCode::Enter,
        b'P' => KeyCode::F(1),
        b'Q' => KeyCode::F(2),
        b'R' => KeyCode::F(3),
        b'S' => KeyCode::F(4),
        _ => return None,
    };
    Some(code)
}
