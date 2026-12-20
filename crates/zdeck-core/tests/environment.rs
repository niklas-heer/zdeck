//! Live environment updates at the prompt: the resolved output editor and
//! external commands found by a background `$PATH` scan.

use zdeck_core::{
    Candidate, CandidateKind, Deck, DeckConfig, DrawerView, Effect, Event, Mode, PresentOp,
    QueryData, QueryKind, QueryReply, Role, Seq, ShellFrame, ShellMeta, ShellNames, Size, SourceId,
    Suffix, TimerId,
};

const NONCE: &str = "5b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e";
const CTRL_C: &[u8] = b"\x03";
const CTRL_U: &[u8] = b"\x15";
const NO_WORDS: [&str; 0] = [];
const DOWN: &[u8] = b"\x1b[B";
const ALT_O: &[u8] = b"\x1bo";

struct H {
    deck: Deck,
}

impl H {
    /// Boots to the first prompt with `git` and `rg` as known external commands.
    fn boot() -> Self {
        let mut h = Self {
            deck: Deck::new(
                DeckConfig {
                    session_nonce: NONCE.into(),
                    show_info_panel: false,
                    output_editor: String::new(),
                    ..DeckConfig::default()
                },
                Size::new(100, 24),
            ),
        };
        h.finish_command(1);
        h.feed(Event::Shell(ShellFrame::Names(ShellNames {
            aliases: vec!["rgx".into()],
            builtins: vec!["cd".into()],
            commands: vec!["git".into(), "rg".into()],
            ..ShellNames::default()
        })));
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

    fn marker(&mut self, body: &str) {
        self.feed(Event::Pty(
            format!("\x1b]7734;{NONCE};{body}\x07").into_bytes(),
        ));
    }

    /// Reports command `seq` as finished and drives the handshake to the prompt.
    fn finish_command(&mut self, seq: u64) {
        self.feed(Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(seq),
            cwd: "/home/me".into(),
            ..ShellMeta::default()
        })));
        self.marker(&format!("end;{seq};0;1000.000000"));
        self.marker(&format!("ready;{seq}"));
        self.feed(Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }));
        self.stdin(b"\x1b[5;1R");
        assert_eq!(self.deck.mode(), Mode::Prompt);
    }

    fn scanned(&mut self, commands: &[&str]) -> Vec<Effect> {
        self.feed(Event::ExternalCommands(
            commands.iter().map(|name| (*name).to_owned()).collect(),
        ))
    }

    /// Types `text` and starts completion, answering with `commands` from `PATH`.
    fn complete(&mut self, text: &str, commands: &[&str]) {
        self.stdin(text.as_bytes());
        self.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
        self.path_reply(commands);
    }

    fn path_reply(&mut self, commands: &[&str]) {
        self.feed(Event::Query(QueryReply {
            generation: self.deck.generation(),
            source: SourceId::PathCommands,
            outcome: Ok(QueryData::Candidates(
                commands.iter().map(|name| path_command(name)).collect(),
            )),
        }));
    }

    fn menu(&self) -> Vec<&str> {
        self.deck
            .menu()
            .items()
            .iter()
            .map(|ranked| ranked.candidate.value.as_str())
            .collect()
    }

    /// Syntax role of the editor span starting with `word`.
    fn role_of(&self, word: &str) -> Option<Role> {
        self.deck
            .view()
            .editor
            .lines
            .iter()
            .flat_map(|line| &line.spans)
            .find(|span| span.text.starts_with(word))
            .map(|span| span.role)
    }

    fn footer(&self) -> &str {
        match &self.deck.view().drawer {
            DrawerView::Overlay(view) => view.footer_hint.as_deref().unwrap_or_default(),
            _ => "",
        }
    }
}

fn path_command(name: &str) -> Candidate {
    Candidate {
        value: name.into(),
        display: name.into(),
        description: None,
        tag: Some("system".into()),
        kind: CandidateKind::Command,
        source: SourceId::PathCommands,
        weight: None,
        suffix: Suffix::Space,
    }
}

fn draws(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Present(PresentOp::Draw)))
        .count()
}

/// Words asked of the `PATH` provider.
fn path_queries(effects: &[Effect]) -> Vec<&str> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StartQuery(request) if request.source == SourceId::PathCommands => {
                match &request.kind {
                    QueryKind::Complete { context, .. } => Some(context.current_word.as_str()),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect()
}

#[test]
fn newly_installed_command_turns_valid_while_it_is_on_the_line() {
    let mut h = H::boot();
    h.stdin(b"ripgrep-new TODO");
    assert_eq!(h.role_of("ripgrep-new"), Some(Role::SyntaxCommandInvalid));

    let fx = h.scanned(&["ripgrep-new", "git", "rg", "git", ""]);
    assert_eq!(h.deck.names().commands, ["git", "rg", "ripgrep-new"]);
    assert_eq!(h.role_of("ripgrep-new"), Some(Role::SyntaxCommand));
    assert!(draws(&fx) > 0, "the new validity must reach the screen");
    assert_eq!(h.deck.editor_text(), "ripgrep-new TODO");

    // Uninstalling it flags the word again.
    h.scanned(&["git", "rg"]);
    assert_eq!(h.role_of("ripgrep-new"), Some(Role::SyntaxCommandInvalid));
}

#[test]
fn external_commands_keep_other_shell_names() {
    let mut h = H::boot();
    h.scanned(&["zz"]);
    let names = h.deck.names();
    assert_eq!(
        names.commands,
        ["git", "rg", "zz"],
        "union with the shell's list"
    );
    assert_eq!(names.aliases, ["rgx"]);
    assert_eq!(names.builtins, ["cd"]);

    // A later shell report replaces every shell table, but its (possibly
    // stale) command hash never removes what the scan found.
    h.feed(Event::Shell(ShellFrame::Names(ShellNames {
        commands: vec!["sh".into()],
        ..ShellNames::default()
    })));
    assert_eq!(h.deck.names().commands, ["sh", "zz"]);
    assert_eq!(h.deck.names().aliases, NO_WORDS);

    // The next scan replaces the previous one.
    h.scanned(&["yy"]);
    assert_eq!(h.deck.names().commands, ["sh", "yy"]);
}

#[test]
fn unchanged_or_empty_scans_change_nothing() {
    let mut h = H::boot();
    h.complete("r", &["rg"]);
    for scan in [&["rg", "git"][..], &[], &[""]] {
        assert_eq!(h.scanned(scan), Vec::new(), "{scan:?}");
        assert_eq!(h.deck.names().commands, ["git", "rg"]);
    }
}

#[test]
fn open_command_menu_drops_removed_commands_and_asks_for_new_ones() {
    let mut h = H::boot();
    h.complete("r", &["rg", "ripgrep-old"]);
    assert_eq!(h.menu(), ["rgx", "rg", "ripgrep-old"]);
    h.stdin(DOWN);

    let generation = h.deck.generation();
    let fx = h.scanned(&["git", "rg", "ripgrep-new"]);
    assert_eq!(h.menu(), ["rgx", "rg"]);
    assert_eq!(path_queries(&fx), ["r"]);
    assert!(
        h.deck.generation() > generation,
        "generation must advance so delayed previous PATH replies are ignored"
    );
    assert!(
        fx.iter().any(|effect| matches!(
            effect,
            Effect::CancelQueries { before } if *before == h.deck.generation()
        )),
        "stale queries must be cancelled"
    );

    h.path_reply(&["rg", "ripgrep-new"]);
    assert_eq!(h.menu(), ["rgx", "rg", "ripgrep-new"]);
    assert_eq!(h.deck.menu().selected(), Some(0), "selection survives");

    // Delivering the stale previous-generation reply last must never restore `ripgrep-old`.
    h.feed(Event::Query(QueryReply {
        generation,
        source: SourceId::PathCommands,
        outcome: Ok(QueryData::Candidates(
            ["rg", "ripgrep-old"]
                .iter()
                .map(|name| path_command(name))
                .collect(),
        )),
    }));
    assert_eq!(h.menu(), ["rgx", "rg", "ripgrep-new"]);
}

#[test]
fn second_state_frame_for_same_seq_reemits_corrected_osc7_cwd() {
    let mut h = H::boot();
    h.stdin(b"true\r");
    h.marker("start;1;1001.000000");
    let fx1 = h.feed(Event::Shell(ShellFrame::State(ShellMeta {
        seq: Seq(2),
        cwd: "/tmp/before".into(),
        ..ShellMeta::default()
    })));
    assert!(
        !fx1.iter().any(
            |effect| matches!(effect, Effect::WriteTerminal(bytes) if bytes.starts_with(b"\x1b]7;"))
        ),
        "OSC 7 must wait for end(2)"
    );
    h.marker("end;2;0;1002.000000");

    // A user precmd hook changes directories before ready and emits a second state frame for seq 2.
    let fx2 = h.feed(Event::Shell(ShellFrame::State(ShellMeta {
        seq: Seq(2),
        cwd: "/tmp/after".into(),
        ..ShellMeta::default()
    })));
    let osc7_bytes: Vec<String> = fx2
        .iter()
        .filter_map(|effect| match effect {
            Effect::WriteTerminal(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        })
        .filter(|text| text.contains("\x1b]7;"))
        .collect();
    assert!(
        osc7_bytes.iter().any(|text| text.contains("/tmp/after")),
        "expected corrected OSC 7 for /tmp/after, got {osc7_bytes:?}"
    );
}

#[test]
fn git_refresh_waits_for_names_when_leaving_a_directory_changes_names_stamp() {
    let mut h = H::boot();
    h.stdin(b"cd /tmp/outside\r");
    h.marker("start;1;1001.000000");
    // Simulate leaving a repo whose direnv changed PATH (bumping names_stamp 0 -> 1).
    h.feed(Event::Shell(ShellFrame::State(ShellMeta {
        seq: Seq(2),
        cwd: "/tmp/outside".into(),
        names_stamp: 1,
        ..ShellMeta::default()
    })));
    h.marker("end;2;0;1002.000000");
    h.marker("ready;2");
    h.feed(Event::Shell(ShellFrame::Sync {
        typeahead: Vec::new(),
    }));
    let enter_fx = h.stdin(b"\x1b[5;1R");
    assert!(
        !enter_fx.iter().any(|effect| matches!(
            effect,
            Effect::StartQuery(req) if req.source == SourceId::Git
        )),
        "GitStatus must wait until the matching Names frame arrives"
    );

    let names_fx = h.feed(Event::Shell(ShellFrame::Names(ShellNames {
        commands: vec!["git".into()],
        path: Some("/usr/bin:/bin".into()),
        ..ShellNames::default()
    })));
    assert!(
        names_fx.iter().any(|effect| matches!(
            effect,
            Effect::StartQuery(req) if req.source == SourceId::Git
        )),
        "GitStatus must start once the matching Names frame arrives"
    );
}

#[test]
fn external_completion_queries_wait_for_pending_names_then_flush() {
    let mut h = H::boot();
    h.stdin(b"cd /tmp/outside\r");
    h.marker("start;1;1001.000000");
    h.feed(Event::Shell(ShellFrame::State(ShellMeta {
        seq: Seq(2),
        cwd: "/tmp/outside".into(),
        names_stamp: 1,
        ..ShellMeta::default()
    })));
    h.marker("end;2;0;1002.000000");
    h.marker("ready;2");
    h.feed(Event::Shell(ShellFrame::Sync {
        typeahead: Vec::new(),
    }));
    h.stdin(b"\x1b[5;1R");

    // Typing and triggering completion before Names arrives must not run
    // external subprocess providers against the stale `$PATH`.
    let typing_fx = h.stdin(b"git ch");
    let debounce_fx = h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
    for effect in typing_fx.iter().chain(&debounce_fx) {
        if let Effect::StartQuery(req) = effect {
            assert!(
                !matches!(
                    req.source,
                    SourceId::Carapace
                        | SourceId::Cobra
                        | SourceId::Zoxide
                        | SourceId::Plugin
                        | SourceId::Atuin
                        | SourceId::Git
                ),
                "unexpected external query while Names is pending: {:?}",
                req.source
            );
        }
    }

    // Once the matching Names frame arrives, deferred Carapace completion fires.
    let names_fx = h.feed(Event::Shell(ShellFrame::Names(ShellNames {
        commands: vec!["git".into()],
        path: Some("/usr/bin:/bin".into()),
        ..ShellNames::default()
    })));
    assert!(
        names_fx.iter().any(|effect| matches!(
            effect,
            Effect::StartQuery(req) if req.source == SourceId::Carapace
        )),
        "deferred Carapace completion must flush once Names arrives"
    );
}

#[test]
fn word_without_matches_gains_a_menu_once_its_command_is_installed() {
    let mut h = H::boot();
    h.complete("ripgrep-n", &[]);
    assert!(!h.deck.is_menu_open());

    let fx = h.scanned(&["git", "rg", "ripgrep-new"]);
    assert_eq!(path_queries(&fx), ["ripgrep-n"]);
    h.path_reply(&["ripgrep-new"]);
    assert_eq!(h.menu(), ["ripgrep-new"]);
    assert_eq!(h.deck.menu().selected(), None, "Enter keeps submitting");
}

#[test]
fn external_commands_never_reopen_a_dismissed_menu_or_touch_arguments() {
    let mut h = H::boot();
    h.complete("r", &["rg"]);
    h.stdin(b"\x1b");
    h.feed(Event::Timer(TimerId::ESC_DISAMBIGUATE));
    assert!(!h.deck.is_menu_open());
    assert_eq!(path_queries(&h.scanned(&["rg", "rh"])), NO_WORDS);
    assert!(!h.deck.is_menu_open());

    h.stdin(CTRL_U);
    h.complete("git ch", &[]);
    assert!(h.deck.is_menu_open());
    assert_eq!(path_queries(&h.scanned(&["rg"])), NO_WORDS);
    assert!(h.deck.is_menu_open());
}

#[test]
fn updates_while_a_command_runs_wait_for_the_next_prompt() {
    let mut h = H::boot();
    h.stdin(b"brew install ripgrep-new\r");
    h.marker("start;1;1001.000000");
    assert_eq!(h.deck.mode(), Mode::Running);
    assert_eq!(h.scanned(&["git", "ripgrep-new"]), Vec::new());
    assert_eq!(h.feed(Event::OutputEditor("nvim".into())), Vec::new());

    h.finish_command(2);
    h.stdin(b"ripgrep-new x");
    assert_eq!(h.role_of("ripgrep-new"), Some(Role::SyntaxCommand));
    assert_eq!(h.deck.config().output_editor, "nvim");
}

#[test]
fn output_editor_updates_the_open_picker_and_the_prepared_command() {
    let mut h = H::boot();
    h.stdin(b"cargo test\r");
    h.marker("start;1;1001.000000");
    h.feed(Event::Pty(b" --> src/lib.rs:42:7\r\n".to_vec()));
    h.finish_command(2);
    h.stdin(ALT_O);
    assert!(h.footer().contains("no editor"), "{}", h.footer());

    let fx = h.feed(Event::OutputEditor("nvim".into()));
    assert!(draws(&fx) > 0);
    assert!(h.footer().contains("Ctrl-E nvim"), "{}", h.footer());
    // The same editor again needs no redraw.
    assert_eq!(h.feed(Event::OutputEditor("nvim".into())), Vec::new());

    h.feed(Event::OutputEditor("code".into()));
    h.stdin(b"\x05");
    assert_eq!(h.deck.editor_text(), "code --goto src/lib.rs:42:7");
    h.stdin(CTRL_C);

    // Uninstalling the editor brings the hint back.
    h.feed(Event::OutputEditor(String::new()));
    assert_eq!(h.deck.config().output_editor, "");
}

#[test]
fn a_mistyped_command_offers_a_fix_that_alt_r_applies() {
    let mut h = H::boot();
    h.stdin(b"gti status");
    assert_eq!(h.role_of("gti"), Some(Role::SyntaxCommandInvalid));
    assert_eq!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("did you mean git? Alt-R")
    );

    h.stdin(b"\x1b[D\x1b[D");
    let cursor = h.deck.editor_cursor();
    h.stdin(b"\x1br");
    assert_eq!(h.deck.editor_text(), "git status");
    assert_eq!(h.deck.editor_cursor(), cursor, "same character");
    assert_eq!(h.deck.view().status.shortcut_hint, None);
}

#[test]
fn no_fix_is_offered_while_a_known_name_is_still_being_typed() {
    let mut h = H::boot();
    h.stdin(b"gi");
    assert_eq!(h.deck.view().status.shortcut_hint, None);
    h.stdin(CTRL_U);
    h.stdin(b"qqqqqq x");
    assert_eq!(h.role_of("qqqqqq"), Some(Role::SyntaxCommandInvalid));
    assert_eq!(h.deck.view().status.shortcut_hint, None, "nothing close");
}

#[test]
fn alt_a_expands_the_alias_under_the_cursor() {
    let mut h = H::boot();
    h.feed(Event::Shell(ShellFrame::Names(ShellNames {
        aliases: vec!["gs".into(), "ll".into()],
        alias_values: [
            ("gs".to_owned(), "git status -s".to_owned()),
            ("ll".to_owned(), "ls -la".to_owned()),
        ]
        .into(),
        commands: vec!["git".into(), "ls".into()],
        ..ShellNames::default()
    })));
    h.stdin(b"gs && ll /tmp");
    h.stdin(b"\x1ba");
    assert_eq!(
        h.deck.editor_text(),
        "gs && ls -la /tmp",
        "the nearest alias"
    );
    assert_eq!(h.deck.editor_cursor(), h.deck.editor_text().len());

    h.stdin(b"\x01");
    h.stdin(b"\x1ba");
    assert_eq!(h.deck.editor_text(), "git status -s && ls -la /tmp");
    assert_eq!(h.deck.editor_cursor(), "git status -s".len());

    h.stdin(b"\x1f");
    assert_eq!(h.deck.editor_text(), "gs && ls -la /tmp", "one undo step");

    h.stdin(b"\x05");
    h.stdin(CTRL_U);
    h.stdin(b"git log");
    h.stdin(b"\x1ba");
    assert_eq!(h.deck.editor_text(), "git log");
    assert_eq!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("No alias to expand here")
    );
}

#[test]
fn fixing_a_later_command_leaves_an_earlier_cursor_alone() {
    let mut h = H::boot();
    h.stdin(b"rg x; gti status");
    h.stdin(b"\x01");
    h.stdin(b"\x1br");
    assert_eq!(h.deck.editor_text(), "rg x; git status");
    assert_eq!(h.deck.editor_cursor(), 0);
}
