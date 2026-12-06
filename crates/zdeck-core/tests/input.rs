//! Behavioral tests for the streaming terminal input decoder.

use zdeck_core::input::{DecodeOutput, InputDecoder, MAX_PASTE_BYTES, MAX_SEQUENCE_BYTES};
use zdeck_core::{CursorPos, InputEvent, Key, KeyCode, Modifiers};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Deterministic `SplitMix64` generator so fuzz runs are reproducible.
struct Rng(u64);

impl Rng {
    const fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        let bound = u64::try_from(bound).unwrap_or(u64::MAX);
        usize::try_from(self.next().checked_rem(bound).unwrap_or(0)).unwrap_or(0)
    }

    const fn byte(&mut self) -> u8 {
        self.next().to_le_bytes()[0]
    }
}

const fn key(code: KeyCode) -> InputEvent {
    InputEvent::Key(Key::plain(code))
}

const fn ch(c: char) -> InputEvent {
    InputEvent::Key(Key::char(c))
}

const fn ctrl(c: char) -> InputEvent {
    InputEvent::Key(Key::ctrl(c))
}

const fn alt(c: char) -> InputEvent {
    InputEvent::Key(Key::alt(c))
}

const fn with_mods(code: KeyCode, ctrl: bool, alt: bool, shift: bool) -> InputEvent {
    InputEvent::Key(Key {
        code,
        modifiers: Modifiers { ctrl, alt, shift },
    })
}

fn paste(text: &str) -> InputEvent {
    InputEvent::Paste(text.to_owned())
}

/// Feeds `chunks` in order into a decoder with the given DSR expectation and
/// returns all events.
fn decode_chunks<'a>(
    chunks: impl IntoIterator<Item = &'a [u8]>,
    expecting: bool,
) -> Vec<InputEvent> {
    let mut decoder = InputDecoder::new();
    decoder.set_expecting_cursor_report(expecting);
    chunks
        .into_iter()
        .flat_map(|chunk| decoder.feed(chunk).events)
        .collect()
}

fn decode(bytes: &[u8]) -> Vec<InputEvent> {
    decode_chunks([bytes], false)
}

// ---------------------------------------------------------------------------
// Fixtures and split invariance
// ---------------------------------------------------------------------------

/// Byte streams paired with the events they must decode to.
#[allow(clippy::too_many_lines)]
fn fixtures() -> Vec<(&'static [u8], bool, Vec<InputEvent>)> {
    vec![
        (b"ls -la\r", false, vec![
            ch('l'), ch('s'), ch(' '), ch('-'), ch('l'), ch('a'), key(KeyCode::Enter),
        ]),
        ("héllo €𝄞".as_bytes(), false, vec![
            ch('h'), ch('é'), ch('l'), ch('l'), ch('o'), ch(' '), ch('€'), ch('𝄞'),
        ]),
        (b"\t\x7f\x08\x01\x1a\x0a\x00\x1f", false, vec![
            key(KeyCode::Tab),
            key(KeyCode::Backspace),
            key(KeyCode::Backspace),
            ctrl('a'),
            ctrl('z'),
            ctrl('j'),
            ctrl(' '),
            ctrl('_'),
        ]),
        (b"\x1ba\x1b\x7f\x1b\r\x1bB", false, vec![
            alt('a'),
            with_mods(KeyCode::Backspace, false, true, false),
            with_mods(KeyCode::Enter, false, true, false),
            alt('B'),
        ]),
        ("\x1bé".as_bytes(), false, vec![alt('é')]),
        (b"\x1b[A\x1b[B\x1b[C\x1b[D\x1b[H\x1b[F", false, vec![
            key(KeyCode::Up),
            key(KeyCode::Down),
            key(KeyCode::Right),
            key(KeyCode::Left),
            key(KeyCode::Home),
            key(KeyCode::End),
        ]),
        (b"\x1bOA\x1bOD\x1bOH\x1bOF\x1bOM", false, vec![
            key(KeyCode::Up),
            key(KeyCode::Left),
            key(KeyCode::Home),
            key(KeyCode::End),
            key(KeyCode::Enter),
        ]),
        (b"\x1b[1~\x1b[4~\x1b[7~\x1b[8~\x1b[3~\x1b[5~\x1b[6~\x1b[Z", false, vec![
            key(KeyCode::Home),
            key(KeyCode::End),
            key(KeyCode::Home),
            key(KeyCode::End),
            key(KeyCode::Delete),
            key(KeyCode::PageUp),
            key(KeyCode::PageDown),
            key(KeyCode::BackTab),
        ]),
        (b"\x1bOP\x1bOQ\x1bOR\x1bOS", false, (1..=4).map(|n| key(KeyCode::F(n))).collect()),
        (
            b"\x1b[11~\x1b[12~\x1b[13~\x1b[14~\x1b[15~\x1b[17~\x1b[18~\x1b[19~\x1b[20~\x1b[21~\x1b[23~\x1b[24~",
            false,
            (1..=12).map(|n| key(KeyCode::F(n))).collect(),
        ),
        (b"\x1b[1;2A\x1b[1;3B\x1b[1;5C\x1b[1;6D\x1b[1;8H\x1b[3;5~\x1b[1;5P", false, vec![
            with_mods(KeyCode::Up, false, false, true),
            with_mods(KeyCode::Down, false, true, false),
            with_mods(KeyCode::Right, true, false, false),
            with_mods(KeyCode::Left, true, false, true),
            with_mods(KeyCode::Home, true, true, true),
            with_mods(KeyCode::Delete, true, false, false),
            with_mods(KeyCode::F(1), true, false, false),
        ]),
        (b"\x1b[I\x1b[O", false, vec![InputEvent::FocusGained, InputEvent::FocusLost]),
        (b"\x1b[97u\x1b[97;5u\x1b[13u\x1b[13;3u\x1b[9;2u\x1b[105;5u\x1b[97;2u\x1b[49:33;2u", false, vec![
            ch('a'),
            ctrl('a'),
            key(KeyCode::Enter),
            with_mods(KeyCode::Enter, false, true, false),
            key(KeyCode::BackTab),
            ctrl('i'),
            ch('A'),
            ch('!'),
        ]),
        (b"\x1b[97;1:3u\x1b[57441;2u\x1b[57399u\x1b[57414u", false, vec![
            ch('0'),
            key(KeyCode::Enter),
        ]),
        (b"\x1b[200~echo hi\r\nrm -rf /\r\x1b[A\x1b[201~x", false, vec![
            paste("echo hi\nrm -rf /\n\x1b[A"),
            ch('x'),
        ]),
        (b"\x1b[200~a\x1b[201b\x1b\x1b[2\x1b[201~", false, vec![paste("a\x1b[201b\x1b\x1b[2")]),
        (b"\x1b[12;40R", true, vec![InputEvent::CursorPosition(CursorPos { row: 11, col: 39 })]),
        (b"\x1b[12;40Ra", false, vec![InputEvent::Raw(b"\x1b[12;40R".to_vec()), ch('a')]),
        (b"\x1b[?1;2c\x1b[2~", false, vec![
            InputEvent::Raw(b"\x1b[?1;2c".to_vec()),
            InputEvent::Raw(b"\x1b[2~".to_vec()),
        ]),
        (b"\x1b[\r\x1bOx\x1b\x1b[A", false, vec![
            alt('['),
            key(KeyCode::Enter),
            alt('O'),
            ch('x'),
            key(KeyCode::Escape),
            key(KeyCode::Up),
        ]),
        (b"a\xffb\xe2\x82c\xed\xa0\x80d", false, vec![ch('a'), ch('b'), ch('c'), ch('d')]),
        (b"\x1b[201~z", false, vec![ch('z')]),
    ]
}

#[test]
fn fixtures_decode_as_expected_when_fed_at_once() {
    for (bytes, expecting, expected) in fixtures() {
        assert_eq!(
            decode_chunks([bytes], expecting),
            expected,
            "fixture {bytes:?}"
        );
    }
}

#[test]
fn fixtures_are_invariant_under_byte_by_byte_feeding() {
    for (bytes, expecting, expected) in fixtures() {
        let chunks = bytes.chunks(1);
        assert_eq!(
            decode_chunks(chunks, expecting),
            expected,
            "fixture {bytes:?}"
        );
    }
}

#[test]
fn fixtures_are_invariant_under_every_single_split() {
    for (bytes, expecting, expected) in fixtures() {
        for index in 0..=bytes.len() {
            let chunks = <[&[u8]; 2]>::from(bytes.split_at(index));
            assert_eq!(
                decode_chunks(chunks, expecting),
                expected,
                "fixture {bytes:?} split at {index}"
            );
        }
    }
}

#[test]
fn fixtures_are_invariant_under_every_two_way_split() {
    for (bytes, expecting, expected) in fixtures() {
        for first in 0..=bytes.len() {
            for second in first..=bytes.len() {
                let chunks = [&bytes[..first], &bytes[first..second], &bytes[second..]];
                assert_eq!(
                    decode_chunks(chunks, expecting),
                    expected,
                    "fixture {bytes:?} split at {first},{second}"
                );
            }
        }
    }
}

#[test]
fn fixtures_are_invariant_under_seeded_random_chunking() {
    let mut rng = Rng(0x5eed);
    for (bytes, expecting, expected) in fixtures() {
        for _ in 0..200 {
            let mut chunks = Vec::new();
            let mut rest = bytes;
            while !rest.is_empty() {
                let (head, tail) = rest.split_at(rng.below(rest.len() + 1));
                chunks.push(head);
                rest = tail;
            }
            assert_eq!(
                decode_chunks(chunks, expecting),
                expected,
                "fixture {bytes:?}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Lone Escape timer disambiguation
// ---------------------------------------------------------------------------

#[test]
fn lone_escape_arms_timer_and_flushes_on_timeout() {
    let mut decoder = InputDecoder::new();
    let out = decoder.feed(b"\x1b");
    assert_eq!(
        out,
        DecodeOutput {
            events: vec![],
            arm_esc_timer: true,
            cancel_esc_timer: false
        }
    );
    let out = decoder.on_esc_timeout();
    assert_eq!(out.events, vec![key(KeyCode::Escape)]);
    assert!(!out.arm_esc_timer);
    // The decoder is back in ground state; a later byte is a plain key.
    let out = decoder.feed(b"a");
    assert_eq!(out.events, vec![ch('a')]);
    assert!(!out.cancel_esc_timer, "no timer is armed after the flush");
}

#[test]
fn byte_after_escape_cancels_timer_and_forms_alt_key() {
    let mut decoder = InputDecoder::new();
    assert!(decoder.feed(b"\x1b").arm_esc_timer);
    let out = decoder.feed(b"f");
    assert_eq!(out.events, vec![alt('f')]);
    assert!(out.cancel_esc_timer);
    assert!(!out.arm_esc_timer);
    assert!(
        decoder.on_esc_timeout().events.is_empty(),
        "stale timeout is a no-op"
    );
}

#[test]
fn csi_split_after_escape_cancels_timer_and_decodes_arrow() {
    let mut decoder = InputDecoder::new();
    assert!(decoder.feed(b"\x1b").arm_esc_timer);
    let out = decoder.feed(b"[");
    assert!(out.arm_esc_timer, "incomplete CSI re-arms the timer");
    assert!(
        !out.cancel_esc_timer,
        "arm and cancel are mutually exclusive"
    );
    let out = decoder.feed(b"A");
    assert_eq!(out.events, vec![key(KeyCode::Up)]);
    assert!(out.cancel_esc_timer);
}

#[test]
fn timeout_resolves_bare_introducers_as_alt_keys() {
    let mut decoder = InputDecoder::new();
    decoder.feed(b"\x1b[");
    assert_eq!(decoder.on_esc_timeout().events, vec![alt('[')]);
    decoder.feed(b"\x1bO");
    assert_eq!(decoder.on_esc_timeout().events, vec![alt('O')]);
    decoder.feed(b"\x1b[1;");
    assert_eq!(
        decoder.on_esc_timeout().events,
        vec![InputEvent::Raw(b"\x1b[1;".to_vec())]
    );
    assert_eq!(decoder.feed(b"A").events, vec![ch('A')]);
}

#[test]
fn trailing_escape_after_other_input_arms_timer() {
    let mut decoder = InputDecoder::new();
    let out = decoder.feed(b"ab\x1b");
    assert_eq!(out.events, vec![ch('a'), ch('b')]);
    assert!(out.arm_esc_timer);
    assert_eq!(decoder.on_esc_timeout().events, vec![key(KeyCode::Escape)]);
}

#[test]
fn double_escape_yields_escape_then_waits_for_second() {
    let mut decoder = InputDecoder::new();
    let out = decoder.feed(b"\x1b\x1b");
    assert_eq!(out.events, vec![key(KeyCode::Escape)]);
    assert!(out.arm_esc_timer);
    assert_eq!(decoder.on_esc_timeout().events, vec![key(KeyCode::Escape)]);
}

#[test]
fn timeout_without_pending_escape_is_a_no_op() {
    let mut decoder = InputDecoder::new();
    assert_eq!(decoder.on_esc_timeout(), DecodeOutput::default());
    decoder.feed(b"\xe2\x82");
    assert!(
        decoder.on_esc_timeout().events.is_empty(),
        "partial UTF-8 is not flushed"
    );
    assert_eq!(decoder.feed(b"\xac").events, vec![ch('€')]);
}

// ---------------------------------------------------------------------------
// Bracketed paste
// ---------------------------------------------------------------------------

#[test]
fn paste_with_newlines_cr_and_escape_never_yields_enter() {
    let payloads: [&[u8]; 4] = [
        b"line1\nline2\r\nline3\rline4\r",
        b"\r\r\n\n\x1b\r\x1b[13u\x1bOM\x1b\r",
        b"\x1b[200~nested\x1b[20\x1b[201",
        b"\x03\x04\x1a\x0d",
    ];
    for payload in payloads {
        let mut bytes = b"\x1b[200~".to_vec();
        bytes.extend_from_slice(payload);
        bytes.extend_from_slice(b"\x1b[201~");
        for chunk_size in 1..=bytes.len() {
            let events = decode_chunks(bytes.chunks(chunk_size), false);
            assert_eq!(events.len(), 1, "payload {payload:?} chunk {chunk_size}");
            let InputEvent::Paste(text) = &events[0] else {
                panic!("expected paste, got {events:?}");
            };
            assert!(!text.contains('\r'), "CR survived normalization: {text:?}");
        }
    }
}

#[test]
fn random_paste_payloads_only_ever_emit_a_single_paste() {
    let mut rng = Rng(0xbeef);
    for _ in 0..500 {
        let len = rng.below(64);
        let mut payload: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
        // Remove accidental end markers so the payload stays inside the paste.
        while let Some(pos) = payload.windows(6).position(|w| w == b"\x1b[201~") {
            payload.remove(pos);
        }
        let mut bytes = b"\x1b[200~".to_vec();
        bytes.extend_from_slice(&payload);
        bytes.extend_from_slice(b"\x1b[201~");
        let mut decoder = InputDecoder::new();
        let mut events = Vec::new();
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            let (head, tail) = rest.split_at(rng.below(rest.len()) + 1);
            events.extend(decoder.feed(head).events);
            rest = tail;
        }
        assert!(!decoder.in_paste());
        assert!(
            events
                .iter()
                .all(|event| matches!(event, InputEvent::Paste(_))),
            "payload {payload:?} produced {events:?}"
        );
        assert!(events.len() <= 1);
    }
}

#[test]
fn paste_does_not_arm_escape_timer() {
    let mut decoder = InputDecoder::new();
    let out = decoder.feed(b"\x1b[200~abc\x1b");
    assert_eq!(out.events, Vec::new());
    assert!(!out.arm_esc_timer);
    assert!(decoder.in_paste());
    assert_eq!(decoder.on_esc_timeout().events, Vec::new());
    assert_eq!(decoder.feed(b"[201~").events, vec![paste("abc")]);
}

#[test]
fn oversized_paste_is_capped_and_still_terminates() {
    let mut decoder = InputDecoder::new();
    // One leading ASCII byte makes the cap fall inside a two-byte character.
    decoder.feed(b"\x1b[200~x");
    let chunk = "é".repeat(4096);
    let mut total = 0;
    while total <= MAX_PASTE_BYTES * 2 {
        decoder.feed(chunk.as_bytes());
        total += chunk.len();
        assert!(decoder.buffered_len() <= MAX_PASTE_BYTES);
    }
    let out = decoder.feed(b"\x1b[201~done");
    let InputEvent::Paste(text) = &out.events[0] else {
        panic!("expected paste, got {:?}", out.events);
    };
    assert!(text.len() <= MAX_PASTE_BYTES);
    assert!(text.len() >= MAX_PASTE_BYTES - 4);
    assert!(
        !text.contains('\u{fffd}'),
        "truncated tail must not leave replacement chars"
    );
    assert_eq!(&out.events[1..], &[ch('d'), ch('o'), ch('n'), ch('e')]);
    assert_eq!(decoder.buffered_len(), 0);
}

#[test]
fn empty_paste_emits_nothing() {
    assert_eq!(decode(b"\x1b[200~\x1b[201~"), Vec::new());
}

// ---------------------------------------------------------------------------
// DSR cursor position report gating
// ---------------------------------------------------------------------------

#[test]
fn cursor_report_is_accepted_once_when_expected() {
    let mut decoder = InputDecoder::new();
    decoder.set_expecting_cursor_report(true);
    let out = decoder.feed(b"\x1b[1;1R");
    assert_eq!(
        out.events,
        vec![InputEvent::CursorPosition(CursorPos { row: 0, col: 0 })]
    );
    assert!(
        !decoder.expecting_cursor_report(),
        "receipt resets the flag"
    );
    // A second, stale reply is not accepted.
    let out = decoder.feed(b"\x1b[5;7R");
    assert_eq!(out.events, vec![InputEvent::Raw(b"\x1b[5;7R".to_vec())]);
}

#[test]
fn unexpected_cursor_report_never_becomes_a_key() {
    for bytes in [&b"\x1b[1;5R"[..], b"\x1b[24;80R", b"\x1b[1;2R"] {
        let events = decode(bytes);
        assert_eq!(events, vec![InputEvent::Raw(bytes.to_vec())]);
    }
}

#[test]
fn cursor_report_split_across_reads_is_decoded() {
    let events = decode_chunks([&b"\x1b[3"[..], b"0;1", b"20R"], true);
    assert_eq!(
        events,
        vec![InputEvent::CursorPosition(CursorPos { row: 29, col: 119 })]
    );
}

#[test]
fn cursor_report_coordinates_clamp_to_u16() {
    let events = decode_chunks([&b"\x1b[0;99999999R"[..]], true);
    assert_eq!(
        events,
        vec![InputEvent::CursorPosition(CursorPos {
            row: 0,
            col: u16::MAX
        })]
    );
}

#[test]
fn expectation_survives_unrelated_input() {
    let mut decoder = InputDecoder::new();
    decoder.set_expecting_cursor_report(true);
    decoder.feed(b"abc\x1b[A");
    assert!(decoder.expecting_cursor_report());
}

// ---------------------------------------------------------------------------
// Kitty keyboard protocol
// ---------------------------------------------------------------------------

#[test]
fn kitty_modifiers_and_events_decode_cleanly() {
    assert_eq!(decode(b"\x1b[99;5u"), vec![ctrl('c')]);
    assert_eq!(
        decode(b"\x1b[27;1u"),
        vec![key(KeyCode::Escape)],
        "Kitty disambiguated Escape needs no timer"
    );
    assert_eq!(
        decode(b"\x1b[127;3u"),
        vec![with_mods(KeyCode::Backspace, false, true, false)]
    );
    assert_eq!(
        decode(b"\x1b[97;7u"),
        vec![with_mods(KeyCode::Char('a'), true, true, false)]
    );
    assert_eq!(
        decode(b"\x1b[97;1:2u"),
        vec![ch('a')],
        "repeat counts as press"
    );
    assert!(decode(b"\x1b[97;1:3u").is_empty(), "release is dropped");
    assert!(
        decode(b"\x1b[1;5:3A").is_empty(),
        "legacy-form release is dropped"
    );
    assert_eq!(
        decode(b"\x1b[97;65u"),
        vec![ch('a')],
        "caps lock bit ignored"
    );
    assert_eq!(decode(b"\x1b[233u"), vec![ch('é')]);
    assert_eq!(
        decode(b"\x1b[57417;5u"),
        vec![with_mods(KeyCode::Left, true, false, false)]
    );
}

#[test]
fn kitty_unrepresentable_keys_surface_as_raw() {
    for bytes in [
        &b"\x1b[97;9u"[..], // super
        b"\x1b[57376u",     // F13
        b"\x1b[57358u",     // caps lock key
        b"\x1b[0u",
    ] {
        assert_eq!(
            decode(bytes),
            vec![InputEvent::Raw(bytes.to_vec())],
            "{bytes:?}"
        );
    }
    assert_eq!(decode(b"\x1bu"), vec![alt('u')]);
}

// ---------------------------------------------------------------------------
// Robustness
// ---------------------------------------------------------------------------

#[test]
fn overlong_csi_is_emitted_raw_and_remainder_discarded() {
    let mut bytes = b"\x1b[".to_vec();
    bytes.extend(std::iter::repeat_n(b'1', MAX_SEQUENCE_BYTES * 4));
    bytes.extend_from_slice(b"~q");
    for chunk_size in [1, 7, bytes.len()] {
        let mut decoder = InputDecoder::new();
        let mut events = Vec::new();
        for chunk in bytes.chunks(chunk_size) {
            events.extend(decoder.feed(chunk).events);
            assert!(decoder.buffered_len() <= MAX_SEQUENCE_BYTES);
        }
        assert_eq!(events.len(), 2, "{events:?}");
        assert!(matches!(&events[0], InputEvent::Raw(raw) if raw.len() == MAX_SEQUENCE_BYTES));
        assert_eq!(events[1], ch('q'));
    }
}

#[test]
fn numeric_overflow_in_params_is_raw() {
    let bytes = b"\x1b[99999999999999999999A";
    assert_eq!(decode(bytes), vec![InputEvent::Raw(bytes.to_vec())]);
}

/// Produces a byte stream biased towards escape-sequence fragments so the
/// fuzz run exercises CSI, SS3, Kitty, DSR, and paste paths heavily.
fn fuzz_stream(rng: &mut Rng, len: usize) -> Vec<u8> {
    const FRAGMENTS: &[&[u8]] = &[
        b"\x1b",
        b"\x1b[",
        b"\x1bO",
        b"[",
        b";",
        b":",
        b"~",
        b"u",
        b"R",
        b"A",
        b"Z",
        b"I",
        b"\x1b[200~",
        b"\x1b[201~",
        b"\x1b[12;40R",
        b"\x1b[97;5u",
        b"\r",
        b"\n",
        b"\x7f",
        b"200",
        b"201",
        b"1",
        b"5",
        b"?",
        b"<",
        "é".as_bytes(),
        b"\xe2\x82",
        b"\xf0\x9f",
        b"\xff",
    ];
    let mut bytes = Vec::with_capacity(len);
    while bytes.len() < len {
        if rng.below(3) == 0 {
            bytes.push(rng.byte());
        } else {
            let fragment = FRAGMENTS.get(rng.below(FRAGMENTS.len())).copied();
            bytes.extend_from_slice(fragment.unwrap_or_default());
        }
    }
    bytes
}

#[test]
fn seeded_fuzz_never_panics_and_keeps_buffers_bounded() {
    let mut rng = Rng(0x00de_c0de);
    let stream = fuzz_stream(&mut rng, 250_000);
    let mut decoder = InputDecoder::new();
    let mut rest = stream.as_slice();
    let mut events = 0usize;
    while !rest.is_empty() {
        let (chunk, tail) = rest.split_at(rng.below(rest.len().min(32)) + 1);
        rest = tail;
        if rng.below(16) == 0 {
            decoder.set_expecting_cursor_report(rng.below(2) == 0);
        }
        let out = decoder.feed(chunk);
        assert!(!(out.arm_esc_timer && out.cancel_esc_timer));
        events += out.events.len();
        if out.arm_esc_timer && rng.below(4) == 0 {
            let flushed = decoder.on_esc_timeout();
            assert!(!flushed.arm_esc_timer && !flushed.cancel_esc_timer);
            events += flushed.events.len();
        }
        assert!(decoder.buffered_len() <= MAX_PASTE_BYTES + MAX_SEQUENCE_BYTES);
    }
    assert!(events > 0);
}

#[test]
fn seeded_fuzz_is_split_invariant_without_timeouts() {
    let mut rng = Rng(0x0005_1ce5);
    for _ in 0..50 {
        let stream = fuzz_stream(&mut rng, 2_000);
        let whole = decode(&stream);
        let mut decoder = InputDecoder::new();
        let mut chunked = Vec::new();
        let mut rest = stream.as_slice();
        while !rest.is_empty() {
            let (chunk, tail) = rest.split_at(rng.below(rest.len().min(17)) + 1);
            chunked.extend(decoder.feed(chunk).events);
            rest = tail;
        }
        assert_eq!(chunked, whole);
    }
}

#[test]
fn uniform_random_bytes_never_panic() {
    let mut rng = Rng(42);
    let mut decoder = InputDecoder::new();
    for _ in 0..200_000 {
        let byte = [rng.byte()];
        decoder.feed(&byte);
        if rng.below(64) == 0 {
            decoder.on_esc_timeout();
        }
        assert!(decoder.buffered_len() <= MAX_PASTE_BYTES + MAX_SEQUENCE_BYTES);
    }
}

/// Decodes `bytes` through repeated `feed_step` calls, recording consumption.
fn decode_stepwise(bytes: &[u8], expecting_report: bool) -> (Vec<InputEvent>, Vec<usize>) {
    let mut decoder = InputDecoder::new();
    decoder.set_expecting_cursor_report(expecting_report);
    let mut events = Vec::new();
    let mut used = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (out, n) = decoder.feed_step(rest);
        assert!(n >= 1 && n <= rest.len());
        assert!(
            out.events.len() <= 2,
            "one step emits at most one event burst"
        );
        events.extend(out.events);
        used.push(n);
        rest = rest.get(n..).unwrap_or_default();
    }
    (events, used)
}

#[test]
fn feed_step_matches_feed_for_every_fixture() {
    for (bytes, expecting_report, expected) in fixtures() {
        let (events, used) = decode_stepwise(bytes, expecting_report);
        assert_eq!(
            events,
            decode_chunks([bytes], expecting_report),
            "{bytes:?}"
        );
        assert_eq!(events, expected, "{bytes:?}");
        assert_eq!(used.iter().sum::<usize>(), bytes.len());
    }
}

#[test]
fn feed_step_stops_right_after_each_event() {
    let mut decoder = InputDecoder::new();
    let input = b"a\r\x1b[Aanswer\r";
    let (out, used) = decoder.feed_step(input);
    assert_eq!(used, 1);
    assert_eq!(
        out.events,
        [InputEvent::Key(Key::plain(KeyCode::Char('a')))]
    );
    let (out, used) = decoder.feed_step(&input[1..]);
    assert_eq!(used, 1);
    assert_eq!(out.events, [InputEvent::Key(Key::plain(KeyCode::Enter))]);
    let (out, used) = decoder.feed_step(&input[2..]);
    assert_eq!(used, 3);
    assert_eq!(out.events, [InputEvent::Key(Key::plain(KeyCode::Up))]);
    assert_eq!(decoder.feed_step(&[]), (DecodeOutput::default(), 0));
    // A trailing lone ESC consumes the rest and arms the timer.
    let (out, used) = decoder.feed_step(b"\x1b");
    assert_eq!(used, 1);
    assert_eq!(out.events, []);
    assert!(out.arm_esc_timer);
}
