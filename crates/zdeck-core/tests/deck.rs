//! Acceptance tests for the `Deck` lifecycle reducer and prompt interaction contract.

use zdeck_core::{
    Candidate, CandidateKind, CursorPos, Deck, DeckConfig, DirectoryEntry, DrawerView, Effect,
    Event, Generation, HistoryEntry, Marker, Micros, Mode, PresentOp, QueryData, QueryError,
    QueryKind, QueryReply, Seq, ShellFrame, ShellMeta, ShellNames, ShellRequest, SignalKind, Size,
    SourceId, StyledLine, Suffix, TimerId,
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

    /// Sends the state report that precedes the next `end` marker.
    fn meta(&mut self, cwd: &str) -> Vec<Effect> {
        self.feed(Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(self.seq.saturating_add(1)),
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
        all.extend(self.feed(Event::Shell(ShellFrame::Names(ShellNames::default()))));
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
    // The boot timer stays armed until the first prompt actually opens.
    assert!(!has(&fx, &Effect::CancelTimer(TimerId::BOOT_TIMEOUT)));
    assert!(has(&fx, &Effect::SendShell(ShellRequest::Sync)));
    assert!(has(
        &fx,
        &Effect::SendShell(ShellRequest::History { limit: 500 })
    ));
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
    h.feed(Event::Shell(ShellFrame::Names(ShellNames::default())));

    let fx = h.stdin(b"\x1b[10;1R");
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert_eq!(h.deck.cursor_anchor(), Some(CursorPos { row: 9, col: 0 }));
    assert!(has(&fx, &Effect::CancelTimer(TimerId::BOOT_TIMEOUT)));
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
    // A slow `.zshrc` that finishes late recovers into a real prompt.
    let fx = h.pty(&end(1, 0, "1.0"));
    assert_eq!(h.deck.mode(), Mode::Syncing);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::SetTimer {
            id: TimerId::BOOT_TIMEOUT,
            ..
        }
    )));
    h.pty(&ready(1));
    h.feed(Event::Shell(ShellFrame::Sync { typeahead: vec![] }));
    let fx = h.stdin(b"\x1b[3;1R");
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert!(has(&fx, &Effect::CancelTimer(TimerId::BOOT_TIMEOUT)));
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
    open_menu(&mut h, b"tool sta", &["status"]);
    let fx = h.stdin(b"\t");
    assert_eq!(h.deck.editor_text(), "tool status ");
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
    h.stdin(b"tool ch\t");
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
        QueryData::Ghost(Some("tool checkout main".into())),
    );
    assert_eq!(h.deck.ghost(), None);
}

#[test]
fn late_batches_preserve_selection_identity() {
    let mut h = H::new();
    h.boot();
    open_menu(&mut h, b"tool ", &["rebase", "status"]);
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
    open_menu(&mut h, b"tool c", &["checkout", "commit", "clone"]);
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
                age_secs: None,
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
    h.feed(Event::Shell(ShellFrame::State(ShellMeta {
        seq: Seq(1),
        jobs: 1,
        ..ShellMeta::default()
    })));
    let fx = h.stdin(b"\x1a");
    assert_eq!(submits(&fx), ["fg"]);
}

#[test]
fn ctrl_z_without_jobs_is_a_noop() {
    let mut h = H::new();
    h.boot();
    let fx = h.stdin(b"\x1a");
    assert_eq!(submits(&fx), NO_SUBMITS);
    assert_eq!(h.deck.mode(), Mode::Prompt);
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

// ---------------------------------------------------------------------------
// Wave 3 council hardening
// ---------------------------------------------------------------------------

fn cand_with(value: &str, kind: CandidateKind, suffix: Suffix) -> Candidate {
    Candidate {
        kind,
        suffix,
        ..cand(value, SourceId::Filesystem)
    }
}

fn opens(effects: &[Effect]) -> Vec<Option<CursorPos>> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Present(PresentOp::Open { anchor, .. }) => Some(*anchor),
            _ => None,
        })
        .collect()
}

fn overlay_hint(h: &H) -> Option<String> {
    match &h.deck.view().drawer {
        DrawerView::Overlay(view) => view.empty_hint.clone(),
        _ => None,
    }
}

fn unavailable(h: &mut H, source: SourceId) -> Vec<Effect> {
    let generation = h.deck.generation();
    h.feed(Event::Query(QueryReply {
        generation,
        source,
        outcome: Err(QueryError::Unavailable),
    }))
}

#[test]
fn bytes_after_enter_in_one_chunk_reach_the_command_raw() {
    let mut h = H::new();
    h.boot();
    let fx = h.stdin(b"read x\ranswer\r");
    assert_eq!(submits(&fx), ["read x"]);
    assert_eq!(pty_bytes(&fx), b"");
    assert_eq!(h.deck.editor_text(), "");
    let fx = h.pty(&start(1, "1.0"));
    assert_eq!(pty_bytes(&fx), b"answer\r");

    let mut h = H::new();
    h.boot();
    let fx = h.stdin(b"sleep 5\r\x03");
    assert_eq!(submits(&fx), ["sleep 5"]);
    assert_eq!(pty_bytes(&h.pty(&start(1, "1.0"))), b"\x03");
}

#[test]
fn echoed_marker_shows_parse_errors_and_routes_keys_to_zsh() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"echo )\r");
    assert_eq!(terminal_bytes(&h.pty(b"echo )")), b"");
    assert_eq!(pty_bytes(&h.stdin(b"y")), b"");
    let mut bytes = marker(NONCE, "echoed");
    bytes.extend_from_slice(b"\r\nzsh: parse error near `)'\r\n");
    let fx = h.pty(&bytes);
    assert_eq!(pty_bytes(&fx), b"y");
    assert_eq!(terminal_bytes(&fx), b"zsh: parse error near `)'\r\n");
    assert_eq!(h.deck.mode(), Mode::Submitting);
    assert_eq!(pty_bytes(&h.stdin(b"n")), b"n");

    // The next submission drops ZLE echo again until its own `echoed`.
    h.cycle(1, "2.0");
    h.stdin(b"ls\r");
    assert_eq!(terminal_bytes(&h.pty(b"ls\r\n")), b"");
}

#[test]
fn ctrl_c_reaches_zsh_after_echo_even_while_aborting_ps2() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"echo hi\r");
    // Before the echo, keys (Ctrl-C included) are held.
    assert_eq!(pty_bytes(&h.stdin(b"\x03")), b"");
    h.pty(&marker(NONCE, "echoed"));
    h.pty(&marker(NONCE, "cont"));
    let fx = h.stdin(b"a\x03b");
    assert_eq!(pty_bytes(&fx), b"\x03");
}

#[test]
fn boot_timeout_during_initial_syncing_degrades() {
    let mut h = H::new();
    h.pty(b"motd\r\n");
    h.pty(&end(1, 0, "1.0"));
    assert_eq!(h.deck.mode(), Mode::Syncing);
    h.stdin(b"ls\r");
    // `ready` never arrives (for example, `unsetopt zle`).
    let fx = h.feed(Event::Timer(TimerId::BOOT_TIMEOUT));
    assert_eq!(h.deck.mode(), Mode::Degraded);
    assert!(contains(&terminal_bytes(&fx), b"zdeck:"));
    assert_eq!(pty_bytes(&fx), b"ls\r");
    assert_eq!(pty_bytes(&h.stdin(b"x")), b"x");
}

#[test]
fn quoted_completion_keeps_the_opening_quote() {
    let cases: [(&[u8], Candidate, &str); 4] = [
        (
            b"cat \"my f",
            cand_with("my file.txt", CandidateKind::File, Suffix::Space),
            "cat \"my file.txt\" ",
        ),
        (
            b"cd \"my d",
            cand_with("my dir/", CandidateKind::Directory, Suffix::Slash),
            "cd \"my dir/",
        ),
        (
            b"cat 'it",
            cand_with("it's", CandidateKind::File, Suffix::Space),
            "cat 'it'\\''s' ",
        ),
        (
            b"cat \"a",
            cand_with("a\"b", CandidateKind::File, Suffix::None),
            "cat \"a\\\"b",
        ),
    ];
    for (typed, candidate, expected) in cases {
        let mut h = H::new();
        h.boot();
        h.stdin(typed);
        h.stdin(b"\t");
        h.reply(SourceId::Filesystem, QueryData::Candidates(vec![candidate]));
        assert!(h.deck.is_menu_open(), "{expected}");
        h.stdin(b"\t");
        assert_eq!(h.deck.editor_text(), expected);
    }
}

#[test]
fn shutdown_always_resets_leaked_modes() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"vim\r");
    h.pty(&start(1, "1.0"));
    h.pty(b"\x1b[?1049h\x1b[?25l");
    let fx = h.feed(Event::Signal(SignalKind::SigTerm));
    let term = terminal_bytes(&fx);
    assert!(contains(&term, b"\x1b[?1049l"));
    assert!(contains(&term, b"\x1b[?25h"));
    assert!(matches!(fx.last(), Some(Effect::Exit { code: 143 })));

    let mut h = H::new();
    h.feed(Event::Timer(TimerId::BOOT_TIMEOUT));
    h.pty(b"loading");
    h.feed(Event::Timer(TimerId::BOOT_TIMEOUT));
    assert_eq!(h.deck.mode(), Mode::Degraded);
    h.pty(b"\x1b[?1049h");
    let fx = h.feed(Event::PtyClosed { exit_code: Some(1) });
    assert!(contains(&terminal_bytes(&fx), b"\x1b[?1049l"));
    assert!(matches!(fx.last(), Some(Effect::Exit { code: 1 })));
}

#[test]
fn viewport_anchor_is_owned_by_core() {
    let mut h = H::new();
    h.meta("/");
    h.sync(0, "1.0", b"");
    let fx = h.stdin(b"\x1b[7;3R");
    assert_eq!(opens(&fx), [Some(CursorPos { row: 6, col: 2 })]);
    h.stdin(b"ls");
    let fx = h.stdin(b"\x03");
    assert_eq!(opens(&fx), [None]);
    let fx = h.stdin(b"\x0c");
    assert_eq!(opens(&fx), [Some(CursorPos { row: 0, col: 0 })]);
}

#[test]
fn osc7_and_git_wait_for_state_matching_end() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"cd /tmp\r");
    h.pty(&start(1, "1.0"));
    // Stale state (previous seq) arrives; `end` must not report its cwd.
    let fx = h.sync(0, "2.0", b"");
    assert!(!contains(&terminal_bytes(&fx), b"\x1b]7;"));
    let fx = h.stdin(b"\x1b[3;1R");
    assert!(
        started_queries(&fx)
            .iter()
            .all(|(s, _)| *s != SourceId::Git)
    );
    assert_eq!(h.deck.mode(), Mode::Prompt);

    let fx = h.feed(Event::Shell(ShellFrame::State(ShellMeta {
        seq: Seq(2),
        cwd: "/tmp".into(),
        ..ShellMeta::default()
    })));
    assert!(contains(&terminal_bytes(&fx), b"\x1b]7;file:///tmp\x1b\\"));
    assert!(started_queries(&fx).iter().any(|(source, kind)| {
        *source == SourceId::Git && *kind == QueryKind::GitStatus { cwd: "/tmp".into() }
    }));
    // A duplicate report neither re-emits OSC 7 nor re-queries Git.
    let fx = h.feed(Event::Shell(ShellFrame::State(ShellMeta {
        seq: Seq(2),
        cwd: "/tmp".into(),
        ..ShellMeta::default()
    })));
    assert!(!contains(&terminal_bytes(&fx), b"\x1b]7;"));
    assert_eq!(started_queries(&fx), []);
}

#[test]
fn moving_to_another_word_closes_the_menu() {
    let mut h = H::new();
    h.boot();
    open_menu(&mut h, b"git ch", &["checkout", "cherry-pick"]);
    assert!(h.deck.is_menu_open());
    let generation = h.deck.generation();
    // Moving within the same word keeps the menu.
    h.stdin(b"\x02");
    assert!(h.deck.is_menu_open());
    let fx = h.stdin(b"\x01");
    assert!(!h.deck.is_menu_open());
    assert_eq!(h.deck.generation(), generation.next());
    assert!(fx.iter().any(|e| matches!(e, Effect::CancelQueries { .. })));
    // Late replies for the old word never reopen the menu.
    h.reply_at(
        generation,
        SourceId::Carapace,
        QueryData::Candidates(vec![cand("checkout", SourceId::Carapace)]),
    );
    assert!(!h.deck.is_menu_open());
    assert_eq!(h.deck.editor_text(), "git ch");
}

#[test]
fn deleting_the_whole_line_closes_the_menu_until_typing_resumes() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"g");
    let generation = h.deck.generation();
    h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
    h.reply(
        SourceId::Carapace,
        QueryData::Candidates(vec![
            cand("git", SourceId::Carapace),
            cand("__internal", SourceId::Carapace),
        ]),
    );
    assert!(h.deck.is_menu_open());
    h.stdin(b"\x7f");
    assert_eq!(h.deck.editor_text(), "");
    assert!(!h.deck.is_menu_open());
    // Late replies for the deleted word never reopen the menu.
    h.reply_at(
        generation,
        SourceId::Carapace,
        QueryData::Candidates(vec![cand("git", SourceId::Carapace)]),
    );
    assert!(!h.deck.is_menu_open());
    // Typing again brings the menu back through the usual debounce.
    h.stdin(b"g");
    h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
    h.reply(
        SourceId::Carapace,
        QueryData::Candidates(vec![cand("git", SourceId::Carapace)]),
    );
    assert!(h.deck.is_menu_open());
}

#[test]
fn tab_on_speculative_menu_still_asks_zsh_once() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"tool ch");
    let fx = h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::SendShell(ShellRequest::Complete { .. })))
    );
    h.reply(
        SourceId::Carapace,
        QueryData::Candidates(vec![cand("checkout", SourceId::Carapace)]),
    );
    assert!(h.deck.is_menu_open());
    let fx = h.stdin(b"\t");
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::SendShell(ShellRequest::Complete { .. })))
    );
    // The buffer is untouched so Zsh's answer can still merge in.
    assert_eq!(h.deck.editor_text(), "tool ch");
    assert_eq!(h.deck.menu().selected(), Some(0));
    let fx = h.stdin(b"\t");
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::SendShell(ShellRequest::Complete { .. })))
    );
    assert_eq!(h.deck.editor_text(), "tool checkout ");
}

#[test]
fn overlay_edits_requery_providers() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"\x12");
    let before = h.deck.generation();
    let fx = h.stdin(b"x");
    assert!(h.deck.generation() > before);
    assert!(started_queries(&fx).iter().any(|(source, kind)| {
        *source == SourceId::Atuin
            && matches!(kind, QueryKind::HistorySearch { query, .. } if query == "x")
    }));
    let fx = h.stdin(b"\x7f");
    assert!(started_queries(&fx).iter().any(|(source, kind)| {
        *source == SourceId::Atuin
            && matches!(kind, QueryKind::HistorySearch { query, .. } if query.is_empty())
    }));
    h.stdin(b"\x1b");
    h.feed(Event::Timer(TimerId::ESC_DISAMBIGUATE));

    h.stdin(b"\x1bc");
    let fx = h.stdin(b"pr");
    assert!(started_queries(&fx).iter().any(|(source, kind)| {
        *source == SourceId::Zoxide
            && matches!(kind, QueryKind::Directories { query, .. } if query == "pr")
    }));
}

#[test]
fn missing_overlay_tools_show_an_empty_hint() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"\x12");
    unavailable(&mut h, SourceId::Atuin);
    assert_eq!(
        overlay_hint(&h).as_deref(),
        Some("No matching runs · Save history in zdeck settings → Behavior")
    );
    h.stdin(b"\x1b");
    h.feed(Event::Timer(TimerId::ESC_DISAMBIGUATE));
    assert!(h.deck.overlay().is_none());

    h.stdin(b"\x1bc");
    assert_eq!(
        overlay_hint(&h).as_deref(),
        Some("No directories visited yet · cd somewhere to add one")
    );
    unavailable(&mut h, SourceId::Zoxide);
    assert_eq!(
        overlay_hint(&h).as_deref(),
        Some("No directories visited yet · cd somewhere to add one")
    );
}

#[test]
fn directory_jump_preserves_the_draft_line() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"make test");
    h.stdin(b"\x1bc");
    h.reply(
        SourceId::Zoxide,
        QueryData::Directories(vec![DirectoryEntry {
            path: "/srv/app".into(),
            score_millis: 1,
        }]),
    );
    let fx = h.stdin(b"\r");
    assert_eq!(submits(&fx).len(), 1);
    assert_eq!(h.deck.mode(), Mode::Submitting);
    h.pty(&start(1, "1.0"));
    h.cycle(0, "1.1");
    assert_eq!(h.deck.editor_text(), "make test");
}

#[test]
fn zsh_history_seeds_navigation_and_ghost_fallback() {
    let mut h = H::new();
    h.boot();
    h.feed(Event::Shell(ShellFrame::History(vec![
        "git status".into(),
        "cargo test".into(),
    ])));
    assert_eq!(h.deck.history(), ["git status", "cargo test"]);
    // Ghost text comes from local history before (or without) Atuin.
    h.stdin(b"git s");
    assert_eq!(h.deck.ghost(), Some("git status"));
    unavailable(&mut h, SourceId::Atuin);
    assert_eq!(h.deck.ghost(), Some("git status"));
    // An empty Atuin answer also falls back to local history.
    h.reply(SourceId::Atuin, QueryData::History(vec![]));
    assert_eq!(h.deck.ghost(), Some("git status"));
    h.stdin(b"\x15");
    h.stdin(b"\x1b[A");
    assert_eq!(h.deck.editor_text(), "cargo test");
}

#[test]
fn ctrl_d_on_empty_prompt_exits() {
    let mut h = H::new();
    h.boot();
    h.stdin(b"ab\x01");
    let fx = h.stdin(b"\x04");
    assert_eq!(submits(&fx), NO_SUBMITS);
    assert_eq!(h.deck.editor_text(), "b");
    h.stdin(b"\x15\x0b");
    let fx = h.stdin(b"\x04");
    assert_eq!(submits(&fx), ["exit"]);
}

#[test]
fn command_position_offers_shell_names() {
    let mut h = H::new();
    h.boot();
    h.feed(Event::Shell(ShellFrame::Names(ShellNames {
        aliases: vec!["ll".into()],
        functions: vec!["lsx".into()],
        builtins: vec!["local".into()],
        named_dirs: vec![],
        alias_values: std::collections::BTreeMap::from([("ll".into(), "ls -la".into())]),
        commands: vec![],
        path: None,
        visual: None,
        editor: None,
        manpath: None,
    })));
    h.stdin(b"l");
    h.stdin(b"\t");
    assert!(h.deck.is_menu_open());
    let kinds: Vec<_> = h
        .deck
        .menu()
        .items()
        .iter()
        .map(|ranked| (ranked.candidate.value.clone(), ranked.candidate.kind))
        .collect();
    assert!(kinds.contains(&("ll".into(), CandidateKind::Alias)));
    assert!(kinds.contains(&("lsx".into(), CandidateKind::Function)));
    assert!(kinds.contains(&("local".into(), CandidateKind::Builtin)));
    let alias_desc = h
        .deck
        .menu()
        .items()
        .iter()
        .find(|r| r.candidate.value == "ll")
        .and_then(|r| r.candidate.description.as_deref());
    assert_eq!(alias_desc, Some("→ ls -la"));
    assert!(
        h.deck
            .menu()
            .items()
            .iter()
            .all(|ranked| ranked.candidate.source == SourceId::Builtin)
    );
}

#[test]
fn status_cwd_is_shortened_with_home() {
    let config = DeckConfig {
        session_nonce: NONCE.into(),
        show_info_panel: false,
        home: Some("/home/me".into()),
        ..DeckConfig::default()
    };
    let mut h = H::new();
    h.deck = Deck::new(config, Size::new(80, 24));
    h.meta("/home/me/src");
    h.cycle(0, "1.0");
    assert_eq!(h.deck.view().status.cwd, "~/src");
}

#[test]
fn git_errors_clear_stale_status() {
    let mut h = H::new();
    h.boot();
    h.reply(
        SourceId::Git,
        QueryData::GitStatus(Some(zdeck_core::GitStatusInfo {
            branch: "main".into(),
            ..zdeck_core::GitStatusInfo::default()
        })),
    );
    assert!(h.deck.view().status.git.is_some());
    h.feed(Event::Query(QueryReply {
        generation: h.deck.generation(),
        source: SourceId::Git,
        outcome: Err(QueryError::Io("not a repo".into())),
    }));
    assert!(h.deck.view().status.git.is_none());
}

#[test]
fn info_panel_data_is_dropped_when_the_command_changes() {
    let info = zdeck_core::CommandInfoData {
        synopsis: "git <cmd>".into(),
        summary: "the stupid content tracker".into(),
        active_flag: None,
        expected_arg: None,
        examples: vec![],
    };
    let with_info = |typed: &[u8], reply: bool| {
        let mut h = H::new();
        h.deck = Deck::new(
            DeckConfig {
                session_nonce: NONCE.into(),
                show_info_panel: true,
                ..DeckConfig::default()
            },
            Size::new(80, 24),
        );
        h.boot();
        h.stdin(b"git ");
        let fx = h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
        assert!(
            started_queries(&fx)
                .iter()
                .any(|(_, kind)| matches!(kind, QueryKind::CommandInfo { .. }))
        );
        if reply {
            h.reply(
                SourceId::Carapace,
                QueryData::CommandInfo(Some(info.clone())),
            );
        }
        h.stdin(typed);
        h.deck.view().drawer.clone()
    };
    // Same command keeps the panel; a different command drops stale data.
    assert_ne!(with_info(b"c", true), with_info(b"c", false));
    assert_eq!(with_info(b"\x01x", true), with_info(b"\x01x", false));

    // Carapace errors clear the panel data too.
    let mut h = H::new();
    h.deck = Deck::new(
        DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: true,
            ..DeckConfig::default()
        },
        Size::new(80, 24),
    );
    h.boot();
    h.stdin(b"git ");
    h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
    let empty = h.deck.view().drawer.clone();
    h.reply(SourceId::Carapace, QueryData::CommandInfo(Some(info)));
    assert_ne!(h.deck.view().drawer, empty);
    h.feed(Event::Query(QueryReply {
        generation: h.deck.generation(),
        source: SourceId::Carapace,
        outcome: Err(QueryError::Timeout),
    }));
    assert_eq!(h.deck.view().drawer, empty);
}

#[test]
fn contextual_examples_use_the_typed_flag_across_both_providers() {
    let mut h = H::new();
    h.deck = Deck::new(
        DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: true,
            ..DeckConfig::default()
        },
        Size::new(90, 24),
    );
    h.boot();
    h.stdin(b"zgrep --invert-match");
    let fx = h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
    assert!(started_queries(&fx).iter().any(|(src, kind)| {
        *src == SourceId::CommandKnowledge
            && matches!(kind, QueryKind::CommandInfo { flag: Some(f), .. } if f == "--invert-match")
    }));
    for (provider, example) in [
        (SourceId::Carapace, "zgrep pattern file"),
        (
            SourceId::CommandKnowledge,
            "zgrep --invert-match pattern file",
        ),
    ] {
        h.reply(
            provider,
            QueryData::CommandInfo(Some(zdeck_core::CommandInfoData {
                synopsis: "zgrep".into(),
                summary: "Find lines".into(),
                active_flag: None,
                expected_arg: None,
                examples: vec![example.into()],
            })),
        );
    }
    let DrawerView::InfoOnly(info) = &h.deck.view().drawer else {
        panic!("missing info panel");
    };
    assert_eq!(
        info.examples,
        ["zgrep --invert-match pattern file", "zgrep pattern file"]
    );
}

#[test]
fn command_knowledge_merges_with_carapace_and_survives_carapace_unavailable() {
    let mut h = H::new();
    h.deck = Deck::new(
        DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: true,
            ..DeckConfig::default()
        },
        Size::new(90, 24),
    );
    h.boot();
    h.stdin(b"ffmpeg ");
    let fx = h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
    assert!(started_queries(&fx).iter().any(|(src, kind)| {
        *src == SourceId::CommandKnowledge && matches!(kind, QueryKind::CommandInfo { .. })
    }));

    // Knowledge replies with summary + tldr examples.
    h.reply(
        SourceId::CommandKnowledge,
        QueryData::CommandInfo(Some(zdeck_core::CommandInfoData {
            synopsis: "ffmpeg (/usr/bin/ffmpeg)".to_owned(),
            summary: "Video conversion tool".to_owned(),
            active_flag: None,
            expected_arg: None,
            examples: vec!["ffmpeg -i <in.mp4> <out.mkv>".to_owned()],
        })),
    );
    // Carapace replies with active flag only (empty summary/examples) -> merged cleanly.
    h.reply(
        SourceId::Carapace,
        QueryData::CommandInfo(Some(zdeck_core::CommandInfoData {
            synopsis: "ffmpeg".to_owned(),
            summary: String::new(),
            active_flag: Some("-i  input file".to_owned()),
            expected_arg: None,
            examples: Vec::new(),
        })),
    );
    let DrawerView::InfoOnly(info) = &h.deck.view().drawer else {
        panic!("expected InfoOnly drawer, got {:?}", h.deck.view().drawer);
    };
    assert_eq!(info.summary, "Video conversion tool");
    assert_eq!(info.active_flag.as_deref(), Some("-i  input file"));
    assert_eq!(info.examples, vec!["ffmpeg -i <in.mp4> <out.mkv>"]);

    // If Carapace fails later, CommandKnowledge remains visible.
    h.feed(Event::Query(QueryReply {
        generation: h.deck.generation(),
        source: SourceId::Carapace,
        outcome: Err(QueryError::Unavailable),
    }));
    let DrawerView::InfoOnly(after) = &h.deck.view().drawer else {
        panic!("expected CommandKnowledge to survive Carapace error");
    };
    assert_eq!(after.summary, "Video conversion tool");
}

#[test]
fn shell_builtins_get_builtin_summary_descriptions() {
    let mut h = H::new();
    h.boot();
    h.feed(Event::Shell(ShellFrame::Names(ShellNames {
        builtins: vec!["jobs".into(), "setopt".into()],
        ..ShellNames::default()
    })));
    h.stdin(b"jo");
    h.stdin(b"\t");
    let jobs = h
        .deck
        .menu()
        .items()
        .iter()
        .find(|item| item.candidate.value == "jobs")
        .expect("jobs builtin candidate");
    assert_eq!(
        jobs.candidate.description.as_deref(),
        Some("List active background and suspended jobs")
    );
}
