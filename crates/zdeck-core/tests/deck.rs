//! Acceptance tests for the `Deck` lifecycle reducer and prompt interaction contract.

use zdeck_core::{
    Candidate, CandidateKind, CursorPos, Deck, DeckConfig, DirectoryEntry, DrawerView, Effect,
    Event, Generation, HistoryEntry, Marker, Micros, Mode, PresentOp, QueryData, QueryKind,
    QueryReply, ShellFrame, ShellMeta, ShellRequest, SignalKind, Size, SourceId, StyledLine,
    Suffix, TimerId,
};

const NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8";
const NO_SUBMITS: [&str; 0] = [];
const WRONG_NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d9";

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn marker(nonce: &str, body: &str) -> Vec<u8> {
    format!("\x1b]7734;{nonce};{body}\x07").into_bytes()
}

fn end(seq: u64, exit: i32, secs: &str) -> Vec<u8> {
    marker(NONCE, &format!("end;{seq};{exit};{secs}"))
}

fn ready(seq: u64) -> Vec<u8> {
    marker(NONCE, &format!("ready;{seq}"))
}

fn start(seq: u64, secs: &str) -> Vec<u8> {
    marker(NONCE, &format!("start;{seq};{secs}"))
}

fn cand(value: &str, source: SourceId) -> Candidate {
    Candidate {
        value: value.into(),
        display: value.into(),
        description: None,
        tag: None,
        kind: CandidateKind::Subcommand,
        source,
        weight: None,
        suffix: Suffix::Space,
    }
}

struct H {
    deck: Deck,
    seq: u64,
}

impl H {
    fn new() -> Self {
        let config = DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: false,
            ..DeckConfig::default()
        };
        Self {
            deck: Deck::new(config, Size::new(80, 24)),
            seq: 0,
        }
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

    fn meta(&mut self, cwd: &str) -> Vec<Effect> {
        self.feed(Event::Shell(ShellFrame::State(ShellMeta {
            cwd: cwd.into(),
            ..ShellMeta::default()
        })))
    }

    /// Drives `precmd` (`end`) and the handshake up to the cursor query.
    fn sync(&mut self, exit: i32, secs: &str, typeahead: &[u8]) -> Vec<Effect> {
        self.seq = self.seq.saturating_add(1);
        let mut all = self.pty(&end(self.seq, exit, secs));
        assert_eq!(self.deck.mode(), Mode::Syncing);
        all.extend(self.pty(&ready(self.seq)));
        all.extend(self.feed(Event::Shell(ShellFrame::Sync {
            typeahead: typeahead.to_vec(),
        })));
        all
    }

    /// Completes a full prompt cycle and returns every effect.
    fn cycle(&mut self, exit: i32, secs: &str) -> Vec<Effect> {
        let mut all = self.sync(exit, secs, b"");
        all.extend(self.stdin(b"\x1b[5;1R"));
        assert_eq!(self.deck.mode(), Mode::Prompt);
        all
    }

    fn boot(&mut self) -> Vec<Effect> {
        let mut all = self.meta("/home/me");
        all.extend(self.cycle(0, "1000.000000"));
        all
    }

    fn reply(&mut self, source: SourceId, data: QueryData) -> Vec<Effect> {
        let generation = self.deck.generation();
        self.reply_at(generation, source, data)
    }

    fn reply_at(
        &mut self,
        generation: Generation,
        source: SourceId,
        data: QueryData,
    ) -> Vec<Effect> {
        self.feed(Event::Query(QueryReply {
            generation,
            source,
            outcome: Ok(data),
        }))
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

fn terminal_bytes(effects: &[Effect]) -> Vec<u8> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::WriteTerminal(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn pty_bytes(effects: &[Effect]) -> Vec<u8> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::WritePty(bytes) => Some(bytes.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn position(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn line_text(line: &StyledLine) -> String {
    line.spans.iter().map(|span| span.text.as_str()).collect()
}

fn commits(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Present(PresentOp::Commit(lines)) => {
                Some(lines.iter().map(line_text).collect::<Vec<_>>().join("\n"))
            }
            _ => None,
        })
        .collect()
}

fn has(effects: &[Effect], wanted: &Effect) -> bool {
    effects.contains(wanted)
}

fn started_queries(effects: &[Effect]) -> Vec<(SourceId, QueryKind)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StartQuery(request) => Some((request.source, request.kind.clone())),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

#[test]
fn full_lifecycle_cycle() {
    let mut h = H::new();
    assert_eq!(h.deck.mode(), Mode::Booting);

    // Startup output and keystrokes pass through while booting.
    let fx = h.pty(b"motd\r\n");
    assert!(has(
        &fx,
        &Effect::SetTimer {
            id: TimerId::BOOT_TIMEOUT,
            after: DeckConfig::default().boot_timeout
        }
    ));
    assert_eq!(terminal_bytes(&fx), b"motd\r\n");
    assert_eq!(pty_bytes(&h.stdin(b"y\r")), b"y\r");

    h.meta("/home/me");
    h.seq = 1;
    let fx = h.pty(&end(1, 0, "1000.000000"));
    assert_eq!(h.deck.mode(), Mode::Syncing);
    assert!(has(&fx, &Effect::CancelTimer(TimerId::BOOT_TIMEOUT)));
    assert!(has(&fx, &Effect::SendShell(ShellRequest::Sync)));
    assert!(has(&fx, &Effect::SendShell(ShellRequest::Names)));
    let term = terminal_bytes(&fx);
    assert!(contains(&term, b"\x1b]133;D;0\x1b\\"));
    assert!(contains(&term, b"\x1b]7;file:///home/me\x1b\\"));

    // Stdin is held, not forwarded, while syncing.
    assert_eq!(pty_bytes(&h.stdin(b"")), b"");
    let fx = h.pty(&ready(1));
    assert!(!contains(&terminal_bytes(&fx), b"\x1b[6n"));
    let fx = h.feed(Event::Shell(ShellFrame::Sync { typeahead: vec![] }));
    assert!(contains(&terminal_bytes(&fx), b"\x1b[6n"));
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::SetTimer {
            id: TimerId::CURSOR_QUERY_TIMEOUT,
            ..
        }
    )));

    let fx = h.stdin(b"\x1b[10;1R");
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert_eq!(h.deck.cursor_anchor(), Some(CursorPos { row: 9, col: 0 }));
    assert!(has(
        &fx,
        &Effect::CancelTimer(TimerId::CURSOR_QUERY_TIMEOUT)
    ));
    let term = terminal_bytes(&fx);
    assert!(contains(&term, b"\x1b]133;A\x1b\\"));
    assert!(contains(&term, b"\x1b[?2004h"));
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::Present(PresentOp::Open { .. })))
    );
    assert!(has(&fx, &Effect::Present(PresentOp::Draw)));
    assert!(
        started_queries(&fx)
            .iter()
            .any(|(source, kind)| *source == SourceId::Git
                && *kind
                    == QueryKind::GitStatus {
                        cwd: "/home/me".into()
                    })
    );

    // Type and submit.
    let fx = h.stdin(b"ls\r");
    assert_eq!(submits(&fx), ["ls"]);
    assert_eq!(commits(&fx), ["❯ ls"]);
    assert_eq!(h.deck.mode(), Mode::Submitting);
    assert_eq!(pty_bytes(&fx), b"");
    let term = terminal_bytes(&fx);
    assert!(contains(&term, b"\x1b[?2004l"));
    assert!(contains(&term, b"\x1b]133;B\x1b\\"));
    assert!(contains(&term, b"\x1b]133;C\x1b\\"));

    // ZLE echo is dropped until `start`.
    assert_eq!(terminal_bytes(&h.pty(b"ls\r\n")), b"");
    h.pty(&start(1, "1010.000000"));
    assert_eq!(h.deck.mode(), Mode::Running);
    assert_eq!(terminal_bytes(&h.pty(b"file.txt\r\n")), b"file.txt\r\n");

    h.seq = 1;
    h.cycle(0, "1012.500000");
    assert_eq!(h.deck.last_duration_ms(), Some(2_500));
    assert_eq!(h.deck.editor_text(), "");
    assert_eq!(h.deck.history(), ["ls"]);
}

#[test]
fn boot_timer_arms_once_and_start_is_idempotent() {
    let mut h = H::new();
    let mut fx = Vec::new();
    h.deck.start(&mut fx);
    h.deck.start(&mut fx);
    fx.extend(h.stdin(b"a"));
    let arms = fx
        .iter()
        .filter(|e| {
            matches!(
                e,
                Effect::SetTimer {
                    id: TimerId::BOOT_TIMEOUT,
                    ..
                }
            )
        })
        .count();
    assert_eq!(arms, 1);
}

#[test]
fn boot_timeout_degrades_to_passthrough() {
    let mut h = H::new();
    h.pty(b"loading\r\n");
    let fx = h.feed(Event::Timer(TimerId::BOOT_TIMEOUT));
    assert_eq!(h.deck.mode(), Mode::Degraded);
    assert!(contains(&terminal_bytes(&fx), b"zdeck:"));

    assert_eq!(pty_bytes(&h.stdin(b"\x03vim\r")), b"\x03vim\r");
    assert_eq!(
        terminal_bytes(&h.pty(b"\x1b[?1049hfull")),
        b"\x1b[?1049hfull"
    );
    // Late integration markers never pull a degraded session back.
    h.pty(&end(1, 0, "1.0"));
    h.pty(&ready(1));
    assert_eq!(h.deck.mode(), Mode::Degraded);
    assert_eq!(pty_bytes(&h.stdin(b"\r")), b"\r");
}

#[test]
fn boot_timeout_after_prompt_is_ignored() {
    let mut h = H::new();
    h.boot();
    h.feed(Event::Timer(TimerId::BOOT_TIMEOUT));
    assert_eq!(h.deck.mode(), Mode::Prompt);
}

#[test]
fn cursor_query_timeout_falls_back_to_bottom_row() {
    let mut h = H::new();
    h.meta("/");
    h.sync(0, "1.0", b"");
    assert_eq!(h.deck.mode(), Mode::Syncing);
    let fx = h.feed(Event::Timer(TimerId::CURSOR_QUERY_TIMEOUT));
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert_eq!(h.deck.cursor_anchor(), Some(CursorPos { row: 23, col: 0 }));
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::Present(PresentOp::Open { .. })))
    );
}

#[test]
fn ready_before_sync_and_sync_before_ready_both_open_prompt() {
    let mut h = H::new();
    h.pty(&end(1, 0, "1.0"));
    h.feed(Event::Shell(ShellFrame::Sync { typeahead: vec![] }));
    assert_eq!(h.deck.mode(), Mode::Syncing);
    let fx = h.pty(&ready(1));
    assert!(contains(&terminal_bytes(&fx), b"\x1b[6n"));
    h.stdin(b"\x1b[1;1R");
    assert_eq!(h.deck.mode(), Mode::Prompt);
}

#[test]
fn names_requested_only_when_stamp_changes() {
    let mut h = H::new();
    let fx = h.boot();
    assert!(has(&fx, &Effect::SendShell(ShellRequest::Names)));
    h.stdin(b"true\r");
    h.pty(&start(1, "1.0"));
    let fx = h.cycle(0, "2.0");
    assert!(!has(&fx, &Effect::SendShell(ShellRequest::Names)));

    h.stdin(b"alias x=y\r");
    h.pty(&start(2, "3.0"));
    let mut fx = h.feed(Event::Shell(ShellFrame::State(ShellMeta {
        cwd: "/home/me".into(),
        names_stamp: 7,
        ..ShellMeta::default()
    })));
    fx.extend(h.cycle(0, "4.0"));
    assert!(has(&fx, &Effect::SendShell(ShellRequest::Names)));
}

#[test]
fn blank_enter_ends_without_start() {
    let mut h = H::new();
    h.boot();
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), [""]);
    assert_eq!(h.deck.mode(), Mode::Submitting);
    h.cycle(0, "2.0");
    assert_eq!(h.deck.last_duration_ms(), None);
}

#[test]
fn partial_line_output_gets_fixed_before_prompt() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"printf x\r");
    h.pty(&start(1, "1.0"));
    h.pty(b"x");
    let fx = h.pty(&end(2, 0, "1.5"));
    let term = terminal_bytes(&fx);
    let fix = position(&term, b"\x1b[7m%\x1b[27m\r\n").expect("partial line fix");
    let done = position(&term, b"\x1b]133;D;0").expect("osc 133 D");
    assert!(fix < done);

    let mut h = H::new();
    h.boot();
    h.stdin(b"echo x\r");
    h.pty(&start(1, "1.0"));
    h.pty(b"x\r\n");
    let term = terminal_bytes(&h.pty(&end(2, 0, "1.5")));
    assert!(!contains(&term, b"\x1b[7m%"));
}

// ---------------------------------------------------------------------------
// Enter / menu contract
// ---------------------------------------------------------------------------

fn open_menu(h: &mut H, typed: &[u8], values: &[&str]) {
    h.stdin(typed);
    let fx = h.stdin(b"\t");
    let sources: Vec<_> = started_queries(&fx).into_iter().map(|(s, _)| s).collect();
    assert!(sources.contains(&SourceId::Filesystem));
    assert!(sources.contains(&SourceId::PathCommands));
    assert!(sources.contains(&SourceId::Carapace));
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::SendShell(ShellRequest::Complete { .. })))
    );
    let items = values.iter().map(|v| cand(v, SourceId::Carapace)).collect();
    h.reply(SourceId::Carapace, QueryData::Candidates(items));
}

#[test]
fn enter_with_unselected_menu_submits_once() {
    let mut h = H::new();
    h.boot();
    open_menu(&mut h, b"git ch", &["checkout", "cherry-pick", "chmod"]);
    assert!(h.deck.is_menu_open());
    assert_eq!(h.deck.menu().selected(), None);
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), ["git ch"]);
    assert_eq!(h.deck.mode(), Mode::Submitting);
    // A second Enter while submitting is held, never re-submitted.
    assert_eq!(submits(&h.stdin(b"\r")), NO_SUBMITS);
}

#[test]
fn enter_with_selected_menu_accepts_then_next_enter_submits() {
    let mut h = H::new();
    h.boot();
    open_menu(&mut h, b"git ch", &["checkout", "chmod"]);
    // LCP "ch" equals the word, so Tab cycles into a selection.
    h.stdin(b"\t");
    let selected = h
        .deck
        .menu()
        .selected_candidate()
        .unwrap()
        .candidate
        .value
        .clone();
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), NO_SUBMITS);
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert!(!h.deck.is_menu_open());
    assert_eq!(h.deck.editor_text(), format!("git {selected} "));
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), [format!("git {selected} ")]);
}

#[test]
fn tab_inserts_longest_common_prefix() {
    let mut h = H::new();
    h.boot();
    open_menu(&mut h, b"git ch", &["checkout", "cherry-pick"]);
    let before = h.deck.generation();
    h.stdin(b"\t");
    assert_eq!(h.deck.editor_text(), "git che");
    assert!(h.deck.generation() > before);
    assert!(h.deck.is_menu_open());
    assert_eq!(h.deck.menu().items().len(), 2);
}

#[test]
fn tab_with_single_item_accepts_immediately() {
    let mut h = H::new();
    h.boot();
    open_menu(&mut h, b"git sta", &["status"]);
    let fx = h.stdin(b"\t");
    assert_eq!(h.deck.editor_text(), "git status ");
    assert!(!h.deck.is_menu_open());
    assert_eq!(submits(&fx), NO_SUBMITS);
}

#[test]
fn shift_tab_cycles_backwards() {
    let mut h = H::new();
    h.boot();
    open_menu(&mut h, b"git ch", &["checkout", "chmod", "chown"]);
    h.stdin(b"\x1b[Z");
    let last = h.deck.menu().items().len().saturating_sub(1);
    assert_eq!(h.deck.menu().selected(), Some(last));
}

#[test]
fn stale_generation_replies_are_dropped() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"git ch\t");
    let stale = h.deck.generation();
    h.stdin(b"e");
    assert!(h.deck.generation() > stale);
    h.reply_at(
        stale,
        SourceId::Carapace,
        QueryData::Candidates(vec![cand("checkout", SourceId::Carapace)]),
    );
    assert!(!h.deck.is_menu_open());
    h.feed(Event::Shell(ShellFrame::Candidates {
        generation: stale,
        items: vec![cand("checkout", SourceId::Zsh)],
    }));
    assert!(!h.deck.is_menu_open());
    h.reply_at(
        stale,
        SourceId::Atuin,
        QueryData::Ghost(Some("git checkout main".into())),
    );
    assert_eq!(h.deck.ghost(), None);
}

#[test]
fn late_batches_preserve_selection_identity() {
    let mut h = H::new();
    h.boot();
    open_menu(&mut h, b"git ", &["rebase", "status"]);
    h.stdin(b"\t");
    h.stdin(b"\t");
    let chosen = h
        .deck
        .menu()
        .selected_candidate()
        .unwrap()
        .candidate
        .value
        .clone();
    // A later provider batch for the same generation reorders the list.
    let generation = h.deck.generation();
    h.feed(Event::Shell(ShellFrame::Candidates {
        generation,
        items: vec![cand("add", SourceId::Zsh), cand("bisect", SourceId::Zsh)],
    }));
    assert_eq!(h.deck.menu().items().len(), 4);
    let still = h
        .deck
        .menu()
        .selected_candidate()
        .unwrap()
        .candidate
        .value
        .clone();
    assert_eq!(still, chosen);
}

#[test]
fn typing_refilters_open_menu_locally() {
    let mut h = H::new();
    h.boot();
    open_menu(&mut h, b"git c", &["checkout", "commit", "clone"]);
    let fx = h.stdin(b"h");
    assert!(fx.iter().any(|e| matches!(e, Effect::CancelQueries { .. })));
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::SetTimer {
            id: TimerId::COMPLETION_DEBOUNCE,
            ..
        }
    )));
    assert!(
        started_queries(&fx)
            .iter()
            .any(|(s, k)| *s == SourceId::Atuin && matches!(k, QueryKind::HistoryPrefix { .. }))
    );
    let values: Vec<_> = h
        .deck
        .menu()
        .items()
        .iter()
        .map(|r| r.candidate.value.clone())
        .collect();
    assert_eq!(values, ["checkout"]);
}

#[test]
fn debounce_starts_speculative_unselected_completion() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"git c");
    let fx = h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
    assert_ne!(started_queries(&fx).len(), 0);
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::SendShell(ShellRequest::Complete { .. })))
    );
    h.reply(
        SourceId::Carapace,
        QueryData::Candidates(vec![
            cand("commit", SourceId::Carapace),
            cand("clone", SourceId::Carapace),
        ]),
    );
    assert!(h.deck.is_menu_open());
    assert_eq!(h.deck.menu().selected(), None);
}

#[test]
fn ghost_text_is_accepted_with_right_arrow() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"git s");
    h.reply(SourceId::Atuin, QueryData::Ghost(Some("git status".into())));
    assert_eq!(h.deck.view().editor.ghost_suffix.as_deref(), Some("tatus"));
    h.stdin(b"t");
    assert_eq!(h.deck.view().editor.ghost_suffix.as_deref(), Some("atus"));
    h.stdin(b"\x1b[C");
    assert_eq!(h.deck.editor_text(), "git status");
}

#[test]
fn escape_closes_menu_then_ghost_without_touching_buffer() {
    let mut h = H::new();
    h.boot();
    open_menu(&mut h, b"git c", &["checkout", "commit"]);
    h.reply(
        SourceId::Atuin,
        QueryData::Ghost(Some("git commit -m x".into())),
    );
    h.stdin(b"\x1b");
    h.feed(Event::Timer(TimerId::ESC_DISAMBIGUATE));
    assert!(!h.deck.is_menu_open());
    assert_eq!(h.deck.editor_text(), "git c");
    assert!(h.deck.ghost().is_some());
    h.stdin(b"\x1b");
    h.feed(Event::Timer(TimerId::ESC_DISAMBIGUATE));
    assert_eq!(h.deck.ghost(), None);
    assert_eq!(h.deck.editor_text(), "git c");
}

#[test]
fn incomplete_buffer_enter_inserts_newline() {
    let mut h = H::new();
    h.boot();
    let fx = h.stdin(b"echo 'a\r");
    assert_eq!(submits(&fx), NO_SUBMITS);
    assert_eq!(h.deck.editor_text(), "echo 'a\n");
    let fx = h.stdin(b"b'\r");
    assert_eq!(submits(&fx), ["echo 'a\nb'"]);
}

// ---------------------------------------------------------------------------
// Typeahead and continuation
// ---------------------------------------------------------------------------

#[test]
fn typeahead_recovered_from_sync_is_replayed_through_the_keymap() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"sleep 1\r");
    h.pty(&start(1, "1.0"));
    // Typed while the command ran: forwarded to the PTY, recovered by `Sync`.
    assert_eq!(pty_bytes(&h.stdin(b"echo hi\r")), b"echo hi\r");
    h.seq = 1;
    let mut fx = h.sync(0, "2.0", b"echo hi\r");
    // Typed during syncing: held, never forwarded.
    fx.extend(h.stdin(b"pw"));
    assert_eq!(pty_bytes(&fx), b"");
    assert_eq!(submits(&fx), NO_SUBMITS);
    let fx = h.stdin(b"\x1b[3;1R");
    // Recovered line is submitted through the Enter rule; later keys wait.
    assert_eq!(submits(&fx), ["echo hi"]);
    assert_eq!(h.deck.mode(), Mode::Submitting);
    h.pty(&start(2, "3.0"));
    h.cycle(0, "3.1");
    assert_eq!(h.deck.editor_text(), "pw");
}

#[test]
fn typeahead_never_bypasses_the_completeness_rule() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"true\r");
    h.pty(&start(1, "1.0"));
    h.sync(0, "2.0", b"echo 'x\r");
    let fx = h.stdin(b"\x1b[3;1R");
    assert_eq!(submits(&fx), NO_SUBMITS);
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert_eq!(h.deck.editor_text(), "echo 'x\n");
}

#[test]
fn stdin_during_submitting_is_forwarded_on_start() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"cat\r");
    assert_eq!(pty_bytes(&h.stdin(b"abc")), b"");
    let fx = h.pty(&start(1, "1.0"));
    assert_eq!(pty_bytes(&fx), b"abc");
}

#[test]
fn continuation_aborts_ps2_and_restores_buffer() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"echo hi\r");
    assert_eq!(h.deck.submitted_text(), "echo hi");
    let fx = h.pty(&marker(NONCE, "cont"));
    assert!(has(&fx, &Effect::SendShell(ShellRequest::Abort)));
    assert_eq!(h.deck.mode(), Mode::Submitting);

    // Zsh aborts PS2 and runs precmd (`end` + `ready`), then Deck syncs and
    // restores the multiline buffer without losing held input or racing.
    h.seq = 9;
    h.sync(1, "5.0", b"");
    let fx = h.stdin(b"\x1b[4;1R");
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert_eq!(h.deck.editor_text(), "echo hi\n");
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::Present(PresentOp::Open { .. })))
    );
}

// ---------------------------------------------------------------------------
// Terminal hygiene
// ---------------------------------------------------------------------------

#[test]
fn alt_screen_crash_resets_leaked_modes_on_end() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"vim\r");
    h.pty(&start(1, "1.0"));
    h.pty(b"\x1b[?1049h\x1b[?1000h\x1b[?1hscreen");
    assert!(h.deck.terminal_modes().alt_screen);
    let fx = h.pty(&end(2, 139, "2.0"));
    let term = terminal_bytes(&fx);
    let leave = position(&term, b"\x1b[?1049l").expect("leaves alt screen");
    let done = position(&term, b"\x1b]133;D;139").expect("osc 133 D");
    assert!(leave < done);
    assert!(contains(&term, b"\x1b[?1000l"));
    assert!(!h.deck.terminal_modes().alt_screen);
    assert!(!h.deck.terminal_modes().mouse_tracking);
}

#[test]
fn wrong_nonce_markers_pass_through_verbatim() {
    let mut h = H::new();
    let mut spoof = marker(WRONG_NONCE, "end;1;0;1.0");
    spoof.extend(marker(WRONG_NONCE, "ready;1"));
    let fx = h.pty(&spoof);
    assert_eq!(terminal_bytes(&fx), spoof);
    assert_eq!(h.deck.mode(), Mode::Booting);

    h.boot();
    h.stdin(b"cat evil\r");
    h.pty(&start(1, "1.0"));
    let fx = h.pty(&spoof);
    assert_eq!(terminal_bytes(&fx), spoof);
    assert_eq!(h.deck.mode(), Mode::Running);
}

#[test]
fn background_output_during_prompt_inserts_above() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"git");
    let fx = h.pty(b"\r\x1b[K[1]  + done       sleep 1\r\n");
    let inserted: Vec<_> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::Present(PresentOp::InsertAbove(lines)) => {
                Some(lines.iter().map(line_text).collect::<Vec<_>>())
            }
            _ => None,
        })
        .collect();
    assert_eq!(inserted, [vec![String::from("[1]  + done       sleep 1")]]);
    assert_eq!(terminal_bytes(&fx), b"");
    assert_eq!(h.deck.editor_text(), "git");
}

#[test]
fn background_output_during_syncing_is_flushed_on_open() {
    let mut h = H::new();
    h.meta("/");
    h.sync(0, "1.0", b"");
    h.pty(b"[2]  - exit 1     false\r\n");
    let fx = h.stdin(b"\x1b[1;1R");
    let open = fx
        .iter()
        .position(|e| matches!(e, Effect::Present(PresentOp::Open { .. })))
        .unwrap();
    let insert = fx
        .iter()
        .position(|e| matches!(e, Effect::Present(PresentOp::InsertAbove(_))))
        .unwrap();
    assert!(open < insert);
}

// ---------------------------------------------------------------------------
// Overlays
// ---------------------------------------------------------------------------

fn history(cmds: &[&str]) -> QueryData {
    QueryData::History(
        cmds.iter()
            .map(|c| HistoryEntry {
                command: (*c).into(),
                cwd: None,
                exit_code: None,
                duration_ms: None,
            })
            .collect(),
    )
}

#[test]
fn ctrl_r_history_overlay_filter_accept_and_dismiss() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"git");
    let fx = h.stdin(b"\x12");
    assert!(h.deck.overlay().is_some());
    assert!(
        started_queries(&fx)
            .iter()
            .any(|(s, k)| *s == SourceId::Atuin && matches!(k, QueryKind::HistorySearch { .. }))
    );
    h.reply(
        SourceId::Atuin,
        history(&["git push", "git pull --rebase", "ls"]),
    );
    match &h.deck.view().drawer {
        DrawerView::Overlay(view) => assert_eq!(view.total_count, 2),
        other => panic!("expected overlay drawer, got {other:?}"),
    }
    h.stdin(b" pul");
    assert_eq!(h.deck.overlay().unwrap().visible_count(), 1);
    // Dismiss keeps the buffer.
    h.stdin(b"\x1b");
    h.feed(Event::Timer(TimerId::ESC_DISAMBIGUATE));
    assert!(h.deck.overlay().is_none());
    assert_eq!(h.deck.editor_text(), "git");

    h.stdin(b"\x12");
    h.reply(SourceId::Atuin, history(&["git push", "git pull --rebase"]));
    h.stdin(b"\x1b[B");
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), NO_SUBMITS);
    assert!(h.deck.overlay().is_none());
    assert_eq!(h.deck.editor_text(), "git pull --rebase");
    assert_eq!(h.deck.mode(), Mode::Prompt);
}

#[test]
fn alt_c_directory_overlay_submits_cd() {
    let mut h = H::new();
    h.boot();
    let fx = h.stdin(b"\x1bc");
    assert!(
        started_queries(&fx)
            .iter()
            .any(|(s, k)| *s == SourceId::Zoxide && matches!(k, QueryKind::Directories { .. }))
    );
    h.reply(
        SourceId::Zoxide,
        QueryData::Directories(vec![
            DirectoryEntry {
                path: "/srv/www".into(),
                score_millis: 9,
            },
            DirectoryEntry {
                path: "/tmp/my dir".into(),
                score_millis: 3,
            },
        ]),
    );
    h.stdin(b"my");
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx), ["cd -- '/tmp/my dir'"]);
    assert_eq!(h.deck.mode(), Mode::Submitting);
}

#[test]
fn overlay_replies_for_old_generation_are_dropped() {
    let mut h = H::new();
    h.boot();
    let before = h.deck.generation();
    h.stdin(b"\x12");
    h.reply_at(before, SourceId::Atuin, history(&["ls"]));
    assert_eq!(h.deck.overlay().unwrap().visible_count(), 0);
}

// ---------------------------------------------------------------------------
// Control keys, signals, exit
// ---------------------------------------------------------------------------

#[test]
fn ctrl_c_at_prompt_cancels_line_without_pty_write() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"rm -rf /");
    let fx = h.stdin(b"\x03");
    assert_eq!(pty_bytes(&fx), b"");
    assert_eq!(submits(&fx), NO_SUBMITS);
    assert_eq!(commits(&fx), ["❯ rm -rf / ^C"]);
    assert_eq!(h.deck.editor_text(), "");
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::Present(PresentOp::Open { .. })))
    );
}

#[test]
fn ctrl_c_while_running_goes_to_pty() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"sleep 9\r");
    h.pty(&start(1, "1.0"));
    assert_eq!(pty_bytes(&h.stdin(b"\x03")), [0x03]);
    assert_eq!(pty_bytes(&h.stdin(b"\x1a")), [0x1a]);
}

#[test]
fn ctrl_z_at_empty_prompt_submits_fg() {
    let mut h = H::new();
    h.boot();
    let fx = h.stdin(b"\x1a");
    assert_eq!(submits(&fx), ["fg"]);
}

#[test]
fn ctrl_l_clears_and_reopens() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"ls");
    let fx = h.stdin(b"\x0c");
    assert!(has(&fx, &Effect::Present(PresentOp::Close)));
    assert!(contains(&terminal_bytes(&fx), b"\x1b[2J\x1b[H"));
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::Present(PresentOp::Open { .. })))
    );
    assert_eq!(h.deck.editor_text(), "ls");
}

#[test]
fn history_navigation_saves_draft() {
    let mut h = H::new();
    h.boot();
    for (seq, cmd) in [(1, "ls"), (2, "pwd")] {
        h.stdin(format!("{cmd}\r").as_bytes());
        h.pty(&start(seq, "1.0"));
        h.cycle(0, "2.0");
    }
    h.stdin(b"dr");
    h.stdin(b"\x1b[A");
    assert_eq!(h.deck.editor_text(), "pwd");
    h.stdin(b"\x1b[A");
    assert_eq!(h.deck.editor_text(), "ls");
    h.stdin(b"\x1b[B");
    h.stdin(b"\x1b[B");
    assert_eq!(h.deck.editor_text(), "dr");
}

#[test]
fn viewport_grows_but_never_shrinks_mid_cycle() {
    let mut h = H::new();
    h.boot();
    let initial = h.deck.viewport_height().unwrap();
    open_menu(
        &mut h,
        b"git c",
        &["checkout", "commit", "clone", "cherry-pick"],
    );
    let grown = h.deck.viewport_height().unwrap();
    assert!(grown > initial);
    h.stdin(b"\x1b");
    let fx = h.feed(Event::Timer(TimerId::ESC_DISAMBIGUATE));
    assert!(!h.deck.is_menu_open());
    assert_eq!(h.deck.viewport_height(), Some(grown));
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::Present(PresentOp::Grow { .. })))
    );
}

#[test]
fn git_status_reply_accepted_regardless_of_generation() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"abc");
    h.reply_at(
        Generation(0),
        SourceId::Git,
        QueryData::GitStatus(Some(zdeck_core::GitStatusInfo {
            branch: "main".into(),
            ..Default::default()
        })),
    );
    assert_eq!(
        h.deck.view().status.git.as_ref().map(|g| g.branch.as_str()),
        Some("main")
    );
}

#[test]
fn resize_and_signals() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"top\r");
    h.pty(&start(1, "1.0"));
    let size = Size::new(100, 40);
    let fx = h.feed(Event::Resize(size));
    assert!(has(&fx, &Effect::ResizePty(size)));
    assert_eq!(h.deck.size(), size);
    let fx = h.feed(Event::Signal(SignalKind::SigTerm));
    assert!(has(&fx, &Effect::Exit { code: 143 }));
    assert_eq!(h.deck.mode(), Mode::Exited);

    let mut h = H::new();
    h.boot();
    let fx = h.feed(Event::Signal(SignalKind::SigHup));
    assert!(has(&fx, &Effect::Present(PresentOp::Close)));
    assert!(has(&fx, &Effect::Exit { code: 129 }));
}

#[test]
fn pty_closed_exits_with_shell_code() {
    let mut h = H::new();
    h.boot();
    let fx = h.feed(Event::PtyClosed { exit_code: Some(3) });
    assert!(has(&fx, &Effect::Exit { code: 3 }));
    assert!(has(&fx, &Effect::Present(PresentOp::Close)));
    assert_eq!(h.deck.mode(), Mode::Exited);
    // Exited is terminal.
    assert_eq!(h.stdin(b"x"), []);

    let mut h = H::new();
    let fx = h.feed(Event::PtyClosed { exit_code: None });
    assert!(has(&fx, &Effect::Exit { code: 0 }));
}

#[test]
fn shell_end_marker_is_parsed_with_epoch() {
    // Guard the helper's marker format against the scanner.
    let mut scanner = zdeck_core::term::PtyScanner::new(NONCE);
    let items = scanner.feed(&end(4, 2, "12.000500"));
    assert_eq!(
        items,
        [zdeck_core::PtyItem::Marker(Marker::End {
            seq: zdeck_core::Seq(4),
            exit_code: 2,
            at_micros: Micros(12_000_500),
        })]
    );
}
