//! Acceptance tests for the streaming PTY scanner and prompt text filter.

use zdeck_core::term::{MAX_MARKER_FRAME, PromptTextFilter, PtyScanner};
use zdeck_core::{Marker, Micros, PtyItem, Seq, TerminalModes};

const NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8";

fn frame(payload: &str, st: bool) -> Vec<u8> {
    let terminator: &[u8] = if st { b"\x1b\\" } else { b"\x07" };
    let mut bytes = format!("\x1b]7734;{payload}").into_bytes();
    bytes.extend_from_slice(terminator);
    bytes
}

fn marker(rest: &str, st: bool) -> Vec<u8> {
    frame(&format!("{NONCE};{rest}"), st)
}

/// Merges adjacent `Bytes` items so differently chunked runs compare equal.
fn normalize(items: Vec<PtyItem>) -> Vec<PtyItem> {
    let mut out: Vec<PtyItem> = Vec::new();
    for item in items {
        match (out.last_mut(), item) {
            (Some(PtyItem::Bytes(prev)), PtyItem::Bytes(bytes)) => prev.extend(bytes),
            (_, item) => out.push(item),
        }
    }
    out
}

fn scan_chunks<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> (Vec<PtyItem>, TerminalModes) {
    let mut scanner = PtyScanner::new(NONCE);
    let mut items = Vec::new();
    for chunk in chunks {
        items.extend(scanner.feed(chunk));
    }
    items.extend(scanner.finish());
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, PtyItem::Bytes(bytes) if bytes.is_empty())),
        "scanner emitted an empty Bytes item"
    );
    (normalize(items), scanner.modes())
}

fn scan(input: &[u8]) -> Vec<PtyItem> {
    scan_chunks([input]).0
}

fn passthrough(items: &[PtyItem]) -> Vec<u8> {
    items
        .iter()
        .filter_map(|item| match item {
            PtyItem::Bytes(bytes) => Some(bytes.as_slice()),
            _ => None,
        })
        .flatten()
        .copied()
        .collect()
}

fn markers(items: &[PtyItem]) -> Vec<Marker> {
    items
        .iter()
        .filter_map(|item| match item {
            PtyItem::Marker(marker) => Some(*marker),
            _ => None,
        })
        .collect()
}

/// Deterministic xorshift generator so split tests need no extra crates.
struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0)
            .unwrap_or_default()
            .checked_rem(bound)
            .unwrap_or_default()
    }
}

fn fixtures() -> Vec<Vec<u8>> {
    let mut oversized = format!("\x1b]7734;{NONCE};ready;").into_bytes();
    oversized.extend(std::iter::repeat_n(b'1', MAX_MARKER_FRAME));
    oversized.push(0x07);

    let mut session = Vec::new();
    session.extend(marker("end;0;0;1700000000.000001", false));
    session.extend(b"\x1b]133;A\x07\x1b]0;title\x1b\\% ");
    session.extend(marker("ready;1", true));
    session.extend(marker("accept", false));
    session.extend(b"vim\r\n");
    session.extend(marker("start;1;1700000001123456", true));
    session.extend(b"\x1b[?1049h\x1b[?1;2004h\x1b[?25l\x1b[3;20r\x1b[>1u\x1b(B\x1b[2J");
    session.extend(frame("deadbeef;accept", false));
    session.extend("ünïcödé 🎉".as_bytes());
    session.extend(b"\x1b[<u\x1b[r\x1b[?25h\x1b[?1049l\x1b7\x1b8");
    session.extend(marker("end;1;130;1700000002.5", false));
    session.extend(marker("cont", true));
    session.extend(b"tail\x1b");

    vec![
        session,
        oversized,
        b"\x1b]7734;\x1b]7734\x1b]77\x07\x1b]7734;x\x18after".to_vec(),
        b"\x1b\x1b\x1b]\x1b[\x1b[?\x1bP\x1b\\\x1b_x\x07y\x1b\\".to_vec(),
        frame(&format!("{NONCE};ready;1;extra"), true),
    ]
}

#[test]
fn byte_split_invariance() {
    for (index, fixture) in fixtures().iter().enumerate() {
        let (whole, whole_modes) = scan_chunks([fixture.as_slice()]);

        let (single, single_modes) = scan_chunks(fixture.chunks(1));
        assert_eq!(single, whole, "fixture {index}: one byte at a time");
        assert_eq!(single_modes, whole_modes);

        for split in 0..=fixture.len() {
            let (items, modes) = scan_chunks([&fixture[..split], &fixture[split..]]);
            assert_eq!(items, whole, "fixture {index}: split at {split}");
            assert_eq!(modes, whole_modes);
        }

        let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ u64::try_from(index).unwrap());
        for _ in 0..200 {
            let mut chunks = Vec::new();
            let mut rest = fixture.as_slice();
            while !rest.is_empty() {
                let (chunk, tail) = rest.split_at(1 + rng.below(rest.len().min(9)));
                chunks.push(chunk);
                rest = tail;
            }
            assert_eq!(
                scan_chunks(chunks).0,
                whole,
                "fixture {index}: random chunks"
            );
        }
    }
}

#[test]
fn session_fixture_strips_exactly_the_valid_markers() {
    let session = &fixtures()[0];
    let items = scan(session);
    assert_eq!(
        markers(&items),
        vec![
            Marker::End {
                seq: Seq(0),
                exit_code: 0,
                at_micros: Micros(1_700_000_000_000_001),
            },
            Marker::Ready { seq: Seq(1) },
            Marker::Accept,
            Marker::Start {
                seq: Seq(1),
                at_micros: Micros(1_700_000_001_123_456),
            },
            Marker::End {
                seq: Seq(1),
                exit_code: 130,
                at_micros: Micros(1_700_000_002_500_000),
            },
            Marker::Continuation,
        ]
    );

    let mut expected = session.clone();
    for rest in [
        ("end;0;0;1700000000.000001", false),
        ("ready;1", true),
        ("accept", false),
        ("start;1;1700000001123456", true),
        ("end;1;130;1700000002.5", false),
        ("cont", true),
    ] {
        let needle = marker(rest.0, rest.1);
        let at = expected
            .windows(needle.len())
            .position(|window| window == needle.as_slice())
            .unwrap();
        expected.drain(at..at + needle.len());
    }
    assert_eq!(passthrough(&items), expected);

    let alt: Vec<_> = items
        .iter()
        .filter(|item| matches!(item, PtyItem::AltScreenChanged(_)))
        .collect();
    assert_eq!(
        alt,
        vec![
            &PtyItem::AltScreenChanged(true),
            &PtyItem::AltScreenChanged(false)
        ]
    );
}

#[test]
fn spoofed_and_malformed_markers_pass_through_verbatim() {
    let wrong_nonce = frame("3f2a9c1e7b6d4058a1c2e3f4a5b6c7d9;end;1;0;1", false);
    let prefix_nonce = frame("3f2a9c1e;accept", true);
    let long_nonce = frame(&format!("{NONCE}0;accept"), true);
    let no_nonce = frame("accept", false);
    let bad_verb = marker("launch;1", false);
    let bad_seq = marker("ready;-1", false);
    let bad_epoch = marker("start;1;17e9", true);
    let other_number = b"\x1b]77345;x\x07\x1b]773;y\x07\x1b]7735;z\x07".to_vec();
    let control_in_payload = marker("ready;1\n", false);

    for input in [
        wrong_nonce,
        prefix_nonce,
        long_nonce,
        no_nonce,
        bad_verb,
        bad_seq,
        bad_epoch,
        other_number,
        control_in_payload,
    ] {
        let (items, modes) = scan_chunks([input.as_slice()]);
        assert_eq!(items, vec![PtyItem::Bytes(input.clone())], "{input:?}");
        assert_eq!(modes, TerminalModes::default());
    }
}

#[test]
fn empty_nonce_never_authenticates() {
    let mut scanner = PtyScanner::new("");
    let input = b"\x1b]7734;;accept\x07";
    assert_eq!(scanner.feed(input), vec![PtyItem::Bytes(input.to_vec())]);
}

#[test]
fn oversized_frame_passes_through() {
    let mut fits = format!("{NONCE};end;1;0;").into_bytes();
    let target = MAX_MARKER_FRAME - "\x1b]7734;".len() - 1;
    fits.resize(target, b'0');
    let fits = frame(std::str::from_utf8(&fits).unwrap(), false);
    assert_eq!(fits.len(), MAX_MARKER_FRAME);
    assert!(matches!(scan(&fits).as_slice(), [PtyItem::Marker(_)]));

    let mut over = format!("{NONCE};end;1;0;").into_bytes();
    over.resize(target + 1, b'0');
    let over = frame(std::str::from_utf8(&over).unwrap(), false);
    assert_eq!(scan(&over), vec![PtyItem::Bytes(over.clone())]);

    // Bytes after an overflow still pass through, and parsing recovers.
    let mut input = fixtures()[1].clone();
    input.extend(marker("accept", false));
    let items = scan(&input);
    assert_eq!(markers(&items), vec![Marker::Accept]);
    assert_eq!(passthrough(&items), fixtures()[1]);
}

#[test]
fn nested_public_osc133_passes_through() {
    let nested = b"\x1b]133;A\x07$ \x1b]133;B\x1b\\echo\x1b]133;C\x07\x1b]133;D;0\x07";
    let mut input = marker("start;4;5", false);
    input.extend_from_slice(nested);
    input.extend(marker("end;4;0;6", true));
    let items = scan(&input);
    assert_eq!(
        items,
        vec![
            PtyItem::Marker(Marker::Start {
                seq: Seq(4),
                at_micros: Micros(5),
            }),
            PtyItem::Bytes(nested.to_vec()),
            PtyItem::Marker(Marker::End {
                seq: Seq(4),
                exit_code: 0,
                at_micros: Micros(6),
            }),
        ]
    );
}

#[test]
fn nested_zdeck_with_its_own_nonce_is_not_trusted() {
    let mut scanner = PtyScanner::new(NONCE);
    let inner = frame("00000000000000000000000000000000;end;9;0;1", false);
    assert_eq!(scanner.feed(&inner), vec![PtyItem::Bytes(inner.clone())]);
}

#[test]
fn incomplete_marker_is_flushed_at_eof() {
    let mut scanner = PtyScanner::new(NONCE);
    let partial = format!("ok\x1b]7734;{NONCE};ready;").into_bytes();
    assert_eq!(scanner.feed(&partial), vec![PtyItem::Bytes(b"ok".to_vec())]);
    let rest = scanner.finish();
    assert_eq!(rest, vec![PtyItem::Bytes(partial[2..].to_vec())]);
    assert_eq!(scanner.finish(), Vec::new());
    // The scanner is reusable after EOF.
    assert_eq!(
        scanner.feed(&marker("accept", true)),
        vec![PtyItem::Marker(Marker::Accept)]
    );
}

#[test]
fn alt_screen_enter_and_exit() {
    let mut scanner = PtyScanner::new(NONCE);
    assert_eq!(
        scanner.feed(b"\x1b[?10"),
        vec![PtyItem::Bytes(b"\x1b[?10".to_vec())]
    );
    assert_eq!(
        scanner.feed(b"49hfull screen"),
        vec![
            PtyItem::Bytes(b"49h".to_vec()),
            PtyItem::AltScreenChanged(true),
            PtyItem::Bytes(b"full screen".to_vec()),
        ]
    );
    assert!(scanner.modes().alt_screen);
    assert_eq!(
        scanner.feed(b"\x1b[?1049h"),
        vec![PtyItem::Bytes(b"\x1b[?1049h".to_vec())]
    );
    assert_eq!(
        scanner.feed(b"\x1b[?1049l"),
        vec![
            PtyItem::Bytes(b"\x1b[?1049l".to_vec()),
            PtyItem::AltScreenChanged(false),
        ]
    );
    assert!(
        scanner.reset_leaked_modes().is_empty(),
        "clean exit leaks nothing"
    );
}

#[test]
fn leaked_modes_get_targeted_resets() {
    let mut scanner = PtyScanner::new(NONCE);
    scanner.feed(b"\x1b[?47h\x1b[?1;1003;1006;1004h\x1b[?25l\x1b[2;30r\x1b[>5u");
    let modes = scanner.modes();
    assert!(modes.alt_screen && modes.app_cursor_keys && modes.mouse_tracking);
    assert!(modes.focus_events && modes.cursor_hidden && modes.scroll_region_set);
    assert!(modes.kitty_keyboard && !modes.bracketed_paste);

    assert_eq!(
        scanner.reset_leaked_modes(),
        b"\x1b[<1u\x1b[?47l\x1b7\x1b[r\x1b8\x1b[?1006l\x1b[?1003l\x1b[?1l\x1b[?1004l\x1b[?25h"
            .to_vec()
    );
    assert_eq!(scanner.modes(), TerminalModes::default());
    assert_eq!(scanner.reset_leaked_modes(), Vec::<u8>::new());
}

#[test]
fn leaked_main_screen_modes_leave_normal_screen_alone() {
    let mut scanner = PtyScanner::new(NONCE);
    scanner.feed(b"\x1b[?2004h\x1b[>1u\x1b[>1u");
    let reset = scanner.reset_leaked_modes();
    assert_eq!(reset, b"\x1b[?2004l\x1b[<2u".to_vec());
    assert!(
        !reset.windows(3).any(|window| window == b"104"),
        "no alt-screen exit"
    );
}

#[test]
fn prompt_filter_separates_background_output_from_zle_noise() {
    // Zsh prints a job notice while ZLE has the prompt drawn, then redraws.
    let mut stream = Vec::new();
    stream.extend_from_slice(b"\x1b[?2004h\x1b]0;~\x07\r\x1b[0m\x1b[27m\x1b[24m\x1b[J% \x1b[K");
    stream.extend_from_slice(b"\r\x1b[J[1]  + 31337 done       sleep 5\r\n");
    // Headless ZLE redraws an empty prompt, so async output starts at column 0.
    stream.extend_from_slice(b"\x1b[?2004h\x1b]0;~\x07\r\x1b[J\x1b[K\x1b[1C\x1b[1D");
    stream.extend_from_slice(b"\x1b[38;5;196mwarning:\x1b[0m disk 91% full\n");
    stream.extend_from_slice(b"\r\x1b[J% partial");

    let expected = vec![
        String::from("[1]  + 31337 done       sleep 5"),
        String::from("warning: disk 91% full"),
    ];
    assert_eq!(PromptTextFilter::new().feed(&stream), expected);

    for split in 0..=stream.len() {
        let mut filter = PromptTextFilter::new();
        let (head, tail) = stream.split_at(split);
        let mut lines = filter.feed(head);
        lines.extend(filter.feed(tail));
        assert_eq!(lines, expected, "split at {split}");
    }
}

#[test]
fn echoed_marker_is_authenticated_and_parsed() {
    let mut input = b"ls".to_vec();
    input.extend(marker("echoed", false));
    input.extend_from_slice(b"\r\n");
    assert_eq!(
        scan(&input),
        [
            PtyItem::Bytes(b"ls".to_vec()),
            PtyItem::Marker(Marker::Echoed),
            PtyItem::Bytes(b"\r\n".to_vec()),
        ]
    );
    // Extra arguments are rejected and pass through verbatim.
    let bad = marker("echoed;1", true);
    assert_eq!(passthrough(&scan(&bad)), bad);
}
