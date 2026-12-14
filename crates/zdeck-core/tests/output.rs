//! Acceptance tests for the `Alt-O` / `Ctrl-O` last-output token picker: bounded
//! capture, lazy ANSI-aware extraction, secret suppression, literal quoting, and
//! the `Deck` wiring that inserts tokens without ever submitting.

use zdeck_core::output::{
    APP_OUTPUT_HINT, CAPTURE_DISABLED_HINT, CaptureStatus, IN_QUOTES_HINT, MAX_TOKENS,
    NO_COMMAND_HINT, NO_TOKENS_HINT, OutputCapture, quote_literal_word, scan_output,
};
use zdeck_core::overlay::{OverlayAccept, OverlayState};
use zdeck_core::{
    Deck, DeckConfig, Effect, Event, Mode, OutputToken, OutputTokenKind, OverlayKind, Seq,
    ShellFrame, ShellMeta, ShellRequest, Size,
};

use std::fmt::Write as _;

const NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8";
const NO_TOKENS: [OutputToken; 0] = [];
const NO_STRINGS: [String; 0] = [];

fn values(bytes: &[u8]) -> Vec<String> {
    scan_output(bytes)
        .tokens
        .into_iter()
        .map(|token| token.value)
        .collect()
}

fn kinds(bytes: &[u8]) -> Vec<(OutputTokenKind, String)> {
    scan_output(bytes)
        .tokens
        .into_iter()
        .map(|token| (token.kind, token.value))
        .collect()
}

fn token(kind: OutputTokenKind, value: &str) -> OutputToken {
    OutputToken {
        kind,
        value: value.into(),
    }
}

// ---------------------------------------------------------------------------
// Rendering: ANSI, OSC 8, carriage return, erase-line, inline TUIs, bidi
// ---------------------------------------------------------------------------

#[test]
fn sgr_and_other_csi_sequences_are_stripped() {
    let out = b"\x1b[1;31merror\x1b[0m\x1b[?25l: \x1b[4msrc/main.rs:3:5\x1b[24m\r\n";
    assert_eq!(
        kinds(out),
        [(OutputTokenKind::Location, "src/main.rs:3:5".into())]
    );
}

#[test]
fn osc8_hyperlink_targets_are_ignored_and_visible_text_kept() {
    let out = b"\x1b]8;;https://evil.example/steal\x1b\\open ./docs/guide.md\x1b]8;;\x1b\\\n\
                \x1b]8;;file:///etc/shadow\x07label\x1b]8;;\x07\n\
                \x1b]0;window title /tmp/title\x07";
    assert_eq!(values(out), ["./docs/guide.md"]);
}

#[test]
fn carriage_return_and_erase_line_keep_only_the_final_text() {
    let out = b"fetching tmp/partial.txt 10%\r\x1b[Ksaved ./out/final.txt\r\n";
    assert_eq!(values(out), ["./out/final.txt"]);

    // `\r` without erase overwrites cell by cell, exactly like the terminal.
    assert_eq!(values(b"tmp/aaaa\rsrc/b\r\n"), ["src/baaa"]);

    // Erase to start blanks the cells before the cursor.
    assert_eq!(values(b"junk/x ./kept/y\x1b[7D\x1b[1K\n"), ["kept/y"]);
}

#[test]
fn cursor_up_or_absolute_positioning_marks_an_inline_app() {
    for out in [
        &b"> que\r\n  src/a.rs\r\n  src/b.rs\x1b[2A\x1b[J"[..],
        b"\x1b[H\x1b[2Jsrc/a.rs\r\n",
        b"src/a.rs\x1b[5;1f",
        b"src/a.rs\r\n\x1bM",
    ] {
        let extraction = scan_output(out);
        assert_eq!(extraction.status, CaptureStatus::InlineApp, "{out:?}");
        assert_eq!(extraction.tokens, NO_TOKENS);
        assert_eq!(extraction.empty_hint(), Some(APP_OUTPUT_HINT));
    }
}

#[test]
fn bidi_overrides_and_zero_width_characters_are_stripped() {
    let out = "see ./a\u{202E}gpj.exe and ./b\u{200B}c.txt\u{2066} now\n";
    assert_eq!(values(out.as_bytes()), ["./agpj.exe", "./bc.txt"]);
}

#[test]
fn control_characters_never_reach_tokens() {
    let out = b"./a\x00b/c\x07 ./d\x7f/e\x08f\n";
    for token in scan_output(out).tokens {
        assert!(!token.value.chars().any(char::is_control), "{token:?}");
    }
}

// ---------------------------------------------------------------------------
// Token kinds, trimming, dedup, cap
// ---------------------------------------------------------------------------

#[test]
fn extracts_all_six_token_kinds_in_source_order() {
    let out = b"Cloning into 'repo' from https://github.com/acme/repo.git ...\r\n\
        commit 3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8e9f0a1b2\r\n\
        request-id: 123e4567-e89b-12d3-a456-426614174000\r\n\
        listening on 192.168.1.20:8080 and [::1]:8080\r\n\
        error at crates/zdeck-core/src/lib.rs:42:7: oops\r\n\
        wrote ~/notes/today.md\r\n";
    assert_eq!(
        kinds(out),
        [
            (
                OutputTokenKind::Url,
                "https://github.com/acme/repo.git".into()
            ),
            (
                OutputTokenKind::HexId,
                "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8e9f0a1b2".into()
            ),
            (
                OutputTokenKind::Uuid,
                "123e4567-e89b-12d3-a456-426614174000".into()
            ),
            (OutputTokenKind::Ip, "192.168.1.20".into()),
            (OutputTokenKind::Ip, "::1".into()),
            (
                OutputTokenKind::Location,
                "crates/zdeck-core/src/lib.rs:42:7".into()
            ),
            (OutputTokenKind::Path, "~/notes/today.md".into()),
        ]
    );
}

#[test]
fn url_schemes_and_balanced_parentheses() {
    let out = b"ssh://git@host/r git://host/r file:///tmp/x \
        (see https://en.wikipedia.org/wiki/Foo_(bar)). <http://a.dev/x?q=1&r=2>\n";
    assert_eq!(
        values(out),
        [
            "ssh://git@host/r",
            "git://host/r",
            "file:///tmp/x",
            "https://en.wikipedia.org/wiki/Foo_(bar)",
            "http://a.dev/x?q=1&r=2",
        ]
    );
}

#[test]
fn locations_accept_grep_style_suffixes_and_reject_bare_words() {
    assert_eq!(
        kinds(b"src/main.rs:42:fn main() {}\nmain.rs:7\nREADME.md:3:1:\n"),
        [
            (OutputTokenKind::Location, "src/main.rs:42".into()),
            (OutputTokenKind::Location, "main.rs:7".into()),
            (OutputTokenKind::Location, "README.md:3:1".into()),
        ]
    );
    assert_eq!(values(b"localhost:3000 12:34:56 note:12\n"), NO_STRINGS);
}

#[test]
fn paths_strip_trailing_punctuation_and_flag_prefixes() {
    assert_eq!(
        values(b"modified: ./a/b.rs, ../c/d; \"e/f\" (g/h) [i/j] --out=/tmp/k.\n"),
        ["./a/b.rs", "../c/d", "e/f", "g/h", "i/j", "/tmp/k"]
    );
    // Fractions and dates are not paths.
    assert_eq!(values(b"1/2 2024/01/02\n"), NO_STRINGS);
}

#[test]
fn ip_addresses_v4_v6_and_cidr() {
    assert_eq!(
        kinds(b"10.0.0.0/8 fe80::1ff:fe23:4567:890a ::ffff:192.0.2.1 300.1.1.1 1.2.3\n"),
        [
            (OutputTokenKind::Ip, "10.0.0.0/8".into()),
            (OutputTokenKind::Ip, "fe80::1ff:fe23:4567:890a".into()),
            (OutputTokenKind::Ip, "::ffff:192.0.2.1".into()),
        ]
    );
}

#[test]
fn hex_ids_cover_short_shas_and_container_ids_but_not_numbers_or_words() {
    assert_eq!(
        kinds(b"a1b2c3d 4f9c2e8b1a7d deadbeefcafe 1234567890123 abcdef 3f2a9c1\n"),
        [
            (OutputTokenKind::HexId, "a1b2c3d".into()),
            (OutputTokenKind::HexId, "4f9c2e8b1a7d".into()),
            (OutputTokenKind::HexId, "deadbeefcafe".into()),
            (OutputTokenKind::HexId, "3f2a9c1".into()),
        ]
    );
}

#[test]
fn tokens_are_deduplicated_keeping_first_occurrence() {
    assert_eq!(values(b"./a ./b ./a\n./b ./c\n"), ["./a", "./b", "./c"]);
}

#[test]
fn token_count_is_capped() {
    let mut out = String::new();
    for index in 0..600 {
        writeln!(out, "dir/file{index}").unwrap();
    }
    let extraction = scan_output(out.as_bytes());
    assert_eq!(extraction.tokens.len(), MAX_TOKENS);
    assert!(extraction.token_limit_reached);
    assert_eq!(extraction.tokens[0].value, "dir/file0");
}

// ---------------------------------------------------------------------------
// Secret suppression
// ---------------------------------------------------------------------------

#[test]
fn secret_shaped_tokens_are_never_offered() {
    let out = b"key AKIAIOSFODNN7EXAMPLE ./keep/a\n\
        token ghp_1234567890abcdefghijABCDEFGHIJ123456\n\
        token gho_1234567890abcdefghijABCDEFGHIJ123456 ./keep/b\n\
        pat github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyz\n\
        openai sk-proj-abcdefghijklmnopqrstuvwxyz0123456789\n\
        jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.dGVzdHNpZw\n\
        url https://x-access-token:ghs_abcdefghijklmnopqrstuvwxyz0123@github.com/o/r\n\
        env AWS_KEY=AKIAIOSFODNN7EXAMPLE\n";
    assert_eq!(values(out), ["./keep/a", "./keep/b"]);
}

#[test]
fn pem_blocks_are_skipped_entirely() {
    let out = b"./before/x\n-----BEGIN OPENSSH PRIVATE KEY-----\n\
        b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQ/AAAAAAAABAAABlwAAAAdzc2gtcn\n\
        -----END OPENSSH PRIVATE KEY-----\n./after/y\n";
    assert_eq!(values(out), ["./before/x", "./after/y"]);
}

#[test]
fn similar_but_harmless_words_survive_secret_filtering() {
    assert_eq!(
        values(b"./task-runner/sk-short ./ghp_x/y\n"),
        ["./task-runner/sk-short", "./ghp_x/y"]
    );
}

// ---------------------------------------------------------------------------
// Ring buffer and suppression
// ---------------------------------------------------------------------------

#[test]
fn ring_buffer_keeps_the_tail_and_marks_truncation() {
    let mut capture = OutputCapture::new(16);
    capture.begin_command();
    capture.push_bytes(b"0123456789");
    assert!(!capture.is_truncated());
    capture.push_bytes(b"abcdefghij");
    assert_eq!(capture.len(), 16);
    assert!(capture.is_truncated());

    capture.begin_command();
    assert_eq!(capture.len(), 0);
    assert!(!capture.is_truncated());
    capture.push_bytes(b"xxxxxxxxxxxxxxxx ./tail/a.txt\n");
    assert_eq!(capture.len(), 16);
    capture.finish_command();
    let extraction = capture.extract_tokens();
    assert!(extraction.capture_truncated);
    assert_eq!(extraction.tokens[0].value, "./tail/a.txt");
}

#[test]
fn capture_ignores_bytes_outside_an_active_command() {
    let mut capture = OutputCapture::new(64);
    capture.push_bytes(b"./before/start\n");
    assert_eq!(capture.len(), 0);
    assert_eq!(capture.extract_tokens().empty_hint(), Some(NO_COMMAND_HINT));

    capture.begin_command();
    capture.push_bytes(b"./during/run\n");
    capture.finish_command();
    capture.push_bytes(b"./after/end\n");
    let tokens = capture.extract_tokens().tokens;
    assert_eq!(tokens, [token(OutputTokenKind::Path, "./during/run")]);
}

#[test]
fn suppress_discards_and_blocks_the_rest_of_the_command() {
    let mut capture = OutputCapture::new(64);
    capture.begin_command();
    capture.push_bytes(b"./before/alt\n");
    capture.suppress();
    capture.push_bytes(b"./after/alt\n");
    capture.finish_command();
    assert_eq!(capture.len(), 0);
    let extraction = capture.extract_tokens();
    assert_eq!(extraction.status, CaptureStatus::AltScreen);
    assert_eq!(extraction.empty_hint(), Some(APP_OUTPUT_HINT));

    // The next command captures normally again.
    capture.begin_command();
    capture.push_bytes(b"./next/cmd\n");
    capture.finish_command();
    assert_eq!(capture.extract_tokens().tokens.len(), 1);
}

#[test]
fn empty_output_explains_itself() {
    let mut capture = OutputCapture::new(64);
    capture.begin_command();
    capture.push_bytes(b"all good\n");
    capture.finish_command();
    assert_eq!(capture.extract_tokens().empty_hint(), Some(NO_TOKENS_HINT));
}

// ---------------------------------------------------------------------------
// Literal-word quoting
// ---------------------------------------------------------------------------

#[test]
fn literal_quoting_never_rewrites_the_word() {
    let cases = [
        ("https://example.com/a/b", "https://example.com/a/b"),
        ("https://x.dev/?q=1&r=2", "'https://x.dev/?q=1&r=2'"),
        ("-rf", "-rf"),
        ("--force", "--force"),
        ("~/notes", "'~/notes'"),
        ("~", "'~'"),
        ("my file.txt", "'my file.txt'"),
        ("it's", "'it'\\''s'"),
        ("$HOME/x", "'$HOME/x'"),
        ("a*b", "'a*b'"),
        ("=ls", "'=ls'"),
        ("3f2a9c1e7b6d", "3f2a9c1e7b6d"),
        ("src/main.rs:42:7", "src/main.rs:42:7"),
        ("::1", "::1"),
    ];
    for (raw, expected) in cases {
        assert_eq!(quote_literal_word(raw).as_deref(), Some(expected), "{raw}");
    }
}

#[test]
fn literal_quoting_rejects_control_and_invisible_characters() {
    for raw in [
        "",
        "a\0b",
        "a\nb",
        "a\rb",
        "a\x1b[31m",
        "a\u{202E}b",
        "a\u{200B}b",
    ] {
        assert_eq!(quote_literal_word(raw), None, "{raw:?}");
    }
}

// ---------------------------------------------------------------------------
// Overlay state
// ---------------------------------------------------------------------------

#[test]
fn overlay_multi_select_inserts_in_source_order() {
    let tokens = vec![
        token(OutputTokenKind::Path, "./a"),
        token(OutputTokenKind::Url, "https://b.dev/x?y=1"),
        token(OutputTokenKind::HexId, "c0ffee1"),
    ];
    let mut overlay = OverlayState::output(tokens, false, None);
    overlay.select_next(10);
    overlay.select_next(10);
    assert!(overlay.toggle_mark(10)); // c0ffee1
    overlay.select_prev(10);
    overlay.select_prev(10);
    assert!(overlay.toggle_mark(10)); // ./a
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::InsertAtCursor("./a c0ffee1".into()))
    );

    let view = overlay.to_view(10);
    assert_eq!(view.marked_count, 2);
    let labels: Vec<_> = view.rows.iter().map(|row| row.meta.label.clone()).collect();
    assert_eq!(
        labels,
        [Some("path".into()), Some("url".into()), Some("hex".into())]
    );
}

#[test]
fn overlay_filters_by_query_and_quotes_the_highlighted_token() {
    let tokens = vec![
        token(OutputTokenKind::Path, "./a"),
        token(OutputTokenKind::Url, "https://b.dev/x?y=1"),
    ];
    let mut overlay = OverlayState::output(tokens, false, None);
    overlay.insert_str("b.dev");
    assert_eq!(overlay.visible_count(), 1);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::InsertAtCursor(
            "'https://b.dev/x?y=1'".into()
        ))
    );
}

#[test]
fn empty_overlay_accepts_nothing_and_shows_its_hint() {
    let overlay = OverlayState::output(Vec::new(), false, Some(APP_OUTPUT_HINT.into()));
    assert_eq!(overlay.accept(), None);
    assert_eq!(
        overlay.to_view(5).empty_hint.as_deref(),
        Some(APP_OUTPUT_HINT)
    );
}

// ---------------------------------------------------------------------------
// Deck end to end
// ---------------------------------------------------------------------------

fn marker(body: &str) -> Vec<u8> {
    format!("\x1b]7734;{NONCE};{body}\x07").into_bytes()
}

struct H {
    deck: Deck,
    seq: u64,
}

impl H {
    fn new(config: DeckConfig) -> Self {
        let config = DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: false,
            ..config
        };
        let mut h = Self {
            deck: Deck::new(config, Size::new(80, 24)),
            seq: 0,
        };
        h.prompt_cycle();
        h
    }

    fn feed(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        effects
    }

    fn stdin(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Stdin(bytes.to_vec()))
    }

    fn pty(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Pty(bytes.to_vec()))
    }

    /// Drives `precmd` through the sync handshake back to the prompt.
    fn prompt_cycle(&mut self) {
        self.prompt_with_status(0);
    }

    fn prompt_with_status(&mut self, status: i32) {
        self.seq = self.seq.saturating_add(1);
        self.feed(Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(self.seq),
            cwd: "/home/me".into(),
            ..ShellMeta::default()
        })));
        self.pty(&marker(&format!("end;{};{status};1000.000000", self.seq)));
        self.pty(&marker(&format!("ready;{}", self.seq)));
        self.feed(Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }));
        self.stdin(b"\x1b[5;1R");
        assert_eq!(self.deck.mode(), Mode::Prompt);
    }

    /// Submits `line`, streams `chunks` as its output, and returns to the prompt.
    fn run(&mut self, line: &str, chunks: &[&[u8]]) {
        let mut typed = line.as_bytes().to_vec();
        typed.push(b'\r');
        self.stdin(&typed);
        assert_eq!(self.deck.mode(), Mode::Submitting);
        self.pty(&marker(&format!("start;{};1001.000000", self.seq)));
        assert_eq!(self.deck.mode(), Mode::Running);
        for chunk in chunks {
            self.pty(chunk);
        }
        self.prompt_cycle();
    }

    const fn overlay(&self) -> Option<&OverlayState> {
        self.deck.overlay()
    }

    fn overlay_values(&self) -> Vec<String> {
        self.overlay()
            .map(|overlay| {
                overlay
                    .output_tokens()
                    .iter()
                    .map(|token| token.value.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn submits(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::SendShell(ShellRequest::Submit { text }) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn running_end_alt_o_tab_enter_inserts_without_submitting() {
    let mut h = H::new(DeckConfig::default());
    h.run(
        "git log -1",
        &[
            b"commit 3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8e9f0a1b2\r\n",
            b"see https://example.com/pr/1 and ./src/main.rs\r\n",
        ],
    );
    h.stdin(b"git show ");
    h.stdin(b"\x1bo");
    assert_eq!(h.overlay().unwrap().kind(), OverlayKind::Output);
    assert_eq!(
        h.overlay_values(),
        [
            "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8e9f0a1b2",
            "https://example.com/pr/1",
            "./src/main.rs",
        ]
    );

    // Mark the third row, then the first: insertion keeps source order.
    h.stdin(b"\x1b[B\x1b[B");
    h.stdin(b"\t");
    h.stdin(b"\x1b[A\x1b[A");
    h.stdin(b"\t");
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), NO_STRINGS, "Enter must never submit: {fx:?}");
    assert!(h.deck.overlay().is_none());
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert_eq!(
        h.deck.editor_text(),
        "git show 3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8e9f0a1b2 ./src/main.rs "
    );

    // A second Enter, with the overlay closed, submits the edited line.
    let fx = h.stdin(b"\r");
    assert_eq!(
        submits(&fx),
        ["git show 3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8e9f0a1b2 ./src/main.rs "]
    );
}

#[test]
fn ctrl_o_opens_the_picker_and_esc_leaves_the_buffer_untouched() {
    let mut h = H::new(DeckConfig::default());
    h.run("ls", &[b"./a/one.txt\r\n"]);
    h.stdin(b"cat ");
    h.stdin(b"\x0f");
    assert_eq!(h.overlay().unwrap().kind(), OverlayKind::Output);
    let fx = h.stdin(b"\x1b");
    // A lone ESC may wait for the decoder's disambiguation timeout.
    if h.deck.overlay().is_some() {
        h.stdin(b"\x1b");
    }
    assert_eq!(submits(&fx), NO_STRINGS);
    assert!(h.deck.overlay().is_none());
    assert_eq!(h.deck.editor_text(), "cat ");
}

#[test]
fn alt_screen_enter_and_exit_in_one_chunk_suppresses_the_command() {
    let mut h = H::new(DeckConfig::default());
    h.run(
        "vim",
        &[b"./pre/alt.txt\r\n\x1b[?1049h./inside/tui.txt\x1b[?1049l./post/alt.txt\r\n"],
    );
    assert!(h.deck.output_capture().is_suppressed());
    h.stdin(b"\x1bo");
    assert_eq!(h.overlay().unwrap().output_tokens(), NO_TOKENS);
    assert_eq!(h.overlay().unwrap().empty_hint(), Some(APP_OUTPUT_HINT));

    // The next ordinary command captures again.
    h.stdin(b"\x1b");
    h.stdin(b"\x1b");
    h.run("ls", &[b"./next/ok.txt\r\n"]);
    h.stdin(b"\x1bo");
    assert_eq!(h.overlay_values(), ["./next/ok.txt"]);
}

#[test]
fn prompt_output_is_never_captured_and_previous_snapshot_is_replaced() {
    let mut h = H::new(DeckConfig::default());
    h.stdin(b"\x1bo");
    assert_eq!(h.overlay().unwrap().empty_hint(), Some(NO_COMMAND_HINT));
    h.stdin(b"\x1b");
    h.stdin(b"\x1b");

    h.run("first", &[b"./first/out\r\n"]);
    // Background output printed above the prompt is not part of the command.
    h.pty(b"./async/job/done\r\n");
    h.run("second", &[b"./second/out\r\n"]);
    h.stdin(b"\x1bo");
    assert_eq!(h.overlay_values(), ["./second/out"]);
}

#[test]
fn disabled_capture_shows_a_hint() {
    let mut h = H::new(DeckConfig {
        output_capture: false,
        ..DeckConfig::default()
    });
    h.run("ls", &[b"./a/one.txt\r\n"]);
    assert_eq!(h.deck.output_capture().len(), 0);
    h.stdin(b"\x1bo");
    assert_eq!(h.overlay().unwrap().output_tokens(), NO_TOKENS);
    assert_eq!(
        h.overlay().unwrap().empty_hint(),
        Some(CAPTURE_DISABLED_HINT)
    );
}

#[test]
fn cursor_inside_open_quote_declines_with_a_hint() {
    let mut h = H::new(DeckConfig::default());
    h.run("ls", &[b"./a/one.txt\r\n"]);
    h.stdin(b"echo 'abc ");
    h.stdin(b"\x1bo");
    assert_eq!(h.overlay().unwrap().output_tokens(), NO_TOKENS);
    assert_eq!(h.overlay().unwrap().empty_hint(), Some(IN_QUOTES_HINT));
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), NO_STRINGS);
    assert!(h.deck.overlay().is_none());
    assert_eq!(h.deck.editor_text(), "echo 'abc ");
}

#[test]
fn configured_capacity_bounds_the_ring_buffer() {
    let mut h = H::new(DeckConfig {
        output_capture_bytes: 32,
        ..DeckConfig::default()
    });
    h.run("big", &[&[b'x'; 100][..], b" ./tail/kept.txt\r\n"]);
    assert_eq!(h.deck.output_capture().len(), 32);
    assert!(h.deck.output_capture().is_truncated());
    h.stdin(b"\x1bo");
    assert_eq!(h.overlay_values(), ["./tail/kept.txt"]);
    assert!(h.overlay().unwrap().is_truncated());
}

#[test]
fn pem_header_split_at_every_byte_still_hides_wrapped_output() {
    let header = b"-----BEGIN PRIVATE KEY-----";
    for cut in 0..=header.len() {
        let mut capture = OutputCapture::new(64);
        capture.begin_command();
        capture.push_bytes(&[b'x'; 60]);
        let (head, tail) = header.split_at(cut);
        capture.push_bytes(head);
        capture.push_bytes(tail);
        capture.push_bytes(&[b'a'; 53]);
        capture.push_bytes(b"\n./secret/path.rs\n");
        capture.finish_command();
        assert!(capture.is_truncated());
        assert!(capture.safe_lines().is_empty(), "cut {cut}");
        assert!(capture.extract_tokens().tokens.is_empty(), "cut {cut}");
    }
}

#[test]
fn truncated_pem_block_still_suppresses_key_body_and_secret_assignments() {
    let mut capture = OutputCapture::new(96);
    capture.begin_command();
    capture.push_bytes(
        b"-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC/\nABCD/EFGH/1234\n-----END PRIVATE KEY-----\n./safe/after.txt\n",
    );
    capture.finish_command();
    let extracted = capture.extract_tokens();
    let values: Vec<&str> = extracted.tokens.iter().map(|t| t.value.as_str()).collect();
    assert_eq!(values, ["./safe/after.txt"]);

    let secret_lines = b"AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY\nSECRET_KEY=0123456789abcdef0123456789abcdef\nhttps://admin:hunter2@host.example/x\nDATABASE_URL=postgres://user:pw@db.example/app\n./public/file.rs\n";
    let filtered = scan_output(secret_lines);
    let filtered_vals: Vec<&str> = filtered.tokens.iter().map(|t| t.value.as_str()).collect();
    assert_eq!(filtered_vals, ["./public/file.rs"]);
}

#[test]
fn failure_hint_focuses_first_location_and_prepares_an_undoable_command() {
    let mut h = H::new(DeckConfig {
        output_editor: "code".into(),
        ..DeckConfig::default()
    });
    h.stdin(b"cargo test\r");
    h.pty(&marker("start;1;1001.000000"));
    h.pty(b"building ./target/debug/app\r\n --> src/lib.rs:42:7\r\n");
    h.prompt_with_status(101);
    assert_eq!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("Alt-O output")
    );

    h.stdin(b"draft");
    assert!(h.deck.view().status.shortcut_hint.is_none());
    h.stdin(b"\x1bo");
    let overlay = h.overlay().unwrap();
    assert_eq!(overlay.selected_key(), Some("src/lib.rs:42:7"));
    assert_eq!(overlay.output_tokens()[0].value, "./target/debug/app");
    let zdeck_core::DrawerView::Overlay(view) = &h.deck.view().drawer else {
        panic!("expected output drawer")
    };
    assert!(view.footer_hint.as_deref().unwrap().contains("Ctrl-E code"));
    let effects = h.stdin(b"\x05");
    assert_eq!(submits(&effects), NO_STRINGS);
    assert!(h.overlay().is_none());
    assert_eq!(h.deck.editor_text(), "code --goto src/lib.rs:42:7");
    h.stdin(b"\x1f");
    assert_eq!(h.deck.editor_text(), "draft");
    h.stdin(b"\x15");
    assert!(h.deck.view().status.shortcut_hint.is_none());
}

#[test]
fn output_actions_ignore_marked_tokens_and_unsupported_rows() {
    let mut h = H::new(DeckConfig::default());
    h.run("log", &[b"https://example.com/ abcdef12 src/lib.rs:7"]);
    assert!(h.deck.view().status.shortcut_hint.is_none());
    h.stdin(b"\x0f\x05");
    assert_eq!(
        h.overlay().unwrap().selected_key(),
        Some("https://example.com/")
    );
    h.stdin(b"\t\x05");
    assert_eq!(h.overlay().unwrap().selected_key(), Some("abcdef12"));
    assert_eq!(h.deck.editor_text(), "");
    h.stdin(b"\x03");
    let effects = h.stdin(b"\x0fabc\x05");
    assert_eq!(submits(&effects), NO_STRINGS);
    assert_eq!(h.deck.editor_text(), "git show abcdef12");
}

#[test]
fn failed_commands_without_captured_output_have_no_hint() {
    for chunk in [b"".as_slice(), b"\x1b[?1049hsrc/lib.rs:7\x1b[?1049l"] {
        let mut h = H::new(DeckConfig::default());
        h.stdin(b"example\r");
        h.pty(&marker("start;1;1001.000000"));
        h.pty(chunk);
        h.prompt_with_status(1);
        assert!(h.deck.view().status.shortcut_hint.is_none());
    }
}

#[test]
fn editor_roundtrip_preserves_errors_until_success_and_retry_only_edits() {
    let mut h = H::new(DeckConfig {
        output_editor: "nvim".into(),
        ..DeckConfig::default()
    });
    h.stdin(b"make check\r");
    h.pty(&marker("start;1;1001.000000"));
    h.pty(b"src/cart.rs:42:7: wrong price\r\nsrc/cart.rs:71:4: bad tax\r\n");
    h.prompt_with_status(2);
    h.stdin(b"\x0f");
    assert_eq!(
        h.overlay().unwrap().selected_key(),
        Some("src/cart.rs:42:7")
    );
    h.stdin(b"\x05");
    assert_eq!(h.deck.editor_text(), "nvim +42 -- src/cart.rs");
    h.run("", &[b"\x1b[?1049halt\x1b[?1049l"]);
    h.stdin(b"\x0f");
    assert_eq!(h.overlay_values(), ["src/cart.rs:42:7", "src/cart.rs:71:4"]);
    h.stdin(b"\x1b[B\x05");
    assert_eq!(h.deck.editor_text(), "nvim +71 -- src/cart.rs");
    h.run("", &[b"\x1b[?1049halt\x1b[?1049l"]);
    h.stdin(b"\x0f");
    assert_eq!(
        h.overlay().unwrap().selected_key(),
        Some("src/cart.rs:71:4")
    );
    assert_eq!(submits(&h.stdin(b"\x1br")), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "make check");
    h.run("", &[b"all passed\r\n"]);
    h.stdin(b"\x1br");
    assert_eq!(h.deck.editor_text(), "");
    assert_eq!(
        h.overlay().unwrap().to_view(8).rows,
        Vec::<zdeck_core::OverlayRowView>::new()
    );
}

#[test]
fn archives_compare_duplicate_lines_pin_save_and_keep_output_out_of_the_prompt() {
    let mut h = H::new(DeckConfig::default());
    h.run(
        "make test",
        &[b"ok\r\nrepeat\r\nrepeat\r\nTOKEN=not-visible\r\n"],
    );
    h.stdin(b"draft\x1bh");
    h.stdin(b"\x1bp");
    assert!(h.deck.take_output_save().is_none());
    assert!(
        h.overlay().unwrap().to_view(8).rows[0]
            .secondary
            .as_ref()
            .unwrap()
            .contains('★')
    );
    h.stdin(b"\x1bs");
    let saved = h.deck.take_output_save().unwrap();
    assert_eq!(saved.command, "make test");
    assert!(!saved.lines.join("").contains("not-visible"));
    h.stdin(b"\x03");
    assert_eq!(h.deck.editor_text(), "draft");
    h.stdin(b"\x15");
    h.run("make test", &[b"ok\r\nrepeat\r\nadded\r\n"]);
    h.stdin(b"draft\x1bOScompare\r");
    let view = h.overlay().unwrap().to_view(8);
    assert_eq!(
        view.rows
            .iter()
            .map(|r| r.primary.as_str())
            .collect::<Vec<_>>(),
        ["− repeat", "− [sensitive line hidden]", "+ added"]
    );
    assert_eq!(submits(&h.stdin(b"\r")), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "draft");
    h.stdin(b"\x03\x1bhadded\r");
    assert_eq!(h.deck.editor_text(), "draft");
    assert_eq!(h.overlay().unwrap().kind(), OverlayKind::Output);
}

#[test]
fn private_or_excluded_commands_are_absent_from_history_and_retry() {
    for (private, line) in [
        (true, "make test"),
        (false, " make test"),
        (false, "skip-me"),
        (false, "env"),
        (false, "gh auth token"),
        (false, "cat .env"),
    ] {
        let mut h = H::new(DeckConfig::default());
        h.deck.configure_workspace(private, vec!["skip-me".into()]);
        h.stdin(format!("{line}\r").as_bytes());
        h.pty(&marker("start;1;1001.000000"));
        h.pty(b"keep this out\r\n");
        h.prompt_with_status(1);
        h.stdin(b"\x1bh\x1bs");
        assert!(h.deck.take_output_save().is_none());
        assert!(h.overlay().unwrap().to_view(8).rows.is_empty(), "{line}");
        h.stdin(b"\x03\x1br");
        assert_eq!(h.deck.editor_text(), "");
    }
}

#[test]
fn stale_inspection_never_changes_a_new_query_and_ask_does_not_run_code() {
    use zdeck_core::deck::InspectData;
    let mut h = H::new(DeckConfig::default());
    h.stdin(b"draft\x1bOSask\r");
    let initial = h.deck.inspection().unwrap();
    h.stdin(b"find changes");
    let current = h.deck.inspection().unwrap();
    let data = || {
        InspectData::Rows(vec![zdeck_core::ProjectTask {
            command: "git diff".into(),
            description: None,
            preview: None,
            workspace: None,
        }])
    };
    let mut fx = Vec::new();
    h.deck.inspected(initial, data(), &mut fx);
    assert_eq!(fx, Vec::<Effect>::new());
    assert_eq!(
        h.overlay().unwrap().to_view(8).rows,
        Vec::<zdeck_core::OverlayRowView>::new()
    );
    h.deck.inspected(current.clone(), data(), &mut fx);
    assert_eq!(submits(&h.stdin(b"\r")), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "git diff");
    h.stdin(b"\x1f");
    assert_eq!(h.deck.editor_text(), "draft");
    fx.clear();
    h.deck.inspected(current, data(), &mut fx);
    assert_eq!(fx, Vec::<Effect>::new());
}

#[test]
fn archived_lines_redact_nested_fields_and_preserve_source_locations() {
    let mut capture = OutputCapture::new(2048);
    capture.begin_command();
    capture.push_bytes(b"src/auth.rs:42:7: auth::login\npassword = 'example'\n{\"user\":{\"access_token\":\"example\"}}\napi-key : example\n");
    capture.finish_command();
    assert_eq!(
        capture.safe_lines(),
        [
            "src/auth.rs:42:7: auth::login",
            "[sensitive line hidden]",
            "[sensitive line hidden]",
            "[sensitive line hidden]"
        ]
    );
}

#[test]
fn problems_remember_the_selected_error_after_editing() {
    use zdeck_core::deck::InspectData;
    let mut h = H::new(DeckConfig {
        output_editor: "nvim".into(),
        ..DeckConfig::default()
    });
    h.stdin(b"make check\r");
    h.pty(&marker("start;1;1001.000000"));
    h.pty(b"src/cart.rs:42:7: wrong price\r\nsrc/cart.rs:71:4: bad tax\r\n");
    h.prompt_with_status(2);
    let problems = |h: &mut H| {
        h.stdin(b"\x1bOSproblems\r");
        let request = h.deck.inspection().unwrap();
        let data = InspectData::Rows(
            [(42, "7: wrong price"), (71, "4: bad tax")]
                .into_iter()
                .map(|(line, message)| zdeck_core::ProjectTask {
                    command: format!("nvim +{line} -- src/cart.rs"),
                    description: Some(format!("src/cart.rs:{line}:{message}")),
                    preview: None,
                    workspace: None,
                })
                .collect(),
        );
        h.deck.inspected(request, data, &mut Vec::new());
    };
    problems(&mut h);
    assert_eq!(submits(&h.stdin(b"\x1b[B\r")), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "nvim +71 -- src/cart.rs");
    h.run("", &[b"\x1b[?1049halt\x1b[?1049l"]);
    h.stdin(b"\x0f");
    assert_eq!(
        h.overlay().unwrap().selected_key(),
        Some("src/cart.rs:71:4")
    );
    h.stdin(b"\x03");
    problems(&mut h);
    assert_eq!(
        h.overlay().unwrap().selected_key(),
        Some("nvim +71 -- src/cart.rs")
    );
}

#[test]
fn a_failure_in_another_directory_does_not_replace_retry() {
    let mut h = H::new(DeckConfig::default());
    let change_dir = |h: &mut H, cwd: &str| {
        h.feed(Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(h.seq),
            cwd: cwd.into(),
            ..ShellMeta::default()
        })));
    };
    h.stdin(b"make check\r");
    h.pty(&marker("start;1;1001.000000"));
    h.pty(b"first error\r\n");
    h.prompt_with_status(1);
    change_dir(&mut h, "/other");
    h.stdin(b"just test\r");
    h.pty(&marker("start;2;1001.000000"));
    h.pty(b"second error\r\n");
    h.prompt_with_status(2);
    assert_eq!(submits(&h.stdin(b"\x1br")), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "make check");
    h.stdin(b"\x15");
    change_dir(&mut h, "/other");
    assert_eq!(submits(&h.stdin(b"\x1br")), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "just test");
}

#[test]
fn actions_prioritize_a_failure_then_a_comparison_after_the_fix() {
    let mut h = H::new(DeckConfig::default());
    h.stdin(b"make check\r");
    h.pty(&marker("start;1;1001.000000"));
    h.pty(b"src/cart.rs:42:7: wrong price\r\n");
    h.prompt_with_status(2);
    h.stdin(b"\x1bOS");
    assert_eq!(
        h.overlay().unwrap().selected_key(),
        Some("Problems from last failure")
    );
    h.stdin(b"\x03");
    h.run("make check", &[b"passed\r\n"]);
    h.stdin(b"\x1bOS");
    assert_eq!(
        h.overlay().unwrap().selected_key(),
        Some("Compare two runs")
    );
    assert_eq!(submits(&h.stdin(b"\r")), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "");
}

#[test]
fn output_extra_actions_require_a_gesture_and_never_execute() {
    let mut h = H::new(DeckConfig::default());
    h.run("log", &[b"https://example.org/a?x=2&b=3 /tmp/src/"]);
    let effects = h.stdin(b"draft\x0f\x02");
    assert_eq!(submits(&effects), NO_STRINGS);
    let open = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    assert_eq!(
        h.deck.editor_text(),
        format!("{open} 'https://example.org/a?x=2&b=3'")
    );
    h.stdin(b"\x1f");
    let effects = h.stdin(b"\x0ftmp\x19");
    assert!(effects.contains(&Effect::WriteTerminal(
        b"\x1b]52;c;L3RtcC9zcmMv\x07".to_vec()
    )));
    assert_eq!(h.deck.editor_text(), "draft");
    let effects = h.stdin(b"\x04");
    assert_eq!(submits(&effects), NO_STRINGS);
    assert_eq!(h.deck.editor_text(), "cd -- /tmp/src/");
    h.stdin(b"\x1f\x0f\t");
    let fx = h.stdin(b"\x02\x04\x19");
    assert!(
        !fx.iter()
            .any(|e| matches!(e,Effect::WriteTerminal(buf) if buf.starts_with(b"\x1b]52")))
    );
    assert_eq!(h.deck.editor_text(), "draft");
}

#[test]
fn private_output_is_never_copied() {
    let mut h = H::new(DeckConfig::default());
    h.deck.configure_workspace(true, vec![]);
    h.run("log", &[b"/tmp/hidden.rs"]);
    let fx = h.stdin(b"\x0f\x19");
    assert!(
        !fx.iter()
            .any(|e| matches!(e,Effect::WriteTerminal(buf) if buf.starts_with(b"\x1b]52")))
    );
}

#[test]
fn examples_navigate_quote_and_cancel_without_changing_the_original_draft() {
    let mut h = H::new(DeckConfig::default());
    h.stdin(b"tar -c\x1bx");
    assert_eq!(
        h.overlay().unwrap().selected_key(),
        Some("tar -czf backup.tar.gz src/")
    );
    let effects = h.stdin(b"\rfile name\tother\x1b[Z\x15a;b\r");
    assert_eq!(submits(&effects), NO_STRINGS);
    assert_eq!(h.deck.editor_text(), "tar -czf 'a;b' other");
    h.stdin(b"\x1f");
    assert_eq!(h.deck.editor_text(), "tar -c");
    h.stdin(b"\x1bOSedit examples\r\rnew\x03");
    assert_eq!(h.deck.editor_text(), "tar -c");
    assert!(h.overlay().is_none());
}

#[test]
fn recent_pairs_produce_reviewable_save_commands_only_in_this_session() {
    use zdeck_core::deck::InspectData;
    for private in [false, true] {
        let mut h = H::new(DeckConfig::default());
        h.deck.configure_workspace(private, vec![]);
        for cmd in [
            "make cleanbuild",
            "just test",
            "make cleanbuild",
            "just test",
        ] {
            h.run(cmd, &[]);
        }
        h.stdin(b"\x1bOSworkflows\r");
        let request = h.deck.inspection().unwrap();
        h.deck
            .inspected(request, InspectData::Workflows(vec![], vec![]), &mut vec![]);
        if private {
            assert_eq!(h.overlay().unwrap().selected_key(), None);
            continue;
        }
        assert_eq!(
            h.overlay().unwrap().selected_key(),
            Some("make cleanbuild && just test")
        );
        let effects = h.stdin(b"\x1bs");
        assert_eq!(submits(&effects), NO_STRINGS);
        assert_eq!(
            h.deck.editor_text(),
            "zdeck workflow save run-cleanbuild-test --here -- 'make cleanbuild && just test'"
        );
    }
}

#[test]
fn history_checks_duration_before_dedup_and_boosts_sibling_successes() {
    use zdeck_core::deck::InspectData;
    let mut h = H::new(DeckConfig::default());
    let row = |command: &str, cwd: &str, exit, ms| zdeck_core::HistoryEntry {
        command: command.into(),
        cwd: Some(cwd.into()),
        exit_code: Some(exit),
        duration_ms: Some(ms),
        age_secs: None,
    };
    h.deck.restore_history(vec![
        row("make aaa", "/home/me", 0, 2500),
        row("make aaa", "/home/me", 1, 100),
        row("make bbb", "/home/sibling", 0, 100),
        row("make ccc", "/home2/other", 0, 100),
    ]);
    h.stdin(b"\x12make");
    let request = h.deck.inspection().unwrap();
    h.deck.inspected(
        request,
        InspectData::HistoryRoot("/home".into()),
        &mut vec![],
    );
    assert_eq!(h.overlay().unwrap().selected_key(), Some("make bbb"));
    h.stdin(b" @>2s @<1m @ok");
    let rows = h.overlay().unwrap().to_view(8).rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].primary, "make aaa");
    h.stdin(b" @<2500ms");
    assert_eq!(h.overlay().unwrap().selected_key(), None);
}
